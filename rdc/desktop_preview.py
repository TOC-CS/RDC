"""Owned, observation-only macOS panels for an exact validated preview binding."""
import base64
import hashlib
import io
import json
import math
import os
from pathlib import Path
import platform
import plistlib
import re
import socket
import struct
import subprocess
import sys
import threading
import time
import uuid
import warnings

from PIL import Image
from .errors import RDCError
from .desktop_preview_platform import native_preview_supported, NATIVE_PREVIEW_PLATFORM_MESSAGE

_SESSION = re.compile(r'^(?:(?:mobile-|window-)?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|android-adb)$')
_UUID = re.compile(r'^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$')
_PERMISSION = {'screen_permission_required', 'accessibility_permission_required'}
_LEASE_SECONDS = 120
_MAX_BYTES = 8 * 1024 * 1024


if hasattr(time, 'clock_gettime'):
    from time import CLOCK_MONOTONIC, clock_gettime

    def _frame_clock():
        # Read the same Darwin boot clock used by the Swift viewer. The
        # deadline includes startup, pipe transit, decode and machine sleep.
        return clock_gettime(CLOCK_MONOTONIC)
else:
    _frame_clock = time.monotonic


def _directory(path):
    if path.is_symlink():
        raise RDCError('invalid_config', 'Desktop preview paths must not be symbolic links.')
    path.mkdir(mode=0o700, parents=True, exist_ok=True)
    path.chmod(0o700)


def _send_frame(stream, value, stopped):
    raw = json.dumps(value, separators=(',', ':'), allow_nan=False).encode()
    if not 0 < len(raw) <= 12 * 1024 * 1024:
        raise RDCError('invalid_preview_frame', 'The encoded frame exceeds the viewer limit.')
    deadline = time.monotonic() + 2
    for part in (struct.pack('!I', len(raw)), raw):
        pending = memoryview(part)
        while pending:
            if stopped.is_set():
                return
            if time.monotonic() >= deadline:
                raise TimeoutError('The desktop viewer stopped accepting frames.')
            try:
                count = stream.send(pending)
            except TimeoutError:
                continue
            if count == 0:
                raise BrokenPipeError('The desktop viewer closed.')
            pending = pending[count:]


class NativeDesktopBackend:
    """Build a distinct display-only helper; no capture or input authority."""
    def __init__(self, state_dir):
        self.root = Path(state_dir) / 'desktop-preview-helper'
        self.lock = threading.Lock()

    def prepare(self):
        if not native_preview_supported():
            raise RDCError('platform_unavailable', NATIVE_PREVIEW_PLATFORM_MESSAGE)
        source = Path(__file__).with_name('native') / 'DesktopPreview.swift'
        digest = hashlib.sha256(source.read_bytes()).hexdigest()
        bundle = self.root / 'RDC Desktop Preview.app'
        binary = bundle / 'Contents' / 'MacOS' / 'rdc-desktop-preview'
        stamp = self.root / 'source-sha256'
        with self.lock:
            _directory(self.root)
            if binary.exists() and stamp.exists() and stamp.read_text() == digest:
                return binary
            _directory(binary.parent)
            temporary = self.root / ('build-' + str(uuid.uuid4()))
            try:
                sdk = subprocess.run(['/usr/bin/xcrun', '--show-sdk-path'], capture_output=True, text=True, timeout=10, check=True)
                host = tuple(int(x) for x in platform.mac_ver()[0].split('.')[:2])
                sdks = []
                for path in Path(sdk.stdout.strip()).parent.glob('MacOSX*.sdk'):
                    match = re.fullmatch(r'MacOSX(\d+)\.(\d+)\.sdk', path.name)
                    if match and int(match[1]) >= 14:
                        sdks.append((tuple(map(int, match.groups())), path))
                compatible = [item for item in sdks if item[0] <= host]
                selected = max(compatible)[1] if compatible else Path(sdk.stdout.strip())
                env = dict(os.environ)
                for name in ('CPATH', 'C_INCLUDE_PATH', 'CPLUS_INCLUDE_PATH', 'OBJC_INCLUDE_PATH', 'LIBRARY_PATH'):
                    env.pop(name, None)
                subprocess.run(['/usr/bin/xcrun', 'swiftc', '-parse-as-library', '-O',
                                '-sdk', str(selected), '-target', platform.machine()+'-apple-macosx14.0',
                                '-module-cache-path', str(self.root/'module-cache'), str(source), '-o', str(temporary)],
                               capture_output=True, timeout=300, check=True, env=env)
                temporary.chmod(0o700)
                os.replace(temporary, binary)
                (bundle/'Contents'/'Info.plist').write_bytes(plistlib.dumps({
                    'CFBundleIdentifier':'org.tocministries.rdc.desktop-preview',
                    'CFBundleName':'RDC Desktop Preview', 'CFBundleExecutable':'rdc-desktop-preview',
                    'CFBundlePackageType':'APPL', 'CFBundleVersion':'1', 'LSUIElement':True,
                    'NSHighResolutionCapable':True}))
                subprocess.run(['/usr/bin/codesign', '--force', '--sign', '-', str(bundle)],
                               capture_output=True, timeout=20, check=True)
                stamp.write_text(digest)
            except (OSError, subprocess.SubprocessError):
                raise RDCError('desktop_preview_unavailable', 'The display-only preview helper could not be prepared.') from None
            finally:
                temporary.unlink(missing_ok=True)
        return binary

    def start(self, frame_socket, status_path, preview_id, session_id):
        binary = self.prepare()
        return subprocess.Popen([str(binary), str(status_path), str(os.getpid()), preview_id, session_id],
                                stdin=frame_socket, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, start_new_session=True)


