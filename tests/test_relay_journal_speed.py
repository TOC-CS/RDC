"""Relay maintenance must scale with ready work and preserve recovery identities."""
import sqlite3
import tempfile
import unittest
from pathlib import Path

from rdc.relay import Journal


class JournalPerformance(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name) / 'relay.sqlite3'
        self.j = Journal(self.path, 'fixture')
        self.addCleanup(lambda: self.j.close())

    def add(self, key, state, request, result, when):
        self.j.db.execute('INSERT INTO operations VALUES (?,?,?,?,?,?,?,?,?)',
                          (key, 'claim', 'digest', request, 30000, state, result, when, when))
        self.j.db.commit()

    def test_utf8_boundary_and_tombstones(self):
        self.add('old', 'undeliverable', 'é', '🎵', 1)
        self.add('new', 'delivered', None, 'abc', 2)
        self.add('waiting', 'ready', 'keep', 'bytes', 0)
        self.j.prune_results(max_bytes=9)
        self.assertEqual(self.j.get('old')['result_json'], '🎵')
        self.j.prune_results(max_bytes=8)
        old = self.j.get('old')
        self.assertEqual(old['state'], 'undeliverable')
        self.assertIsNone(old['request_json'])
        self.assertIsNone(old['result_json'])
        self.assertEqual(self.j.get('new')['result_json'], 'abc')
        self.assertEqual(self.j.get('waiting')['result_json'], 'bytes')

    def test_large_backlog_prunes_in_order_and_survives_reopen(self):
        for i in range(151):
            self.add(str(i), 'delivered', None, 'é', 1)  # tied timestamps across pages
        self.j.close()
        self.j = Journal(self.path, 'fixture')
        self.j.prune_results(max_bytes=4)
        self.assertEqual(self.j.db.execute('SELECT count(*) FROM operations').fetchone()[0], 151)
        self.assertEqual([r[0] for r in self.j.db.execute(
            'SELECT operation_id FROM operations WHERE result_json IS NOT NULL ORDER BY updated,rowid')],
            ['149', '150'])

    def test_empty_outbox_has_bounded_query_work(self):
        with self.j.db:
            self.j.db.executemany('INSERT INTO operations VALUES (?,?,?,?,?,?,?,?,?)',
                ((str(i),'c','h',None,0,'delivered','x'*64,i,i) for i in range(5000)))
        steps = []
        self.j.db.set_progress_handler(lambda: steps.append(1) or 0, 100)
        try:
            self.assertEqual(list(self.j.pending()), [])
        finally:
            self.j.db.set_progress_handler(None, 0)
        self.assertLess(len(steps), 5)

    def test_retention_does_not_read_every_stored_payload(self):
        self.add('a','delivered',None,'é',1)
        statements = []
        self.j.db.set_trace_callback(statements.append)
        self.j.prune_results()
        sql = next(s for s in statements if 'SUM(' in s.upper())
        plan = ' '.join(str(r[3]) for r in self.j.db.execute('EXPLAIN QUERY PLAN '+sql))
        self.assertIn('relay_terminal_bytes', plan)

    def test_upgrade_legacy_writes_and_rollback(self):
        self.j.close()
        with sqlite3.connect(self.path) as db:
            db.execute('DROP INDEX IF EXISTS relay_terminal_bytes')
            db.execute('DROP INDEX IF EXISTS relay_ready_created')
            db.execute("INSERT INTO operations VALUES ('a','c','h','x',1,'ready','abc',1,1)")
        db.close()
        self.j = Journal(self.path,'fixture')
        self.assertEqual([op.operation_id for op,_ in self.j.pending()], ['a'])
        with sqlite3.connect(self.path) as old:
            old.execute("UPDATE operations SET state='delivered',request_json=NULL WHERE operation_id='a'")
        old.close()
        self.j.prune_results(max_bytes=2)
        self.assertIsNone(self.j.get('a')['result_json'])
