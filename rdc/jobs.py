import hashlib
import json
import math
import os
import select
from pathlib import Path
import subprocess
import stat
import sys
import time
import uuid

from . import native_terminal
from .errors import RDCError


ACTIVE = ('queued', 'running', 'cancelling')
# Short inline jobs check their exact durable state promptly. Long-running
# commands keep the existing bounded 40ms poll cadence and recovery identity.
INLINE_SHORT_POLL_SECONDS = 0.003


def _open_notice():
    # EOF is a hint to recheck SQLite, never proof that a job succeeded.
    # No writes, so a disconnected caller cannot break a detached worker.
    if os.name != 'posix' or not hasattr(select, 'poll'):
        return None
    try:
        return os.pipe()
    except OSError:
        return None


class Jobs:
    def __init__(self, settings, store, files):
        self.settings = settings
        self.store = store
        self.files = files
        self.directory = store.directory / 'jobs'
        self.directory.mkdir(exist_ok=True, mode=0o700)

        self._warm_pool = None
        self._warm_configured = getattr(settings, 'warm_terminal_workers', 0)
        self._warm_supported = sys.platform == 'darwin'
        if self._warm_supported and self._warm_configured and settings.allow_exec:
            from .warm_terminal import WarmWorkerPool
            root, environment = self._launch_environment()
            self._warm_pool = WarmWorkerPool(store.directory, root,
                                            self._warm_configured, environment)

    @staticmethod
    def _launch_environment():
        environment = os.environ.copy()
        package_root = str(Path(__file__).resolve().parent.parent)
        environment['PYTHONPATH'] = package_root + (os.pathsep + environment['PYTHONPATH'] if environment.get('PYTHONPATH') else '')
        return package_root, environment

    def warm_status(self):
        data = {'supported': self._warm_supported, 'configured_workers': self._warm_configured,
                'ready_workers':0, 'preparing_workers':0, 'retiring_workers':0, 'warm_dispatches':0,
                'cold_fallbacks':0, 'prepare_failures':0, 'uncertain_dispatches':0,
                'refill_waits':0, 'refill_wait_hits':0}
        if self._warm_pool is not None:
            data.update(self._warm_pool.snapshot())
        return data

    def close(self):
        if self._warm_pool is not None:
            self._warm_pool.close()

    def reconcile(self):
        # Heartbeats belong to detached workers, not MCP connections. Do not infer
        # survival from a reused PID. A stale worker never becomes "completed".
        cutoff = time.time() - 120
        with self.store.connection() as db:
            db.execute("UPDATE jobs SET status='interrupted', finished_at=?, error=? "
                       "WHERE status IN ('queued','running','cancelling') AND COALESCE(heartbeat,created_at)<?",
                       (time.time(), 'Worker heartbeat expired; completion is unknown. Do not blindly retry side effects.', cutoff))

    def start(self, argv, cwd, timeout=None, idempotency_key=None, *, _notice_fd=None, _target_scope=None):
        if not self.settings.allow_exec:
            raise RDCError('capability_disabled', 'Command execution is disabled in the owner configuration.')
        directory = self.files.resolve(cwd, directory=True)
        timeout = timeout if timeout is not None else self.settings.job_timeout
        if timeout > self.settings.job_timeout:
            raise RDCError('invalid_arguments', 'Timeout exceeds the owner-configured job timeout.')
        payload = {'argv':argv, 'cwd':str(directory), 'timeout':timeout,
                   'max_output_bytes':self.settings.max_output_bytes}
        encoded = json.dumps(payload, sort_keys=True, separators=(',',':'))
        fingerprint = hashlib.sha256(encoded.encode()).hexdigest()
        native_requested = native_terminal.requested()
        native_spec = (native_terminal.supported_spec(payload)
                       if native_requested else False)
        self.reconcile()
        identifier = str(uuid.uuid4())
        with self.store.connection() as db:
            db.execute('BEGIN IMMEDIATE')
            if _target_scope is not None:
                # Never infer ownership from today's worker or a historical legacy key.
                meta = dict(db.execute("SELECT key,value FROM meta WHERE key IN ('device_id','paused')"))
                if meta.get('device_id') != _target_scope[0]:
                    raise RDCError('target_mismatch', 'Desktop identity changed before job reservation.')
                if meta.get('paused') != 'false':
                    raise RDCError('paused', 'The owner paused desktop job execution.')
                known = db.execute('SELECT job_id FROM target_jobs_v1 WHERE device_id=? AND operation_key=?',
                                   _target_scope).fetchone()
                existing = db.execute('SELECT id FROM jobs WHERE client_key=?', (idempotency_key,)).fetchone()
                if (known is None) != (existing is None) or (known and known['job_id'] != existing['id']):
                    raise RDCError('target_job_mismatch', 'Cannot verify the original job binding.')
            if idempotency_key is not None:
                previous = db.execute('SELECT id,fingerprint FROM jobs WHERE client_key=?', (idempotency_key,)).fetchone()
                if previous:
                    if previous['fingerprint'] != fingerprint:
                        raise RDCError('idempotency_conflict', 'This retry key already belongs to different command arguments.')
                    return {'job': self.store.job(previous['id']), 'reused': True}
            count = db.execute("SELECT count(*) FROM jobs WHERE status IN ('queued','running','cancelling')").fetchone()[0]
            if count >= self.settings.max_concurrent_jobs:
                raise RDCError('capacity', 'Worker job capacity is full. Wait or cancel an existing job.')
            db.execute('INSERT INTO jobs(id,fingerprint,client_key,spec,status,created_at) VALUES (?,?,?,?,?,?)',
                       (identifier, fingerprint, idempotency_key, encoded, 'queued', time.time()))
            if _target_scope is not None:
                db.execute('INSERT INTO target_jobs_v1(device_id, operation_key, job_id) VALUES (?,?,?)',
                           (*_target_scope, identifier))
        # Validate only after admission so idempotent retries do not pay for
        # executable checks, and so an unavailable helper selects Python
        # before any dispatch is attempted.
        helper = (native_terminal.validated_helper()
                  if native_requested and native_spec else None)
        package_root, environment = self._launch_environment()
        kwargs = {'start_new_session':True} if os.name != 'nt' else {
            'creationflags':subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.DETACHED_PROCESS}
        python_command = [sys.executable, '-m', 'rdc.worker', str(self.store.directory), identifier]
        native_command = None
        if helper is not None:
            native_command = [str(helper), str(self.store.directory), identifier]
        if _notice_fd is not None:
            kwargs['pass_fds'] = (_notice_fd,)
            python_command.append(str(_notice_fd))
            if native_command is not None:
                native_command.append(str(_notice_fd))
        process = None
        slot = None
        handoff_attempted = False
        worker_claims_pid = False
        # Native-opted warm workers must only receive specs the helper can
        # handle. Other jobs use the ordinary Python path before dispatch.
        warm_allowed = (not native_requested or
                        (native_spec and helper is not None))
        try:
            with open(self.directory/f'{identifier}.worker.log', 'ab') as errors:
                if self._warm_pool is not None and warm_allowed:
                    slot = self._warm_pool.take(environment)
                if slot is None:
                    if native_command is not None:
                        command = native_command
                        worker_claims_pid = True
                    else:
                        command = python_command
                    process = subprocess.Popen(command,
                                               stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=errors,
                                               cwd=package_root, env=environment, close_fds=True, **kwargs)
                else:
                    handoff_attempted = True
                    try:
                        process = slot.assign(identifier, errors.fileno(), _notice_fd)
                    except RDCError:
                        self._warm_pool.note_uncertain()
                        raise
                    except Exception:
                        self._warm_pool.note_uncertain()
                        raise self._launch_uncertain(identifier) from None
                    # A native-opted warm worker either uses its standby or
                    # falls back to the Python worker before dispatch; both
                    # paths claim the row and persist their actual worker_pid.
                    worker_claims_pid = native_requested and native_spec
        except OSError:
            if process is not None:
                # Closing the log may fail after the supervisor was started.
                # Its durable row must remain authoritative.
                try:
                    self._reap_started_worker(process, slot)
                except Exception:
                    pass
                raise self._launch_uncertain(identifier) from None
            if handoff_attempted:
                # The one-shot handoff may already have been delivered.
                try:
                    self._warm_pool.note_uncertain()
                except Exception:
                    pass
                raise self._launch_uncertain(identifier) from None
            try:
                with self.store.connection() as db:
                    db.execute("UPDATE jobs SET status='failed', finished_at=?, error=? WHERE id=? AND status='queued'",
                               (time.time(), 'Worker launch failed before dispatch.', identifier))
            except Exception:
                # Even a failed launch needs a recoverable original identity.
                raise self._launch_uncertain(identifier) from None
            raise RDCError('launch_failed', 'Could not start the durable worker.', {'job_id':identifier}) from None
        try:
            # Schedule reaping before any fallible persistence/readback step.
            self._reap_started_worker(process, slot)
            if not worker_claims_pid:
                with self.store.connection() as db:
                    db.execute('UPDATE jobs SET worker_pid=? WHERE id=?', (process.pid, identifier))
            return {'job':self.store.job(identifier), 'reused':False}
        except Exception:
            # Dispatch occurred. Never overwrite the worker's outcome or lose
            # the original job ID due to a parent's bookkeeping failure.
            raise self._launch_uncertain(identifier) from None

    @staticmethod
    def _launch_uncertain(identifier):
        return RDCError('launch_uncertain',
                        'The durable worker may have started. Recover the original job_id; do not launch again.',
                        {'job_id':identifier})

    @staticmethod
    def _reap_started_worker(process, slot):
        # The warm pool already owns an independent process waiter.
        if slot is None:
            import threading
            threading.Thread(target=process.wait, daemon=True).start()

    def run(self, argv, cwd, timeout=None, idempotency_key=None, wait_ms=1500, output_limit=16384):
        inline_session = getattr(self.store, "inline_session", None)
        if not callable(inline_session) or not native_terminal.requested():
            return self._run_inline(
                argv, cwd, timeout, idempotency_key, wait_ms, output_limit
            )

        result = None
        try:
            with inline_session():
                result = self._run_inline(
                    argv, cwd, timeout, idempotency_key, wait_ms, output_limit
                )
        except Exception:
            # A close failure cannot invalidate an already collected job.
            if result is None:
                raise
        return result

    def _run_inline(self, argv, cwd, timeout, idempotency_key, wait_ms, output_limit):
        # Persist and launch the exact durable job before any inline observation.
        # A collection failure must always return its original recovery identity.
        notice = _open_notice() if wait_ms > 0 else None
        try:
            try:
                started = self.start(argv, cwd, timeout=timeout, idempotency_key=idempotency_key,
                                     **({'_notice_fd': notice[1]} if notice else {}))
            finally:
                if notice:
                    os.close(notice[1])
            reader = notice[0] if notice and not started['reused'] else None
            return self._collect(started, wait_ms, output_limit, reader)
        finally:
            if notice:
                os.close(notice[0])

    def _collect(self, started, wait_ms, output_limit, reader):
        identifier = started['job']['id']
        if wait_ms == 0:
            job = started['job']
            return {'job':job, 'reused':started['reused'],
                    'complete':job['status'] not in ACTIVE, 'output':None}
        wait_started = time.monotonic()
        deadline = wait_started + wait_ms / 1000
        try:
            poller = None
            if reader is not None:
                try:
                    poller = select.poll()
                    poller.register(reader, select.POLLIN)
                except (OSError, ValueError):
                    poller = None
            # Normal stores poll a small status-only row. Existing isolated
            # fixture stores without job_state retain their original behavior.
            read_state = getattr(self.store, 'job_state', None)
            while True:
                job = None
                status = read_state(identifier) if read_state else None
                if read_state is None:
                    job = self.store.job(identifier)
                    status = job['status']
                if status not in ACTIVE:
                    # Fetch full durable metadata once, including the original
                    # stdout/exit status, after observing a terminal state.
                    if job is None:
                        job = self.store.job(identifier)
                    if job['status'] not in ACTIVE:
                        break
                now = time.monotonic()
                remaining = deadline - now
                if remaining <= 0:
                    if job is None:
                        job = self.store.job(identifier)
                    if job['status'] not in ACTIVE:
                        break
                    return {'job':job, 'reused':started['reused'],
                            'complete':False, 'output':None}
                if poller is not None:
                    # Keep an occasional authoritative read for external state
                    # changes. On EOF (even a crash), resume ordinary checks.
                    try:
                        if poller.poll(math.ceil(min(remaining, .04) * 1000)):
                            poller = None
                        continue
                    except (OSError, ValueError):
                        poller = None
                # Observe short completions promptly, then bound SQLite polling
                # for commands that need the durable background lifecycle.
                elapsed = now - wait_started
                # The original 3ms cadence is only useful while a tiny job
                # finishes. Back off before 200ms so a one-second command
                # does not take ~90 SQLite snapshots with no latency benefit.
                interval = (INLINE_SHORT_POLL_SECONDS if elapsed < 0.045 else
                            0.015 if elapsed < 0.2 else 0.04)
                time.sleep(min(interval, remaining))
            # Read one terminal snapshot. Do not give job and output
            # different status or completion metadata.
            output = self.output(
                identifier, limit=min(output_limit, self.settings.max_read_bytes),
                job_snapshot=job)
            return {'job':job, 'reused':started['reused'], 'complete':True, 'output':output}
        except Exception as exc:
            raise RDCError('result_unavailable',
                'The durable job started, but its immediate result could not be collected. '
                'Recover with the original job_id; do not launch it again.',
                {'job_id':identifier, 'reused':started['reused'],
                 'recovery_tool':'rdc_job_status'}) from exc

    def status(self, job_id):
        self.reconcile()
        return {'job':self.store.job(job_id)}

    def count(self, limit=100):
        self.reconcile()
        return self.store.job_count(limit)

    def list(self, limit=100):
        self.reconcile()
        return {'jobs':self.store.jobs(limit)}

    def output(self, job_id, offset=0, limit=65536, job_snapshot=None):
        job = job_snapshot if job_snapshot is not None else self.status(job_id)['job']
        path = self.directory/f'{job_id}.output'
        limit = min(limit, self.settings.max_read_bytes)
        size = 0
        data = b''
        try:
            if path.is_symlink():
                raise OSError('Redirected output')
            descriptor = os.open(path, os.O_RDONLY | getattr(os, 'O_NOFOLLOW', 0) |
                                 getattr(os, 'O_NONBLOCK', 0))
            with os.fdopen(descriptor, 'rb') as source:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode):
                    raise OSError('Nonregular output')
                size = info.st_size
                if offset > size:
                    raise RDCError('invalid_offset', 'Output offset is beyond the saved log.',
                                   {'bytes_available':size})
                source.seek(offset)
                data = source.read(min(limit, size-offset))
        except FileNotFoundError:
            if offset:
                raise RDCError('invalid_offset', 'No output is available at that offset.') from None
        except OSError:
            raise RDCError('output_unavailable',
                           'Saved job output is unavailable or redirected.') from None
        return {'job_id':job_id, 'device_id':job['device_id'], 'offset':offset,
                'next_offset':offset+len(data), 'text':data.decode('utf-8', errors='replace'),
                'encoding':'utf-8', 'offset_unit':'bytes', 'status':job['status'],
                'complete':job['status'] not in ACTIVE, 'truncated':job['truncated'],
                'bytes_available':size}

    def preview(self, job_id=None):
        """Allowlisted persisted state and an explicitly selected bounded tail."""
        self.reconcile()
        fields = 'id,status,created_at,started_at,finished_at,exit_code,bytes_written,truncated'
        with self.store.connection() as db:
            rows = db.execute(f"SELECT {fields} FROM jobs ORDER BY "
                              "CASE WHEN status IN ('queued','running','cancelling') THEN 0 ELSE 1 END,created_at DESC LIMIT 11").fetchall()
            active = db.execute("SELECT COUNT(*) FROM jobs WHERE status IN ('queued','running','cancelling')").fetchone()[0]
            selected = db.execute(f'SELECT {fields} FROM jobs WHERE id=?', (job_id,)).fetchone() if job_id else None
        jobs = [{**{key:row[key] for key in row.keys() if key!='id'},
                 'job_id':row['id'],'truncated':bool(row['truncated'])} for row in rows[:10]]
        result = {'jobs':jobs,'jobs_truncated':len(rows)>10,'active_jobs':active}
        if job_id:
            if selected is None:
                raise RDCError('job_not_found','No job with that ID belongs to this worker.')
            result['job_output'] = self._preview_tail(job_id, selected)
        return result

    def _preview_tail(self, job_id, job):
        # Fail closed on redirected/nonregular logs. The selected byte slice is
        # actual stdout/stderr, never a command reconstruction or synthetic feed.
        path = self.directory/f'{job_id}.output'
        size = offset = 0
        data = b''
        try:
            if not hasattr(os, 'O_NOFOLLOW') and path.is_symlink():
                raise OSError('Redirected output')
            descriptor = os.open(path, os.O_RDONLY | getattr(os,'O_NOFOLLOW',0) | getattr(os,'O_NONBLOCK',0))
            with os.fdopen(descriptor, 'rb') as source:
                info = os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode):
                    raise OSError('Nonregular output')
                size = info.st_size
                offset = max(0, size-min(8192,self.settings.max_read_bytes))
                source.seek(offset)
                data = source.read(min(8192,self.settings.max_read_bytes))
        except FileNotFoundError:
            pass
        except OSError:
            raise RDCError('output_unavailable','The selected job output is unavailable.') from None
        return {'job_id':job_id,'offset':offset,'next_offset':offset+len(data),
                'text':data.decode('utf-8',errors='replace'),'bytes_available':size,
                'complete':job['status'] not in ACTIVE,'truncated':bool(job['truncated']) or offset>0,
                'encoding':'utf-8','offset_unit':'bytes'}

    def cancel(self, job_id):
        job = self.store.job(job_id)
        if job['status'] in ACTIVE:
            with self.store.connection() as db:
                db.execute("UPDATE jobs SET cancel_requested=1 WHERE id=? AND status IN ('queued','running','cancelling')", (job_id,))
        return {'job':self.store.job(job_id), 'cancel_requested':True}

    def input(self, job_id, text='', close=False):
        with self.store.connection() as db:
            db.execute('BEGIN IMMEDIATE')
            row = db.execute('SELECT status,stdin_closed FROM jobs WHERE id=?', (job_id,)).fetchone()
            if not row:
                raise RDCError('job_not_found', 'No job with that ID belongs to this worker.')
            if row['status'] not in ACTIVE or row['stdin_closed']:
                raise RDCError('stdin_closed', 'This job no longer accepts input.')
            pending = db.execute('SELECT COALESCE(sum(length(CAST(text AS BLOB))),0) FROM job_input WHERE job_id=? AND delivered=0', (job_id,)).fetchone()[0]
            if pending + len(text.encode()) > self.settings.max_read_bytes:
                raise RDCError('input_too_large', 'Queued input exceeds the worker input limit.')
            cursor = db.execute('INSERT INTO job_input(job_id,text,close_input) VALUES (?,?,?)', (job_id,text,int(close)))
            if close:
                db.execute('UPDATE jobs SET stdin_closed=1 WHERE id=?', (job_id,))
        return {'job_id':job_id, 'input_id':cursor.lastrowid, 'queued':True, 'close':close}