class DesktopPreview:
    """At most four owned viewers; closed bindings stay closed until explicit reopen."""
    def __init__(self, state_dir, capture, task=None, backend=None, active_sources=None):
        self.root = Path(state_dir) / 'desktop-preview-helper'
        self.capture = capture
        self.task = task
        self.active_sources = active_sources
        self.backend = backend or NativeDesktopBackend(state_dir)
        self.lock = threading.RLock()
        self.entries = {}
        self.bindings = {}
        self.leases = {}
        self.stopped = False

    def _result(self, entry):
        return {'preview_id':entry['id'], 'session_id':entry['session_id'],
                **({'job_id':entry['job_id']} if entry['job_id'] else {}),
                'status':'closed' if entry['status'] == 'closed' else 'open',
                'close_keeps_working':True}

    def _payload(self, entry, frame, started_at):
        if not isinstance(frame, dict) or frame.get('ok') is False:
            error = frame.get('error', {}) if isinstance(frame, dict) else {}
            raise RDCError(error.get('code', 'invalid_preview_frame'), 'The selected preview frame is unavailable.')
        if frame.get('session_id') != entry['session_id'] or not isinstance(frame.get('device_id'), str) or not frame['device_id']:
            raise RDCError('invalid_preview_frame', 'The exact preview source could not be confirmed.')
        if entry.get('device_id') and entry['device_id'] != frame['device_id']:
            raise RDCError('invalid_preview_frame', 'The paired preview source changed.')
        task = frame.get('task')
        if entry['job_id']:
            if not isinstance(task, dict) or task.get('job_id') != entry['job_id']:
                raise RDCError('invalid_preview_frame', 'The exact preview task could not be confirmed.')
            if task.get('complete') is True:
                return None
        mime = frame.get('mime_type')
        data = frame.get('data')
        width, height = frame.get('width'), frame.get('height')
        if (mime not in ('image/png', 'image/jpeg') or not isinstance(data, str) or
            len(data) > ((_MAX_BYTES + 2)//3)*4 or type(width) is not int or type(height) is not int or
            not (1 <= width <= 16384 and 1 <= height <= 16384) or width*height > 32_000_000):
            raise RDCError('invalid_preview_frame', 'The preview image exceeds supported bounds.')
        try:
            raw = base64.b64decode(data, validate=True)
            if len(raw) > _MAX_BYTES:
                raise ValueError
            with warnings.catch_warnings():
                warnings.simplefilter('error', Image.DecompressionBombWarning)
                with Image.open(io.BytesIO(raw)) as image:
                    if (image.format != ('PNG' if mime == 'image/png' else 'JPEG') or
                        not (1 <= image.width <= 16384 and 1 <= image.height <= 16384) or
                        image.width*image.height > 32_000_000 or getattr(image, 'n_frames', 1) != 1):
                        raise ValueError
                    pixel_width, pixel_height = image.size
                    image.verify()
                with Image.open(io.BytesIO(raw)) as image:
                    image.load()
        except Exception:
            raise RDCError('invalid_preview_frame', 'The preview image could not be validated.') from None
        viewport = frame.get('viewport', {'width':width, 'height':height})
        if not isinstance(viewport, dict) or any(type(viewport.get(k)) not in (int, float) or
                not math.isfinite(viewport[k]) or not 0 < viewport[k] <= 16384 for k in ('width', 'height')):
            raise RDCError('invalid_preview_frame', 'The preview coordinate bounds are invalid.')
        entry['device_id'] = frame['device_id']
        value = {'status':'frame', 'preview_id':entry['id'], 'session_id':entry['session_id'],
                 'updated_at':started_at, 'mime_type':mime, 'data':data,
                 'width':pixel_width, 'height':pixel_height, 'viewport':viewport}
        cursor = frame.get('cursor')
        if (frame.get('cursor_in_image') is not True and isinstance(cursor, dict) and
            cursor.get('visible') is not False and
            all(type(cursor.get(k)) in (int, float) and math.isfinite(cursor[k]) for k in ('x', 'y')) and
            0 <= cursor['x'] < viewport['width'] and 0 <= cursor['y'] < viewport['height'] and
            (cursor.get('visible') is True or cursor['x'] != 0 or cursor['y'] != 0)):
            value['cursor'] = {'x':cursor['x'], 'y':cursor['y']}
        return value

    def _capture(self, entry):
        # The existing frame path checks task completion before each screenshot.
        # Use the separate task callback only when capture is suspended.
        # A capture can block, and validating a large image also takes time.
        # Never give those pixels a fresh timestamp when validation returns.
        started_at = time.time()
        started = _frame_clock()
        frame = self.capture(entry['session_id'], job_id=entry['job_id'])
        value = self._payload(entry, frame, started_at)
        if value is None:
            return None
        elapsed = _frame_clock() - started
        if elapsed >= 3 or abs(time.time() - started_at) >= 3:
            return {'status':'waiting', 'preview_id':entry['id'],
                    'session_id':entry['session_id'], 'updated_at':started_at}
        value['capture_monotonic'] = started
        return value

    @staticmethod
    def _occupies_slot(entry):
        # Logical closure does not prove that a launch settled or its
        # helper exited. Keep unresolved ownership within the viewer bound.
        process = entry['process']
        return (entry.get('poll_active', False) or
                entry['status'] != 'closed' or not entry.get('settled') or
                entry.get('uncertain', False) or
                (process is not None and process.poll() is None))

    def _prune(self):
        # Only positive evidence can release an exact source tombstone. A busy
        # adapter returns no inventory. Late approval still checks source and lease.
        active = self.active_sources() if self.active_sources else None
        now = time.monotonic()
        for identifier, entry in list(self.entries.items()):
            if (active is None or entry['session_id'] in active or
                    self._occupies_slot(entry)):
                continue
            if entry['status_path']:
                # Only the helper's non-pixel acknowledgment has a filename.
                entry['status_path'].unlink(missing_ok=True)
                try:
                    entry['status_path'].parent.rmdir()
                except OSError:
                    pass
            key = (entry['session_id'], entry['job_id'])
            if self.bindings.get(key) == identifier:
                del self.bindings[key]
            del self.entries[identifier]
        for token, lease in list(self.leases.items()):
            if lease['preview_id'] in self.entries:
                continue
            binding = lease['binding']
            source_ended = binding is not None and active is not None and binding[0] not in active
            if source_ended or (lease['deadline'] <= now and lease['retain_until'] <= now):
                del self.leases[token]

    def _lease(self, open_id):
        if not isinstance(open_id, str) or not _UUID.fullmatch(open_id):
            raise RDCError('invalid_arguments', 'A desktop pane needs its exact open identifier.')
        lease = self.leases.get(open_id)
        if lease is None:
            if len(self.leases) >= 512:
                self._prune()
            if len(self.leases) >= 512:
                raise RDCError('desktop_preview_limit', 'Desktop pane identity capacity has been reached.')
            lease = {'binding':None, 'preview_id':None, 'deadline':0.0,
                     'retain_until':time.monotonic() + 48*3600}
            self.leases[open_id] = lease
        return lease

    def admit(self, open_id, session_id, job_id):
        """Admit once, before owner review. Retries never renew a lease."""
        with self.lock:
            lease = self._lease(open_id)
            key = (session_id, job_id)
            if lease['binding'] is None:
                lease['binding'] = key
                if lease['preview_id'] is None:  # An early disarm reserves its result ID.
                    lease['deadline'] = time.monotonic() + _LEASE_SECONDS
            if lease['binding'] != key:
                raise RDCError('idempotency_conflict', 'This pane belongs to a different source or task.')

    def observe(self, open_id, session_id, job_id):
        """An existing pane's external observation renews only its live binding."""
        with self.lock:
            lease = self.leases.get(open_id)
            now = time.monotonic()
            if lease and lease['binding'] == (session_id, job_id) and lease['deadline'] > now:
                lease['deadline'] = now + _LEASE_SECONDS

    def _unobserved(self, entry):
        return not entry['legacy'] and not any(
            self.leases[token]['deadline'] > time.monotonic() for token in entry['tokens'])

    def disarm(self, open_id):
        """Close this pane's interest, including an open still awaiting dispatch or approval."""
        with self.lock:
            lease = self._lease(open_id)
            lease['deadline'] = 0.0
            if lease['preview_id'] is None:
                lease['preview_id'] = str(uuid.uuid4())
            entry = self.entries.get(lease['preview_id'])
            if entry and self._unobserved(entry):
                self._close(entry)
            return {'open_id':open_id, 'preview_id':lease['preview_id'],
                    'status':'closed', 'close_keeps_working':True}

    def open(self, session_id, job_id=None, reopen=False, open_id=None):
        if (not isinstance(session_id, str) or not _SESSION.fullmatch(session_id) or
            (job_id is not None and (not isinstance(job_id, str) or not _UUID.fullmatch(job_id))) or
            type(reopen) is not bool):
            raise RDCError('invalid_arguments', 'Select the exact visual session and optional job.')
        key = (session_id, job_id)
        with self.lock:
            lease = self.leases.get(open_id) if open_id is not None else None
            if open_id is not None:
                if not lease or lease['binding'] != key:
                    raise RDCError('desktop_preview_expired', 'The original pane admission is unavailable.')
                if lease['deadline'] <= time.monotonic():
                    return {**self.disarm(open_id), 'session_id':session_id,
                            **({'job_id':job_id} if job_id else {})}
            prior_id = lease and lease['preview_id']
            prior = self.entries.get(prior_id or self.bindings.get(key))
            if prior and (prior_id or prior['status'] != 'closed' or not reopen or self.stopped):
                entry = prior
                creator = False
            else:
                if self.stopped:
                    raise RDCError('desktop_preview_closed', 'The desktop preview controller has stopped.')
                if prior and self._occupies_slot(prior):
                    raise RDCError('desktop_preview_unknown', 'The prior viewer launch or teardown is unresolved; do not launch a replacement.')
                if len(self.entries) >= 128:
                    self._prune()
                if len(self.entries) >= 128 or sum(self._occupies_slot(e) for e in self.entries.values()) >= 4:
                    raise RDCError('desktop_preview_limit', 'The owned desktop preview limit has been reached.')
                identifier = str(uuid.uuid4())
                entry = {'id':identifier, 'session_id':session_id, 'job_id':job_id,
                         'status':'starting', 'ready':threading.Event(), 'stop':threading.Event(),
                         'process':None, 'writer':None, 'status_path':None, 'legacy':False, 'tokens':set()}
                self.entries[identifier] = entry
                self.bindings[key] = identifier
                creator = True
            if lease is None:
                entry['legacy'] = True
            else:
                lease['preview_id'] = entry['id']
                entry['tokens'].add(open_id)
        def result():
            data = self._result(entry)
            if lease is not None:
                data['open_id'] = open_id
                if lease['deadline'] <= time.monotonic():
                    data['status'] = 'closed'
            return data
        if not creator:
            if not entry['ready'].wait(5):
                raise RDCError('desktop_preview_unknown', 'This viewer is still starting; recover the original binding.')
            with self.lock:
                self._refresh(entry)
                return result()
        try:
            value = self._capture(entry)
            with self.lock:
                if value is None or entry['stop'].is_set() or self._unobserved(entry):
                    self._close(entry)
                    return result()
                _directory(self.root)
                directory = self.root / entry['id']
                directory.mkdir(mode=0o700)
                entry['status_path'] = directory/'status.json'
                reader, writer = socket.socketpair()
                # A socket close does not wake every macOS send wait immediately.
                writer.settimeout(.1)
                entry['writer'] = writer
            # The child inherits just the reading endpoint as stdin. No image
            # bytes are sent before the helper starts or stored in its directory.
            with reader:
                try:
                    process = self.backend.start(reader, entry['status_path'], entry['id'], session_id)
                except Exception:
                    with self.lock:
                        entry['uncertain'] = True
                    raise
            with self.lock:
                entry['process'] = process
                if entry['stop'].is_set() or self._unobserved(entry):
                    self._close(entry)
                    return result()
            # A cold compile can take longer than the viewer's freshness bound.
            # Recapture the original binding if its validated first image aged.
            if (value['status'] == 'waiting' or
                    _frame_clock() - value['capture_monotonic'] >= 1 or
                    abs(time.time() - value['updated_at']) >= 1):
                value = self._capture(entry)
                if value is None:
                    with self.lock:
                        self._close(entry)
                        return result()
            if value['status'] == 'waiting':
                raise RDCError('desktop_preview_unavailable', 'The selected source did not provide a fresh frame. Work continues.')
            self._publish(entry, value)
            deadline = time.monotonic() + 2
            while True:
                with self.lock:
                    if entry['stop'].is_set():
                        return result()
                    state = self._status(entry)
                    if process.poll() is not None or state.get('status') == 'closed':
                        raise RDCError('desktop_preview_unavailable', 'The owned viewer exited before confirming its window.')
                    if (state.get('status') == 'open' and state.get('preview_id') == entry['id'] and
                        state.get('session_id') == session_id):
                        entry['status'] = 'open'
                        threading.Thread(target=self._poll, args=(entry,), daemon=True,
                                         name='rdc-desktop-preview-'+entry['id']).start()
                        entry['ready'].set()
                        return result()
                if time.monotonic() >= deadline:
                    raise RDCError('desktop_preview_unavailable', 'The owned viewer did not confirm its window.')
                entry['stop'].wait(.025)
        except Exception as exc:
            with self.lock:
                self._close(entry)
            if isinstance(exc, RDCError):
                raise
            raise RDCError('desktop_preview_unavailable', 'The owned desktop preview could not be opened.') from None
        finally:
            with self.lock:
                entry['settled'] = True

    def _refresh(self, entry):
        process = entry['process']
        if entry['status'] == 'closed' or not process:
            return
        closed = self._unobserved(entry) or process.poll() is not None
        closed = closed or self._status(entry).get('status') == 'closed'
        if closed:
            self._close(entry)

    def _status(self, entry):
        try:
            path = entry['status_path']
            if not path.is_symlink() and path.stat().st_size <= 1024:
                value = json.loads(path.read_text())
                # Both open and close acknowledgments belong to one exact
                # helper instance and source. A stale or foreign receipt is
                # not evidence that this viewer opened or exited.
                if (isinstance(value, dict) and
                        value.get('preview_id') == entry['id'] and
                        value.get('session_id') == entry['session_id']):
                    return value
        except (OSError, ValueError):
            pass
        return {}

    def _publish(self, entry, value):
        # Capture and transport can block independently of Close. Closing the
        # socket interrupts an in-flight write even when the viewer is stopped.
        with self.lock:
            stream = entry['writer']
            if stream is None:
                return
        try:
            _send_frame(stream, value, entry['stop'])
        except OSError:
            if not entry['stop'].is_set():
                raise

    def _poll(self, entry):
        try:
            self._poll_frames(entry)
        except Exception:
            # IPC failures cannot abandon a live owned panel or its capacity.
            with self.lock:
                self._close(entry)

    def _poll_frames(self, entry):
        permission_failures = 0
        while not entry['stop'].wait(.5):
            try:
                with self.lock:
                    if entry['stop'].is_set():
                        return
                    entry['poll_active'] = True
                    self._refresh(entry)
                    if entry['stop'].is_set():
                        return
                if permission_failures >= 3:
                    # Task reads are separate from capture, and never hold the lock.
                    if self.task and entry['job_id']:
                        task = self.task(entry['job_id'])
                        if isinstance(task, dict) and task.get('job_id') == entry['job_id'] and task.get('complete') is True:
                            with self.lock:
                                self._close(entry)
                            return
                    continue
                try:
                    value = self._capture(entry)
                except Exception as exc:
                    if entry['stop'].is_set():
                        return
                    permission = isinstance(exc, RDCError) and exc.code in _PERMISSION
                    self._publish(entry, {'status':'permission_required' if permission else 'unavailable',
                                          'preview_id':entry['id'], 'session_id':entry['session_id'],
                                          'updated_at':time.time()})
                    if not permission:
                        with self.lock:
                            self._close(entry)
                        return
                    permission_failures += 1
                    continue
                with self.lock:
                    self._refresh(entry)
                    if entry['stop'].is_set():
                        return
                    if value is None:
                        self._close(entry)
                        return
                permission_failures = 0
                self._publish(entry, value)
            finally:
                with self.lock:
                    entry['poll_active'] = False

    def _cleanup_ack_temp(self, entry, process):
        import os
        import stat

        try:
            with self.lock:
                if entry.get('process') is not process:
                    return
                preview_id = entry.get('id')
                if not isinstance(preview_id, str) or not preview_id:
                    return
                if (preview_id in ('.', '..') or
                        Path(preview_id).name != preview_id):
                    return
                try:
                    status_path = Path(entry.get('status_path'))
                except (TypeError, ValueError):
                    return
                directory = self.root / preview_id
                if status_path != directory / 'status.json':
                    return
                current = self.entries.get(preview_id)
                if current is not None and current is not entry:
                    return
            getuid = getattr(os, 'getuid', None)
            nofollow = getattr(os, 'O_NOFOLLOW', 0)
            directory_flag = getattr(os, 'O_DIRECTORY', 0)
            nonblock = getattr(os, 'O_NONBLOCK', 0)
            if (getuid is None or not nofollow or not directory_flag or
                    not nonblock):
                return
            uid = getuid()
            dir_flags = os.O_RDONLY | nofollow | directory_flag
            file_flags = os.O_RDONLY | nofollow | nonblock

            def acceptable(st):
                return (stat.S_ISREG(st.st_mode) and
                        0 <= st.st_size <= 1024 and
                        st.st_uid == uid and
                        st.st_nlink == 1)

            def same_file(left, right):
                return (left.st_dev == right.st_dev and
                        left.st_ino == right.st_ino and
                        left.st_size == right.st_size and
                        getattr(left, 'st_mtime_ns', None) ==
                        getattr(right, 'st_mtime_ns', None))

            root_fd = os.open(self.root, dir_flags)
            try:
                dir_fd = os.open(preview_id, dir_flags, dir_fd=root_fd)
            finally:
                os.close(root_fd)
            try:
                before = os.stat('.status.tmp', dir_fd=dir_fd,
                                 follow_symlinks=False)
                if not acceptable(before):
                    return
                temp_fd = os.open('.status.tmp', file_flags, dir_fd=dir_fd)
                try:
                    opened = os.fstat(temp_fd)
                finally:
                    os.close(temp_fd)
                if not acceptable(opened) or not same_file(before, opened):
                    return
                current_file = os.stat('.status.tmp', dir_fd=dir_fd,
                                       follow_symlinks=False)
                if (not acceptable(current_file) or
                        not same_file(opened, current_file)):
                    return
                os.unlink('.status.tmp', dir_fd=dir_fd)
            finally:
                os.close(dir_fd)
        except (OSError, TypeError, ValueError, AttributeError,
                NotImplementedError):
            return

    def _close(self, entry):
        entry['status'] = 'closed'
        entry['stop'].set()
        entry['ready'].set()
        stream, entry['writer'] = entry['writer'], None
        if stream is not None:
            try:
                stream.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            finally:
                stream.close()
        process = entry['process']
        if process is not None:
            if process.poll() is not None:
                self._cleanup_ack_temp(entry, process)
            elif not entry.get('termination_started'):
                # Repeated close requests must not start additional reapers.
                # An earlier close before process assignment does not set this.
                entry['termination_started'] = True
                try:
                    process.terminate()
                except OSError:
                    pass
                def reap():
                    confirmed = False
                    try:
                        result = process.wait(timeout=.5)
                        confirmed = result is not None
                    except subprocess.TimeoutExpired:
                        try:
                            process.kill()
                            result = process.wait(timeout=.5)
                            confirmed = result is not None
                        except (OSError, subprocess.TimeoutExpired):
                            pass
                    if not confirmed:
                        try:
                            confirmed = process.poll() is not None
                        except OSError:
                            pass
                    if confirmed:
                        self._cleanup_ack_temp(entry, process)
                threading.Thread(target=reap, daemon=True).start()

    def close(self, preview_id):
        with self.lock:
            entry = self.entries.get(preview_id)
            if not entry:
                raise RDCError('preview_not_found', 'No owned desktop preview has that identifier.')
            self._close(entry)
            return self._result(entry)

    def shutdown(self):
        with self.lock:
            self.stopped = True
            for entry in self.entries.values():
                self._close(entry)
