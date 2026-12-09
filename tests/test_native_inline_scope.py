import sqlite3
import threading
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from rdc.store import Store


class InlineSessionTests(unittest.TestCase):
    def test_concurrent_scopes_reuse_distinct_connections(self):
        with TemporaryDirectory() as tmp:
            store = Store(Path(tmp) / "state")
            barrier = threading.Barrier(2)
            handles = {}
            errors = []

            def collect(name):
                try:
                    with store.inline_session():
                        with store.connection() as first:
                            pass
                        with store.connection() as conn:
                            if conn is not first:
                                raise AssertionError("connection was not reused")
                            handles[name] = conn
                            barrier.wait(timeout=5)
                    try:
                        conn.execute("SELECT 1")
                    except sqlite3.ProgrammingError:
                        pass
                    else:
                        raise AssertionError("inline connection remained open")
                except BaseException as error:
                    errors.append(error)

            threads = [
                threading.Thread(target=collect, args=(name,))
                for name in ("first", "second")
            ]
            for thread in threads:
                thread.start()
            for thread in threads:
                thread.join(timeout=10)

            self.assertEqual(errors, [])
            self.assertFalse(any(thread.is_alive() for thread in threads))
            self.assertIsNot(handles["first"], handles["second"])

    def test_nested_scope_restores_and_rolls_back(self):
        with TemporaryDirectory() as tmp:
            store = Store(Path(tmp) / "state")
            with store.connection() as conn:
                conn.execute("CREATE TABLE inline_scope_probe (value TEXT)")

            with store.inline_session():
                with store.connection() as outer:
                    pass
                with store.inline_session():
                    with store.connection() as inner:
                        pass
                    self.assertIsNot(outer, inner)
                with store.connection() as restored:
                    self.assertIs(restored, outer)

                with store.connection() as checkout:
                    with store.connection() as nested:
                        self.assertIsNot(checkout, nested)

                with self.assertRaisesRegex(RuntimeError, "boom"):
                    with store.connection() as conn:
                        conn.execute(
                            "INSERT INTO inline_scope_probe VALUES ('lost')"
                        )
                        raise RuntimeError("boom")

            with store.connection() as conn:
                self.assertEqual(
                    conn.execute(
                        "SELECT value FROM inline_scope_probe"
                    ).fetchall(),
                    [],
                )
            with self.assertRaises(sqlite3.ProgrammingError):
                outer.execute("SELECT 1")


if __name__ == "__main__":
    unittest.main()
