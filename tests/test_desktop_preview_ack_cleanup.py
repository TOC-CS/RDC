import os
import subprocess
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
from pathlib import Path

from rdc.desktop_preview import DesktopPreview
from test_desktop_preview import SESSION, Backend, Process, frame


_ACK_CLEANUP_SUPPORTED = (
    hasattr(os, 'getuid') and
    all(getattr(os, flag, 0) for flag in ('O_NOFOLLOW', 'O_DIRECTORY', 'O_NONBLOCK')) and
    {os.open, os.stat, os.unlink}.issubset(getattr(os, 'supports_dir_fd', set()))
)


def _capture(*args, **kwargs):
    return frame(SESSION)


class _LatchedProcess(Process):
    def __init__(self):
        super().__init__()
        self.wait_started = threading.Event()
        self.release_wait = threading.Event()
        self.wait_calls = 0

    def terminate(self):
        self.stopped += 1

    def wait(self, timeout=None):
        self.wait_calls += 1
        self.wait_started.set()
        self.release_wait.wait()
        return self.code

    def kill(self):
        self.code = -9
        self.release_wait.set()


class _UncertainProcess(_LatchedProcess):
    def __init__(self):
        super().__init__()
        self.kill_attempted = threading.Event()
        self.polled_after_kill = threading.Event()

    def wait(self, timeout=None):
        self.wait_calls += 1
        self.wait_started.set()
        raise subprocess.TimeoutExpired('uncertain-helper', timeout)

    def kill(self):
        self.kill_attempted.set()
        raise OSError('exit remains uncertain')

    def poll(self):
        if self.kill_attempted.is_set():
            self.polled_after_kill.set()
        return self.code


