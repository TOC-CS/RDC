import os
from pathlib import Path
import tempfile
import time
import unittest
import uuid
from unittest.mock import patch

from rdc import desktop_preview_cleanup as cleanup


@unittest.skipUnless(os.name == "posix", "uses owner-only POSIX IPC metadata")
class LegacyPreviewCleanupTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.state = Path(self.temp.name).resolve()
        self.root = self.state / "desktop-preview-helper"
        self.root.mkdir(mode=0o700)
        self.bundle = self.root / "RDC Desktop Preview.app"
        self.bundle.mkdir()
        self.addCleanup(patch.stopall)
        self.guard = patch.object(cleanup, "_ensure_stopped").start()

    def entry(self):
        directory = self.root / str(uuid.uuid4())
        directory.mkdir(mode=0o700)
        return directory

    def private(self, path, value=b"private-fixture"):
        path.write_bytes(value)
        path.chmod(0o600)
        return path

    def clean(self, apply=True, cutoff=None):
        return cleanup.clean_legacy_frames(self.state, time.time_ns() if cutoff is None else cutoff,
                                           apply=apply, retired_pid=12347)

    def test_removes_named_and_interrupted_atomic_payloads_only(self):
        directory = self.entry()
        frame = self.private(directory / "frame.json", b"truncated payload")
        pending = self.private(directory / ("." + str(uuid.uuid4()) + ".tmp"))
        status = self.private(directory / "status.json", b'{"status":"starting"}')
        other = self.private(self.bundle / "frame.json")
        dry = self.clean(apply=False)
        self.assertEqual((dry["eligible_files"], dry["removed_files"]), (2, 0))
        self.assertTrue(frame.exists())
        # Image contents must never be read, including torn writes or malformed JSON.
        with patch.object(Path, "read_bytes", side_effect=AssertionError("read frame data")):
            changed = self.clean()
        self.assertEqual(changed["removed_files"], 2)
        self.assertFalse(frame.exists())
        self.assertFalse(pending.exists())
        self.assertTrue(status.exists())
        self.assertTrue(other.exists())
        self.assertEqual(self.clean()["eligible_files"], 0)

    def test_crash_during_first_write_can_leave_only_partial_frame_temp(self):
        directory = self.entry()
        pending = self.private(directory / ("." + str(uuid.uuid4()) + ".tmp"), b"")
        confirmed = self.clean()
        self.assertEqual(confirmed["removed_files"], 1)
        self.assertFalse(pending.exists())

    def test_foreign_or_redirected_entries_are_preserved(self):
        outside = self.private(self.state / "protected-frame")
        entries = []
        for scenario in ("symlink-file", "hardlink", "public-file", "public-dir", "unknown", "oversize-status"):
            d = self.entry()
            f = d / "frame.json"
            if scenario == "symlink-file":
                f.symlink_to(outside)
            elif scenario == "hardlink":
                os.link(outside, f)
            else:
                self.private(f)
            if scenario == "public-file": f.chmod(0o644)
            if scenario == "public-dir": d.chmod(0o755)
            if scenario == "unknown": self.private(d / "keep.txt")
            if scenario == "oversize-status": self.private(d / "status.json", b"x"*1025)
            entries.append(f)
        (self.root / str(uuid.uuid4())).symlink_to(self.state, target_is_directory=True)
        named_elsewhere = self.root / "other"
        named_elsewhere.mkdir()
        self.private(named_elsewhere / "frame.json")
        report = self.clean()
        self.assertEqual(report["removed_files"], 0)
        self.assertEqual(report["unsafe_directories"], 7)
        self.assertTrue(all(f.exists() for f in entries))
        self.assertTrue((named_elsewhere / "frame.json").exists())
        self.assertTrue(outside.exists())

    def test_post_cutover_source_and_raced_file_survive(self):
        cutoff = time.time_ns() - 1_000_000_000
        d = self.entry()
        f = self.private(d / "frame.json")
        self.assertEqual(self.clean(cutoff=cutoff)["recent_directories"], 1)
        self.assertTrue(f.exists())
        real_stat = os.stat
        seen = 0
        def change_before_second_stat(path, *args, **kwargs):
            nonlocal seen
            if path == "frame.json" and kwargs.get("dir_fd") is not None:
                seen += 1
                if seen == 2:
                    replacement = self.private(d / "replacement", b"fresh")
                    os.replace(replacement, f)
            return real_stat(path, *args, **kwargs)
        with patch.object(cleanup.os, "stat", side_effect=change_before_second_stat):
            report = self.clean()
        self.assertEqual(report["removed_files"], 0)
        self.assertGreater(report["changed_directories"], 0)
        self.assertEqual(f.read_bytes(), b"fresh")

    def test_active_or_ambiguous_owner_prevents_mutation(self):
        f = self.private(self.entry() / "frame.json")
        self.guard.side_effect = RuntimeError("activity unconfirmed")
        with self.assertRaisesRegex(RuntimeError, "activity unconfirmed"):
            self.clean()
        self.assertTrue(f.exists())

    def test_private_root_required_and_no_helper_root_is_clean(self):
        self.bundle.rmdir()
        self.root.rmdir()
        self.assertEqual(self.clean()["eligible_files"], 0)
        elsewhere = self.state / "elsewhere"
        elsewhere.mkdir()
        self.root.symlink_to(elsewhere, target_is_directory=True)
        with self.assertRaises((OSError,ValueError)): self.clean()
        self.root.unlink()
        self.state.chmod(0o755)
        with self.assertRaises((OSError,ValueError)): self.clean()

    def test_retired_pid_and_helper_guard(self):
        patch.stopall()
        with self.assertRaises(RuntimeError): cleanup._ensure_stopped(os.getpid())
        with patch.object(os, "kill", side_effect=ProcessLookupError), \
                patch.object(cleanup, "_helper_running", return_value=True):
            with self.assertRaises(RuntimeError): cleanup._ensure_stopped(987654)
        with patch.object(os, "kill", side_effect=PermissionError):
            with self.assertRaises((RuntimeError, PermissionError)): cleanup._ensure_stopped(987654)
        with patch.object(os, "kill", side_effect=ProcessLookupError), \
                patch.object(cleanup, "_helper_running", return_value=False):
            cleanup._ensure_stopped(987654)

    def test_dry_counts_need_no_pid_but_apply_requires_one(self):
        patch.stopall()
        f = self.private(self.entry() / "frame.json")
        self.assertEqual(cleanup.clean_legacy_frames(self.state, time.time_ns())["eligible_files"], 1)
        with self.assertRaises(ValueError): cleanup.clean_legacy_frames(self.state, time.time_ns(), apply=True)
        self.assertTrue(f.exists())
