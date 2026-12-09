"""One explicit worker session reuses only its owning thread's SQLite handle."""
from pathlib import Path
from contextlib import closing
import json
import os
import sys
import time
import sqlite3
import tempfile
import threading
import unittest
from unittest.mock import patch
from concurrent.futures import ThreadPoolExecutor

from rdc.errors import RDCError
from rdc.store import Store
from rdc.worker import run
from rdc.worker_connections import WorkerConnections


class WorkerConnectionScopeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="rdc-worker-scope-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.db = self.root / "fixture.sqlite3"
        self.opens = []
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("CREATE TABLE events (value TEXT)")
        def factory():
            conn = sqlite3.connect(self.db, timeout=1)
            self.opens.append((threading.get_ident(), conn))
            return conn
        self.scope = WorkerConnections(factory)

    def test_owner_reuse_commit_visibility_and_close(self):
        with self.scope.session():
            with self.scope.connection() as first:
                first.execute("INSERT INTO events VALUES ('first')")
            with closing(sqlite3.connect(self.db)) as observer:
                self.assertEqual(observer.execute("SELECT value FROM events").fetchall(), [("first",)])
            with self.scope.connection() as second:
                self.assertIs(first, second)
                second.execute("INSERT INTO events VALUES ('second')")
            self.assertEqual(len(self.opens), 1)
        with self.assertRaises(sqlite3.ProgrammingError):
            first.execute("SELECT 1")
        with self.scope.session():
            with self.scope.connection() as new:
                self.assertIsNot(new, first)
        self.assertEqual(len(self.opens), 2)

    def test_rollback_and_subsequent_checkout(self):
        with self.scope.session():
            with self.assertRaisesRegex(RuntimeError, "fixture"):
                with self.scope.connection() as db:
                    db.execute("INSERT INTO events VALUES ('rolled back')")
                    raise RuntimeError("fixture")
            with self.scope.connection() as db:
                self.assertEqual(db.execute("SELECT * FROM events").fetchall(), [])
                db.execute("INSERT INTO events VALUES ('kept')")
        with closing(sqlite3.connect(self.db)) as db:
            self.assertEqual(db.execute("SELECT * FROM events").fetchall(), [("kept",)])

    def test_cross_thread_checkout_is_independent(self):
        with self.scope.session():
            with self.scope.connection() as owner:
                owner.execute("SELECT 1")
            def secondary():
                with self.scope.connection() as other:
                    self.assertIsNot(owner, other)
                    other.execute("INSERT INTO events VALUES ('other')")
                with self.assertRaises(sqlite3.ProgrammingError):
                    other.execute("SELECT 1")
            with ThreadPoolExecutor(max_workers=1) as pool:
                pool.submit(secondary).result(timeout=5)
            with self.scope.connection() as again:
                self.assertIs(again, owner)
                self.assertEqual(again.execute("SELECT * FROM events").fetchall(), [("other",)])
            self.assertEqual(len(self.opens), 2)
            self.assertNotEqual(self.opens[0][0], self.opens[1][0])

    def test_nested_checkout_does_not_commit_outer_transaction(self):
        with self.scope.session():
            with self.scope.connection() as outer:
                outer.execute("INSERT INTO events VALUES ('outer')")
                with self.scope.connection() as inner:
                    self.assertIsNot(inner, outer)
                    self.assertEqual(inner.execute("SELECT * FROM events").fetchall(), [])
                self.assertTrue(outer.in_transaction)
            with self.scope.connection() as again:
                self.assertIs(outer, again)
                self.assertEqual(again.execute("SELECT * FROM events").fetchall(), [("outer",)])

    def test_session_exclusion_and_reopen(self):
        with self.scope.session():
            with self.assertRaises(RuntimeError):
                with self.scope.session():
                    pass
            def second_session():
                with self.assertRaises(RuntimeError):
                    with self.scope.session():
                        pass
            with ThreadPoolExecutor(max_workers=1) as pool:
                pool.submit(second_session).result(timeout=5)
        with self.scope.session():
            with self.scope.connection() as db:
                self.assertEqual(db.execute("SELECT 1").fetchone(), (1,))

    def test_outside_scope_closes_each_checkout(self):
        with self.scope.connection() as first:
            first.execute("SELECT 1")
        with self.assertRaises(sqlite3.ProgrammingError):
            first.execute("SELECT 1")
        with self.scope.connection() as second:
            self.assertIsNot(first, second)
        self.assertEqual(len(self.opens), 2)

    def test_scope_exception_releases_owner(self):
        with self.assertRaisesRegex(ValueError, "fixture"):
            with self.scope.session():
                with self.scope.connection() as first:
                    first.execute("SELECT 1")
                raise ValueError("fixture")
        with self.assertRaises(sqlite3.ProgrammingError):
            first.execute("SELECT 1")
        with self.scope.session():
            with self.scope.connection() as second:
                second.execute("SELECT 1")


    def test_lazy_factory_failure_does_not_poison_session(self):
        attempts = []
        def intermittent():
            attempts.append(1)
            if len(attempts) == 1:
                raise sqlite3.OperationalError("fixture factory failure")
            return sqlite3.connect(self.db)
        scope = WorkerConnections(intermittent)
        with scope.session():
            with self.assertRaises(sqlite3.OperationalError):
                with scope.connection():
                    pass
            with scope.connection() as db:
                self.assertEqual(db.execute("SELECT 1").fetchone(), (1,))
        self.assertEqual(len(attempts), 2)

    def test_commit_failure_discards_connection_without_replaying(self):
        with closing(sqlite3.connect(self.db)) as db, db:
            db.execute("CREATE TABLE parent (id INTEGER PRIMARY KEY)")
            db.execute("CREATE TABLE child (parent_id INTEGER REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED)")
        def factory():
            db = sqlite3.connect(self.db)
            db.execute("PRAGMA foreign_keys=ON")
            return db
        scope = WorkerConnections(factory)
        with scope.session():
            with self.assertRaises(sqlite3.IntegrityError):
                with scope.connection() as invalid:
                    invalid.execute("INSERT INTO child VALUES (7)")
            with self.assertRaises(sqlite3.ProgrammingError):
                invalid.execute("SELECT 1")
            with scope.connection() as valid:
                self.assertIsNot(valid, invalid)
                self.assertEqual(valid.execute("SELECT * FROM child").fetchall(), [])


class WorkerStoreIntegrationTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="rdc-worker-store-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.state = self.root / "state"
        self.initial = Store(self.state)

    def test_existing_worker_skips_database_bootstrap(self):
        with patch("rdc.store.sqlite3.connect", wraps=sqlite3.connect) as connect:
            attached = Store(self.state, existing_only=True)
            self.assertEqual(connect.call_count, 0)
            with attached.worker_session():
                self.assertEqual(attached.device_id, self.initial.device_id)
                self.assertEqual(attached.get("paused"), "false")
            # Two checkouts on the attached store plus an independent observer:
            # only one attached connection, one observer connection.
            self.assertEqual(connect.call_count, 2)

    def test_existing_worker_does_not_create_missing_state(self):
        missing = self.root / "missing"
        with self.assertRaises(RDCError):
            Store(missing, existing_only=True)
        self.assertFalse(missing.exists())

    def test_existing_worker_rejects_missing_and_redirected_database(self):
        missing = self.root / "empty"
        missing.mkdir()
        with self.assertRaises(RDCError):
            Store(missing, existing_only=True)
        self.assertFalse((missing / "rdc.sqlite3").exists())
        redirected = self.root / "redirected"
        redirected.mkdir()
        (redirected / "rdc.sqlite3").symlink_to(self.initial.path)
        with self.assertRaises(RDCError):
            Store(redirected, existing_only=True)

    def test_existing_worker_connection_cannot_recreate_removed_database(self):
        attached = Store(self.state, existing_only=True)
        self.initial.path.unlink()
        with self.assertRaises(sqlite3.OperationalError):
            with attached.connection():
                pass
        self.assertFalse(self.initial.path.exists())


    def test_existing_worker_rejects_redirected_state_directory(self):
        redirected = self.root / "redirected-directory"
        redirected.symlink_to(self.state, target_is_directory=True)
        with self.assertRaises(RDCError):
            Store(redirected, existing_only=True)

    def test_uri_path_characters_preserve_the_original_database(self):
        # Windows forbids ? in file names. Keep URI fragment and percent escaping on every host.
        unusual = self.root / ("state #% fixture" if os.name == "nt" else "state #?% fixture")
        original = Store(unusual)
        attached = Store(unusual, existing_only=True)
        with attached.worker_session():
            self.assertEqual(attached.device_id, original.device_id)

    @unittest.skipUnless(os.name == "posix", "POSIX URI fast path")
    def test_existing_worker_uri_encoder_matches_pathlib(self):
        from rdc.store import _existing_database_uri
        fixtures = [
            Path("/"), Path("/tmp/space #?%:fixture"),
            Path("//fixture/leading"), Path("/tmp/é漢字/tilde~"),
            Path("/tmp") / os.fsdecode(bytes(range(1, 256))),
            Path("relative fixture #?%"),
        ]
        for path in fixtures:
            with self.subTest(path=repr(path)):
                self.assertEqual(_existing_database_uri(path),
                                 path.absolute().as_uri() + "?mode=rw")

    @unittest.skipUnless(os.name == "posix", "POSIX URI fast path")
    def test_existing_worker_does_not_use_lazy_pathlib_uri_conversion(self):
        unusual = self.root / "state #?% fixture"
        original = Store(unusual)
        attached = Store(unusual, existing_only=True)
        with patch.object(Path, "as_uri", side_effect=AssertionError("lazy URI conversion")):
            with attached.worker_session():
                self.assertEqual(attached.device_id, original.device_id)

    def test_real_worker_uses_one_main_thread_database_connection(self):
        (self.state / "jobs").mkdir()
        spec = {"argv": [sys.executable, "-c", "print('scope-fixture')"],
                "cwd": str(self.root), "timeout": 5, "max_output_bytes": 4096}
        with self.initial.connection() as db:
            db.execute("INSERT INTO jobs(id,fingerprint,spec,status,created_at) VALUES(?,?,?,?,?)",
                       ("scope-fixture", "synthetic", json.dumps(spec), "queued", time.time()))
        real_connect = sqlite3.connect
        owner = threading.get_ident()
        calls = []
        def counted(*args, **kwargs):
            calls.append(threading.get_ident())
            return real_connect(*args, **kwargs)
        with patch("rdc.store.sqlite3.connect", side_effect=counted):
            run(self.state, "scope-fixture")
        self.assertEqual(calls.count(owner), 1, calls)
        record = self.initial.job("scope-fixture")
        self.assertEqual(record["status"], "completed", record)
        self.assertEqual(record["exit_code"], 0)
        self.assertEqual((self.state / "jobs/scope-fixture.output").read_bytes(), ("scope-fixture" + os.linesep).encode("ascii"))


if __name__ == "__main__":
    unittest.main()
