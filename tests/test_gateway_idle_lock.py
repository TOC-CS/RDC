"""Read-only gateway checks must not take an unnecessary SQLite write lock."""
import sqlite3
import tempfile
import unittest
from pathlib import Path
from unittest.mock import AsyncMock

from rdc.gateway_standalone import (
    DeviceSocket, StandaloneGateway, UNKNOWN_MS, initialize,
)


class IdleLockContracts(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="rdc-idle-lock-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name) / "state"
        initialize(self.root)
        self.now = UNKNOWN_MS + 100000
        self.gateway = StandaloneGateway(self.root, clock=lambda: self.now)
        self.addCleanup(self.gateway.db.close)
        self.gateway.db.execute("PRAGMA busy_timeout=0")
        socket = DeviceSocket(AsyncMock(), pending=True)
        socket.last_seen_ms = self.now
        socket.registered_catalog = self.gateway.catalog
        self.gateway.sockets.add(socket)

    def put(self, identifier, state, expires, *, claimed=None, unknown=None):
        self.gateway.db.execute(
            """INSERT INTO operations
               (id,request_key,request_digest,request_json,tool,mutating,state,
                created_ms,expires_ms,claimed_ms,claim_id,unknown_since_ms)
               VALUES(?,?, 'fixture-digest','{}','rdc_file_read',0,?,?,?,?,?,?)""",
            (identifier, identifier, state, self.now-1, expires,
             claimed, "fixture-claim" if claimed is not None else None, unknown),
        )

    def busy(self):
        db = sqlite3.connect(self.root / "journal.sqlite3", isolation_level=None)
        self.addCleanup(db.close)
        db.execute("BEGIN IMMEDIATE")
        self.addCleanup(db.rollback)
        return db

    def test_status_reads_during_unrelated_writer_without_update(self):
        self.put("fresh", "queued", self.now+1000)
        self.put("active", "claimed", self.now+1000, claimed=self.now)
        self.put("old-unknown", "claimed", 1, claimed=1, unknown=2)
        self.busy()
        value = self.gateway.status()
        self.assertTrue(value["online"])
        self.assertTrue(value["catalog_ready"])
        self.assertEqual(value["pending_operations"], 2)

    def test_idle_claim_reads_during_writer_without_begin(self):
        self.put("active", "claimed", self.now+1000, claimed=self.now)
        self.put("old-unknown", "claimed", 1, claimed=1, unknown=2)
        self.busy()
        self.assertIsNone(self.gateway.claim())
        self.assertFalse(self.gateway.db.in_transaction)

    def test_status_still_persists_exact_expiry_and_uncertainty(self):
        self.put("expired", "queued", self.now)
        self.put("fresh", "queued", self.now+1)
        self.put("stale", "claimed", 1, claimed=self.now-UNKNOWN_MS-1)
        self.put("boundary", "claimed", 1, claimed=self.now-UNKNOWN_MS)
        self.assertEqual(self.gateway.status()["pending_operations"], 2)
        self.assertEqual(self.gateway.recover("expired")["state"], "expired")
        self.assertEqual(self.gateway.recover("stale")["state"], "unknown")
        self.assertEqual(self.gateway.recover("fresh")["state"], "queued")
        self.assertEqual(self.gateway.recover("boundary")["state"], "claimed")
        self.now -= 100
        self.assertEqual(self.gateway.recover("stale")["state"], "unknown")
        self.assertEqual(self.gateway.recover("expired")["state"], "expired")

    def test_claim_still_retires_expired_and_stale_originals(self):
        self.put("expired", "queued", self.now)
        self.put("stale", "claimed", 1, claimed=self.now-UNKNOWN_MS-1)
        self.assertIsNone(self.gateway.claim())
        self.assertEqual(self.gateway.recover("expired")["state"], "expired")
        self.assertEqual(self.gateway.recover("stale")["state"], "unknown")

    def test_claim_never_skips_new_eligible_work_or_replays(self):
        self.assertIsNone(self.gateway.claim())
        first, fresh = self.gateway.enqueue("fixture-first", "{}", "rdc_file_read", False)
        self.assertTrue(fresh)
        second, fresh = self.gateway.enqueue("fixture-second", "{}", "rdc_file_read", False)
        self.assertTrue(fresh)
        self.assertEqual(self.gateway.claim()["id"], first)
        self.assertEqual(self.gateway.claim()["id"], second)
        self.assertIsNone(self.gateway.claim())
        self.assertEqual(self.gateway.enqueue("fixture-first", "{}", "rdc_file_read", False),
                         (first, False))
        self.assertEqual(self.gateway.recover(first)["state"], "claimed")

    def test_queued_claim_still_requires_commit_under_contention(self):
        self.put("eligible", "queued", self.now+1000)
        db = self.busy()
        with self.assertRaises(sqlite3.OperationalError):
            self.gateway.claim()
        db.rollback()
        self.assertEqual(self.gateway.recover("eligible")["state"], "queued")
        self.assertEqual(self.gateway.claim()["id"], "eligible")
        self.assertIsNone(self.gateway.claim())

    def test_real_expiry_still_requires_commit(self):
        self.put("due", "queued", self.now)
        db = self.busy()
        with self.assertRaises(sqlite3.OperationalError):
            self.gateway.status()
        db.rollback()
        self.assertEqual(self.gateway.status()["pending_operations"], 0)
        self.assertEqual(self.gateway.recover("due")["state"], "expired")

    def test_duplicate_and_conflict_are_reads_during_writer(self):
        g = self.gateway
        args = ("same", "{}", "rdc_file_read", False)
        ident, fresh = g.enqueue(*args)
        self.assertTrue(fresh)
        self.busy()
        self.assertEqual(g.enqueue(*args), (ident, False))
        for raw, tool, mutating in [("[]", args[2], False), ("{}", "other", False),
                                    ("{}", args[2], True)]:
            with self.assertRaisesRegex(ValueError, "request_id_conflict"):
                g.enqueue("same", raw, tool, mutating)
        with self.assertRaises(sqlite3.OperationalError):
            g.enqueue("new", *args[1:])

    def test_admission_rechecks_after_racing_insert(self):
        import hashlib
        g = self.gateway
        other = sqlite3.connect(self.root / "journal.sqlite3", isolation_level=None)
        self.addCleanup(other.close)
        def race(sql):
            if sql.startswith("BEGIN IMMEDIATE"):
                other.execute("""INSERT INTO operations
                    (id,request_key,request_digest,request_json,tool,mutating,state,created_ms,expires_ms)
                    VALUES('winner','race',?,'{}','rdc_file_read',0,'queued',?,?)""",
                    (hashlib.sha256(b"{}").hexdigest(), self.now, self.now+1000))
        g.db.set_trace_callback(race)
        self.addCleanup(g.db.set_trace_callback, None)
        self.assertEqual(g.enqueue("race", "{}", "rdc_file_read", False), ("winner", False))

    def completion_fixture(self):
        import hashlib
        g = self.gateway
        ident, _ = g.enqueue("job", "{}", "rdc_file_read", False)
        claim = g.claim()
        raw = '{"content":[]}'
        return dict(id=ident, claimId=claim["claimId"], requestDigest=claim["requestDigest"],
                    resultJson=raw, resultDigest=hashlib.sha256(raw.encode()).hexdigest())

    def test_completion_requires_unchanged_claim_at_write(self):
        g = self.gateway
        frame = self.completion_fixture()
        # Inject a fence change on this connection immediately before the
        # write. An independent writer cannot enter an IMMEDIATE transaction.
        def race(sql):
            if sql.lstrip().startswith("UPDATE operations SET state='completed'"):
                g.db.execute("UPDATE operations SET claim_id='replacement' WHERE id=?", (frame["id"],))
        g.db.set_trace_callback(race)
        self.addCleanup(g.db.set_trace_callback, None)
        with self.assertRaisesRegex(ValueError, "operation_not_claimed"):
            g.complete(frame)
        self.assertEqual(g.recover(frame["id"])["state"], "claimed")

    def test_completion_notifies_only_after_independent_read_sees_commit(self):
        g = self.gateway
        frame = self.completion_fixture()
        other = sqlite3.connect(self.root / "journal.sqlite3", isolation_level=None)
        self.addCleanup(other.close)
        seen = []
        class Notice:
            def set(self):
                seen.append(other.execute("SELECT state FROM operations WHERE id=?",
                                          (frame["id"],)).fetchone()[0])
        g.waiters[frame["id"]] = [Notice()]
        self.assertFalse(g.complete(frame)["duplicate"])
        self.assertTrue(g.complete(frame)["duplicate"])
        self.assertEqual(seen, ["completed"])


if __name__ == "__main__":
    unittest.main()
