import json
import os
import threading
from contextlib import contextmanager
from pathlib import Path
import sqlite3
import stat
import time
import uuid

from .errors import RDCError
from .worker_connections import WorkerConnections


# pathlib.as_uri lazily imports URL machinery on its first call. A detached
# POSIX worker needs only file-URI byte escaping, never a network URL parser.
# Match pathlib's POSIX encoding (including surrogate-escaped filesystem bytes).
_FILE_URI_SAFE = frozenset(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~/")
_FILE_URI_BYTES = tuple(chr(value) if value in _FILE_URI_SAFE else f"%{value:02X}"
                        for value in range(256))


def _existing_database_uri(path):
    absolute = path.absolute()
    if os.name != 'posix':
        return absolute.as_uri() + '?mode=rw'
    encoded = ''.join(_FILE_URI_BYTES[value] for value in os.fsencode(absolute))
    return 'file://' + encoded + '?mode=rw'


class Store:
    def __init__(self, state_dir, *, existing_only=False):
        self.directory = Path(state_dir)
        self.path = self.directory / 'rdc.sqlite3'
        self._existing_only = existing_only
        self._connections = WorkerConnections(self._open_connection)
        self._inline_scope = threading.local()
        # An admitted detached job always has an initialized parent Store.
        # Attach without running schema setup or writing default metadata.
        if existing_only:
            self._validate_existing_state()
            return
        if self.directory.is_symlink():
            raise RDCError('invalid_config', 'RDC state directory cannot be a symbolic link.')
        self.directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        if os.name != 'nt':
            self.directory.chmod(0o700)
        if self.path.is_symlink():
            raise RDCError('invalid_config', 'RDC database cannot be a symbolic link.')
        with self.connection() as db:
            db.execute('PRAGMA journal_mode=WAL')
            db.executescript('''
                CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                CREATE TABLE IF NOT EXISTS jobs (
                    id TEXT PRIMARY KEY, fingerprint TEXT NOT NULL, client_key TEXT UNIQUE,
                    spec TEXT NOT NULL, status TEXT NOT NULL, created_at REAL NOT NULL,
                    started_at REAL, finished_at REAL, heartbeat REAL, pid INTEGER, worker_pid INTEGER,
                    exit_code INTEGER, bytes_written INTEGER NOT NULL DEFAULT 0,
                    truncated INTEGER NOT NULL DEFAULT 0, cancel_requested INTEGER NOT NULL DEFAULT 0,
                    stdin_closed INTEGER NOT NULL DEFAULT 0, error TEXT
                );
                CREATE TABLE IF NOT EXISTS target_jobs_v1 (
                    device_id TEXT NOT NULL, operation_key TEXT NOT NULL,
                    job_id TEXT NOT NULL UNIQUE REFERENCES jobs(id),
                    PRIMARY KEY (device_id, operation_key)
                );
                CREATE INDEX IF NOT EXISTS jobs_active_status ON jobs(status)
                    WHERE status IN ('queued','running','cancelling');
                CREATE TABLE IF NOT EXISTS job_input (
                    seq INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT NOT NULL,
                    text TEXT NOT NULL, close_input INTEGER NOT NULL, delivered INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE IF NOT EXISTS approvals (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, arguments TEXT NOT NULL,
                    digest TEXT NOT NULL, status TEXT NOT NULL, created_at REAL NOT NULL,
                    expires_at REAL NOT NULL, result TEXT, client_key TEXT UNIQUE
                );
            ''')
            db.execute('INSERT OR IGNORE INTO meta VALUES (?,?)', ('device_id', str(uuid.uuid4())))
            db.execute('INSERT OR IGNORE INTO meta VALUES (?,?)', ('paused', 'false'))
        if os.name != 'nt':
            self.path.chmod(0o600)

    def _validate_existing_state(self):
        try:
            directory = self.directory.lstat()
            if not stat.S_ISDIR(directory.st_mode):
                raise RDCError('invalid_config', 'RDC worker state must be an existing directory, not a symbolic link.')
            database = self.path.lstat()
            if not stat.S_ISREG(database.st_mode):
                raise RDCError('invalid_config', 'RDC worker database must be an existing regular file, not a symbolic link.')
            if os.name != 'nt':
                # Preserve the normal Store's private permissions, avoiding
                # redundant chmod calls when the parent has set them.
                if stat.S_IMODE(directory.st_mode) != 0o700:
                    self.directory.chmod(0o700)
                if stat.S_IMODE(database.st_mode) != 0o600:
                    self.path.chmod(0o600)
        except OSError:
            raise RDCError('invalid_config', 'An initialized RDC worker state directory and database are required.') from None

    def _open_connection(self):
        if self._existing_only:
            # SQLite must never recreate a missing journal in an admitted
            # worker. The URI quotes special characters in local paths.
            db = sqlite3.connect(_existing_database_uri(self.path),
                                 uri=True, timeout=15)
        else:
            db = sqlite3.connect(self.path, timeout=15)
        try:
            db.row_factory = sqlite3.Row
            db.execute('PRAGMA busy_timeout=15000')
        except BaseException:
            db.close()
            raise
        return db

    def _active_connections(self):
        return getattr(self._inline_scope, "current", self._connections)

    def connection(self):
        return self._active_connections().connection()

    @contextmanager
    def inline_session(self):
        local = self._inline_scope
        previous = getattr(local, "current", None)
        connections = WorkerConnections(self._open_connection)
        local.current = connections
        try:
            with connections.session():
                yield self
        finally:
            if previous is None:
                del local.current
            else:
                local.current = previous

    def worker_session(self):
        # Only the detached supervisor explicitly enters this scope. All
        # ordinary Store callers and independent threads get fresh handles.
        return self._connections.session()

    def get(self, key, default=None):
        with self.connection() as db:
            row = db.execute('SELECT value FROM meta WHERE key=?', (key,)).fetchone()
            return row['value'] if row else default

    def set(self, key, value):
        with self.connection() as db:
            db.execute('INSERT OR REPLACE INTO meta VALUES (?,?)', (key, value))

    @property
    def device_id(self):
        return self.get('device_id')

    @staticmethod
    def _job_record(row, device_id):
        """Keep single-job recovery and batch-list output shapes identical."""
        data = dict(row)
        spec = json.loads(data.pop('spec'))
        data.update({key: spec[key] for key in ('argv', 'cwd', 'timeout')})
        data.pop('fingerprint')
        data['truncated'] = bool(data['truncated'])
        data['device_id'] = device_id
        return data

    def job_state(self, identifier):
        """Read just the durable terminal state while a short job is running.

        Completion still gets one detailed record through job(), retaining the
        original snapshot, device identity, arguments and exit status.
        """
        with self.connection() as db:
            row = db.execute('SELECT status FROM jobs WHERE id=?', (identifier,)).fetchone()
        if not row:
            raise RDCError('job_not_found', 'No job with that ID belongs to this worker.')
        return row['status']

    def finish_owned_job(self, identifier, worker_pid, status, exit_code,
                         bytes_written, truncated, error):
        """Commit only the still-active row owned by this exact supervisor.

        A recovery/interrupt decision must not be overwritten by a late
        completion. The returned boolean describes the committed transition.
        """
        if status not in ('completed','failed','cancelled','timed_out','interrupted'):
            raise ValueError('Invalid terminal job status.')
        now = time.time()
        with self.connection() as db:
            changed = db.execute(
                "UPDATE jobs SET status=?,finished_at=?,heartbeat=?,exit_code=?,bytes_written=?,truncated=?,error=? "
                "WHERE id=? AND worker_pid=? AND status IN ('running','cancelling')",
                (status,now,now,exit_code,bytes_written,int(truncated),error,identifier,worker_pid)).rowcount
        return changed == 1

    def job(self, identifier):
        with self.connection() as db:
            # Read metadata and device identity from the same SQLite snapshot.
            row = db.execute(
                "SELECT jobs.*, (SELECT value FROM meta WHERE key='device_id') AS device_id "
                "FROM jobs WHERE id=?", (identifier,)).fetchone()
        if not row:
            raise RDCError('job_not_found', 'No job with that ID belongs to this worker.')
        return self._job_record(row, row['device_id'])

    def job_count(self, limit=100):
        """Match bounded list length without N+1 detailed job reads."""
        with self.connection() as db:
            total=db.execute('SELECT COUNT(*) AS n FROM jobs').fetchone()['n']
        return min(total,limit)

    def jobs(self, limit=100):
        # One SQLite connection serves this bounded detailed snapshot instead
        # of N per-job connections plus N more device-ID lookups. Never mutate
        # the jobs, their original IDs, execution state or retained results.
        with self.connection() as db:
            rows = db.execute(
                'SELECT * FROM jobs ORDER BY created_at DESC LIMIT ?', (limit,)
            ).fetchall()
            identity = db.execute(
                'SELECT value FROM meta WHERE key=?', ('device_id',)
            ).fetchone()
        device_id = identity['value'] if identity else None
        return [self._job_record(row, device_id) for row in rows]

    def approvals_count(self, limit=100):
        """Keep expiration authoritative while avoiding JSON decoding."""
        with self.connection() as db:
            db.execute("UPDATE approvals SET status='expired' "
                       "WHERE status='pending' AND expires_at<?", (time.time(),))
            total=db.execute("SELECT COUNT(*) AS n FROM approvals "
                             "WHERE status='pending'").fetchone()['n']
        return min(total,limit)

    def approvals(self, limit=100):
        with self.connection() as db:
            db.execute("UPDATE approvals SET status='expired' WHERE status='pending' AND expires_at<?", (time.time(),))
            rows = db.execute("SELECT * FROM approvals WHERE status='pending' ORDER BY created_at DESC LIMIT ?", (limit,)).fetchall()
        return [self.approval_data(row) for row in rows]

    @staticmethod
    def approval_data(row):
        data = dict(row)
        data['arguments'] = json.loads(data['arguments'])
        if data['result']:
            data['result'] = json.loads(data['result'])
        return data

