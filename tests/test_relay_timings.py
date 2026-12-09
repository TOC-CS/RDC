import sqlite3
import unittest

from rdc.relay_journal import enable_timings, timing_summary


class TimingTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(':memory:')
        self.addCleanup(self.db.close)
        self.db.execute('CREATE TABLE operations(state,created,updated,expires_at_ms,result_json)')
        enable_timings(self.db)

    def finish(self, created, ready, end, state='delivered'):
        self.db.execute("INSERT INTO operations VALUES ('ready',?,?,?,?)",
                        (created, ready, (created+8)*1000, 'private-media'))
        self.db.execute("UPDATE operations SET state=?,updated=? WHERE state='ready'", (state,end))

    def test_separate_result_upload_and_local_time(self):
        self.finish(10,10.25,13)
        self.finish(20,20.5,21,'undeliverable')
        report=timing_summary(self.db,30)
        self.assertEqual(report['delivered'],1)
        self.assertEqual(report['undeliverable'],1)
        self.assertEqual(report['receipt_to_ready_ms']['median'],250)
        self.assertEqual(report['ready_to_ack_ms']['median'],2750)
        self.assertEqual(report['remaining_at_receipt_ms']['p95'],8000)
        self.assertNotIn('private-media',str(report))
        self.assertNotIn('private-media',str(self.db.execute('SELECT * FROM relay_delivery_times').fetchall()))

    def test_invalid_clocks_are_excluded_and_history_bounded(self):
        for i in range(520):
            self.finish(i,i+.1,i+.2)
        self.finish(530,529,531)
        enable_timings(self.db)
        self.assertEqual(self.db.execute('SELECT COUNT(*) FROM relay_delivery_times').fetchone()[0],512)
        report=timing_summary(self.db,30)
        self.assertEqual(report['invalid_clock'],1)
        self.assertEqual(report['ready_to_ack_ms']['count'],29)
        with self.assertRaises(ValueError):
            timing_summary(self.db,0)

    def test_rollback_and_retention_edits_create_no_delivery(self):
        self.db.commit()
        self.finish(0,1,2)
        self.db.rollback()
        self.assertEqual(timing_summary(self.db,10)['delivered'],0)
        self.finish(0,1,2)
        self.db.execute('UPDATE operations SET result_json=NULL')
        self.assertEqual(timing_summary(self.db,10)['delivered'],1)