class DesktopPreviewAckCleanupTests(unittest.TestCase):
    def setUp(self):
        self._temporary_directory = tempfile.TemporaryDirectory()
        self.state_dir = Path(self._temporary_directory.name)
        self.backend = Backend()
        self.controller = DesktopPreview(
            self.state_dir, _capture, backend=self.backend)
        self._opened = []
        self._tick = threading.Event()

    def tearDown(self):
        entries = list(getattr(self.controller, 'entries', {}).values())
        for entry in entries:
            process = entry.get('process')
            if process is None:
                continue
            release = getattr(process, 'release_wait', None)
            if release is not None:
                release.set()
            if getattr(process, 'code', 0) is None:
                process.code = 0
        for process, _frames, _status, _pid, _sid in self.backend.started:
            if process.code is None:
                process.code = 0
        for preview_id in self._opened:
            try:
                self.controller.close(preview_id)
            except Exception:
                pass
        for _process, frames, _status, _pid, _sid in self.backend.started:
            try:
                frames.socket.close()
            except OSError:
                pass
        self._temporary_directory.cleanup()

    def _open_entry(self):
        before = set(self.controller.entries)
        self.controller.open(SESSION, reopen=True)
        new_ids = [
            preview_id for preview_id in self.controller.entries
            if preview_id not in before
        ]
        self.assertEqual(len(new_ids), 1)
        preview_id = new_ids[0]
        self._opened.append(preview_id)
        return preview_id, self.controller.entries[preview_id]

    def _eventually(self, predicate, timeout=2.0):
        deadline = time.monotonic() + timeout
        while True:
            if predicate():
                return True
            if time.monotonic() >= deadline:
                return False
            self._tick.wait(0.01)

    @unittest.skipUnless(_ACK_CLEANUP_SUPPORTED, 'Native cleanup requires no-follow directory descriptors')
    def test_already_dead_helper_removes_empty_temp_and_preserves_files(self):
        preview_id, entry = self._open_entry()
        status_path = Path(entry['status_path'])
        directory = status_path.parent
        temp = directory / '.status.tmp'
        neighbor = directory / 'neighbor.bin'
        unrelated_dir = self.controller.root / 'unrelated-helper'
        unrelated_temp = unrelated_dir / '.status.tmp'
        unrelated_dir.mkdir()
        unrelated_temp.write_bytes(b'')
        temp.write_bytes(b'')
        neighbor.write_bytes(b'neighbor')
        status_before = status_path.read_bytes()
        entry['process'].code = 0

        self.controller.close(preview_id)

        self.assertFalse(temp.exists())
        self.assertEqual(entry['process'].stopped, 0)
        self.assertEqual(status_path.read_bytes(), status_before)
        self.assertEqual(neighbor.read_bytes(), b'neighbor')
        self.assertTrue(directory.is_dir())
        self.assertTrue(unrelated_temp.exists())

    @unittest.skipUnless(_ACK_CLEANUP_SUPPORTED, 'Native cleanup requires no-follow directory descriptors')
    def test_reaper_waits_for_latched_exit_and_repeated_close_is_idempotent(self):
        preview_id, entry = self._open_entry()
        status_path = Path(entry['status_path'])
        directory = status_path.parent
        temp = directory / '.status.tmp'
        neighbor = directory / 'neighbor.bin'
        temp.write_bytes(b'')
        neighbor.write_bytes(b'reaper')
        status_before = status_path.read_bytes()
        entry['process'].code = 0
        process = _LatchedProcess()
        entry['process'] = process

        self.controller.close(preview_id)
        self.assertTrue(process.wait_started.wait(1.0))
        self.assertTrue(temp.exists())

        self.controller.close(preview_id)
        self.assertEqual(process.stopped, 1)
        self.assertEqual(process.wait_calls, 1)
        self.assertTrue(temp.exists())

        process.code = 0
        process.release_wait.set()
        self.assertTrue(self._eventually(lambda: not temp.exists()))
        self.assertEqual(process.wait_calls, 1)
        self.assertEqual(status_path.read_bytes(), status_before)
        self.assertEqual(neighbor.read_bytes(), b'reaper')

    def test_uncertain_reaper_exit_retains_temp_and_ownership(self):
        preview_id, entry = self._open_entry()
        status_path = Path(entry['status_path'])
        temp = status_path.parent / '.status.tmp'
        temp.write_bytes(b'')
        status_before = status_path.read_bytes()
        entry['process'].code = 0
        process = _UncertainProcess()
        entry['process'] = process
        settled_before = entry.get('settled')

        reapers = []
        real_thread = threading.Thread
        def record_reaper(*args, **kwargs):
            thread = real_thread(*args, **kwargs)
            reapers.append(thread)
            return thread
        with patch('rdc.desktop_preview.threading.Thread', side_effect=record_reaper):
            self.controller.close(preview_id)
        self.assertEqual(len(reapers), 1)
        reapers[0].join(1.0)
        self.assertFalse(reapers[0].is_alive())
        self.assertTrue(process.kill_attempted.is_set())

        self.assertTrue(temp.exists())
        self.assertEqual(status_path.read_bytes(), status_before)
        self.assertEqual(entry.get('settled'), settled_before)
        self.assertTrue(self.controller._occupies_slot(entry))

        self.controller.close(preview_id)
        self.assertEqual(process.stopped, 1)
        self.assertEqual(process.wait_calls, 1)
        self.assertTrue(temp.exists())

    @unittest.skipUnless(_ACK_CLEANUP_SUPPORTED, 'Native cleanup requires no-follow directory descriptors')
    def test_bounded_nonempty_regular_temp_is_removed(self):
        preview_id, entry = self._open_entry()
        status_path = Path(entry['status_path'])
        temp = status_path.parent / '.status.tmp'
        temp.write_bytes(b'{"status":')
        entry['process'].code = 0

        self.controller.close(preview_id)

        self.assertFalse(temp.exists())

    def test_unsafe_temp_entries_are_not_followed_or_removed(self):
        for case in ('symlink', 'directory', 'oversize', 'hardlink'):
            with self.subTest(case=case):
                preview_id, entry = self._open_entry()
                status_path = Path(entry['status_path'])
                directory = status_path.parent
                temp = directory / '.status.tmp'
                if case == 'symlink':
                    victim = self.state_dir / 'symlink-victim.bin'
                    victim.write_bytes(b'victim')
                    try:
                        temp.symlink_to(victim)
                    except (OSError, NotImplementedError):
                        self.skipTest('symlinks are unavailable')
                elif case == 'directory':
                    temp.mkdir()
                    (temp / 'child').write_bytes(b'child')
                elif case == 'oversize':
                    temp.write_bytes(b'x' * 1025)
                else:
                    source = directory / 'hardlink-source.bin'
                    source.write_bytes(b'linked')
                    os.link(source, temp)
                entry['process'].code = 0

                self.controller.close(preview_id)

                if case == 'symlink':
                    self.assertTrue(temp.is_symlink())
                    self.assertEqual(victim.read_bytes(), b'victim')
                elif case == 'directory':
                    self.assertTrue(temp.is_dir())
                    self.assertEqual((temp / 'child').read_bytes(), b'child')
                elif case == 'oversize':
                    self.assertEqual(temp.read_bytes(), b'x' * 1025)
                else:
                    self.assertEqual(temp.read_bytes(), b'linked')
                    self.assertEqual(source.read_bytes(), b'linked')
                    self.assertEqual(temp.stat().st_nlink, 2)

    def test_symlinked_helper_directory_is_not_followed(self):
        preview_id, entry = self._open_entry()
        status_path = Path(entry['status_path'])
        directory = status_path.parent
        target = self.state_dir / 'redirected-helper'
        target.mkdir()
        target_temp = target / '.status.tmp'
        target_status = target / 'status.json'
        target_neighbor = target / 'neighbor.bin'
        target_temp.write_bytes(b'')
        target_status.write_bytes(b'{"status":"open"}')
        target_neighbor.write_bytes(b'keep')
        moved = directory.with_name(directory.name + '-original')
        directory.rename(moved)
        try:
            directory.symlink_to(target, target_is_directory=True)
        except (OSError, NotImplementedError):
            self.skipTest('symlinks are unavailable')
        entry['process'].code = 0

        self.controller.close(preview_id)

        self.assertTrue(directory.is_symlink())
        self.assertTrue(moved.is_dir())
        self.assertEqual(target_temp.read_bytes(), b'')
        self.assertEqual(target_status.read_bytes(), b'{"status":"open"}')
        self.assertEqual(target_neighbor.read_bytes(), b'keep')
