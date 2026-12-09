import tempfile
import unittest
from pathlib import Path

from rdc.store import Store


class TerminalAdmissionPlanTests(unittest.TestCase):
    def test_existing_history_is_preserved_and_admission_skips_terminal_rows(self):
        with tempfile.TemporaryDirectory() as tmp:
            state = Path(tmp) / 'state'
            store = Store(state)
            with store.connection() as db:
                # Model a pre-upgrade ledger. Include an active and completed
                # job to establish that adding the index preserves both.
                db.execute('DROP INDEX IF EXISTS jobs_active_status')
                db.executemany(
                    'INSERT INTO jobs(id, fingerprint, spec, status, created_at) '
                    'VALUES (?, ?, ?, ?, ?)',
                    [(str(i), 'test', '{}', 'completed', 1) for i in range(512)]
                    + [('active', 'test', '{}', 'running', 1)],
                )
            reopened = Store(state)
            with reopened.connection() as db:
                self.assertEqual(db.execute('SELECT COUNT(*) FROM jobs').fetchone()[0], 513)
                self.assertEqual(db.execute("SELECT status FROM jobs WHERE id='active'").fetchone()[0], 'running')
                queries = [
                    "SELECT count(*) FROM jobs WHERE status IN ('queued','running','cancelling')",
                    "UPDATE jobs SET status='interrupted', finished_at=0, error='' "
                    "WHERE status IN ('queued','running','cancelling') AND COALESCE(heartbeat,created_at)<0",
                ]
                for query in queries:
                    with self.subTest(query=query):
                        plan = ' '.join(row[3] for row in db.execute('EXPLAIN QUERY PLAN ' + query))
                        self.assertIn('jobs_active_status', plan)
                        self.assertNotIn('SCAN jobs', plan)
