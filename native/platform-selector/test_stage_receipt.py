"""Receipt publication failure and no-clobber contracts in private fixtures."""
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import stage_offline_runtime as runtime

class StageReceiptTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="rdc-receipt-test-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.final = self.root / "stage-receipt.json"
        self.receipt = {"scope":"test_fixture", "release":{"id":"baseline"}, "production_release_qualified":False}

    def test_success_publishes_exact_complete_private_receipt(self):
        runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertEqual(json.loads(self.final.read_bytes()), self.receipt)
        self.assertEqual(self.final.stat().st_mode & 0o077, 0)
        self.assertEqual(list(self.root.iterdir()), [self.final])

    def test_serialization_failure_never_publishes_partial_final(self):
        def broken(_data, stream, **_kw):
            stream.write('{"partial":')
            raise OSError("injected write failure")
        with patch.object(runtime.json, "dump", side_effect=broken):
            with self.assertRaises(OSError):
                runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertFalse(self.final.exists())
        self.assertEqual(list(self.root.iterdir()), [])

    def test_file_sync_failure_never_publishes_success_receipt(self):
        with patch.object(runtime.os, "fsync", side_effect=OSError("injected fsync failure")):
            with self.assertRaises(OSError):
                runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertFalse(self.final.exists())
        self.assertEqual(list(self.root.iterdir()), [])

    def test_existing_final_is_never_replaced(self):
        self.final.write_bytes(b"original")
        with self.assertRaises(FileExistsError):
            runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertEqual(self.final.read_bytes(), b"original")
        self.assertEqual(list(self.root.iterdir()), [self.final])

    def test_publish_failure_cleans_only_temporary_file(self):
        sentinel = self.root / "keep"
        sentinel.write_text("unchanged")
        with patch.object(runtime.os, "link", side_effect=OSError("injected publication failure")):
            with self.assertRaises(OSError):
                runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertFalse(self.final.exists())
        self.assertEqual(sentinel.read_text(), "unchanged")
        self.assertEqual(list(self.root.iterdir()), [sentinel])

    def test_directory_sync_failure_preserves_complete_uncertain_receipt(self):
        actual = os.fsync
        def fail_directory(fd):
            import stat
            if stat.S_ISDIR(os.fstat(fd).st_mode):
                raise OSError("injected directory sync failure")
            return actual(fd)
        with patch.object(runtime.os, "fsync", side_effect=fail_directory):
            with self.assertRaises(OSError):
                runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertEqual(json.loads(self.final.read_bytes()), self.receipt)
        self.assertEqual(list(self.root.iterdir()), [self.final])
        with self.assertRaises(FileExistsError):
            runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertEqual(json.loads(self.final.read_bytes()), self.receipt)


    def test_existing_symlink_is_never_followed_or_replaced(self):
        sentinel = self.root / "sentinel"
        sentinel.write_bytes(b"unchanged")
        self.final.symlink_to(sentinel)
        with self.assertRaises(FileExistsError):
            runtime.publish_stage_receipt(self.root, self.receipt)
        self.assertTrue(self.final.is_symlink())
        self.assertEqual(sentinel.read_bytes(), b"unchanged")
        self.assertEqual(set(self.root.iterdir()), {self.final, sentinel})

    def test_process_interruption_before_and_after_publication(self):
        import subprocess, sys
        script = r"""
import json, os, sys
from pathlib import Path
from unittest.mock import patch
import stage_offline_runtime as runtime
root, phase = Path(sys.argv[1]), sys.argv[2]
original = os.link
def interrupted(src, dst, **kwargs):
    if phase == 'after':
        original(src, dst, **kwargs)
    os._exit(77)
with patch.object(runtime.os, 'link', interrupted):
    runtime.publish_stage_receipt(root, json.loads(sys.argv[3]))
"""
        for phase in ("before", "after"):
            with self.subTest(phase=phase):
                root = self.root / phase
                root.mkdir(mode=0o700)
                result = subprocess.run([sys.executable, "-B", "-c", script,
                    str(root), phase, json.dumps(self.receipt)], check=False, capture_output=True)
                self.assertEqual(result.returncode, 77, result.stderr)
                final = root / "stage-receipt.json"
                remnants = list(root.glob(".stage-receipt-*.tmp"))
                self.assertEqual(len(remnants), 1)
                self.assertEqual(json.loads(remnants[0].read_bytes()), self.receipt)
                if phase == "before":
                    self.assertFalse(final.exists())
                else:
                    self.assertEqual(json.loads(final.read_bytes()), self.receipt)
                    with self.assertRaises(FileExistsError):
                        runtime.publish_stage_receipt(root, self.receipt)
                    self.assertEqual(json.loads(final.read_bytes()), self.receipt)
