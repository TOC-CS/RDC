"""Preserve the original durable result while avoiding redundant connections."""
import json
from pathlib import Path
from types import SimpleNamespace
import tempfile
import unittest
from unittest.mock import patch

from rdc.errors import RDCError
from rdc.jobs import Jobs
from rdc.store import Store


class ResultSnapshotTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="rdc-result-snapshot-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.store = Store(self.root / "state")
        self.identity = self.store.device_id
        self.jobs = Jobs.__new__(Jobs)
        self.jobs.store = self.store
        self.jobs.settings = SimpleNamespace(max_read_bytes=8192)
        self.jobs.directory = self.store.directory / "jobs"
        self.jobs.directory.mkdir()
        spec = {"argv": ["/bin/echo", "fixture"], "cwd": str(self.root),
                "timeout": 3, "max_output_bytes": 8192}
        with self.store.connection() as db:
            db.execute("INSERT INTO jobs(id,fingerprint,spec,status,created_at,exit_code,bytes_written) VALUES(?,?,?,?,?,?,?)",
                       ("original", "synthetic", json.dumps(spec), "completed", 1, 0, 8))
        (self.jobs.directory / "original.output").write_bytes(b"fixture\n")

    def test_job_metadata_and_device_identity_one_connection(self):
        with patch.object(self.store, "connection", wraps=self.store.connection) as connection:
            result = self.store.job("original")
        self.assertEqual(connection.call_count, 1)
        self.assertEqual(result["device_id"], self.identity)
        self.assertEqual(result["id"], "original")
        self.assertEqual(result["exit_code"], 0)
        self.assertNotIn("fingerprint", result)
        self.assertNotIn("spec", result)

    def test_output_reuses_authoritative_snapshot_identity(self):
        snapshot = self.store.job("original")
        with patch.object(self.store, "connection", wraps=self.store.connection) as connection:
            output = self.jobs.output("original", job_snapshot=snapshot)
        self.assertEqual(connection.call_count, 0)
        self.assertEqual(output["device_id"], snapshot["device_id"])
        self.assertEqual(output["status"], snapshot["status"])
        self.assertEqual(output["text"], "fixture\n")
        self.assertEqual(output["next_offset"], 8)
        self.assertTrue(output["complete"])

    def test_offset_and_missing_original_identity_are_preserved(self):
        snapshot = self.store.job("original")
        part = self.jobs.output("original", offset=2, limit=3, job_snapshot=snapshot)
        self.assertEqual(part["text"], "xtu")
        self.assertEqual(part["next_offset"], 5)
        with self.assertRaises(RDCError) as ctx:
            self.store.job("missing")
        self.assertEqual(ctx.exception.code, "job_not_found")

    def test_retrieval_without_snapshot_preserves_device_identity(self):
        result = self.jobs.output("original")
        self.assertEqual(result["device_id"], self.identity)
        self.assertEqual(result["text"], "fixture\n")


if __name__ == "__main__":
    unittest.main()
