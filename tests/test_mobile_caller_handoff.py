"""Caller-owned diagnostic handoff contracts; no real device or disk I/O."""
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from rdc import mobile_local_loop as loop

class CallerHandoffTests(unittest.TestCase):
    def setUp(self):
        self.clock=Clock()
        self.mobile=Fixture(self.clock)

    def run_loop(self, slot, decide=lambda f:gesture(), **kwargs):
        with patch.object(loop,'perf_counter_ns',self.clock.ns):
            return loop.run_local_control(self.mobile,SID,decide,report_slot=slot,**kwargs)

    def test_handoff_independent_of_exception_attribute(self):
        class Restrictive(RuntimeError):
            @property
            def rdc_local_report(self):
                raise AttributeError('no report')
        slot=loop.LocalReportSlot()
        exc=Restrictive('private fixture')
        with patch.object(self.mobile._local_preview_feed,'end',side_effect=exc):
            with self.assertRaises(Restrictive) as caught:
                self.run_loop(slot)
        self.assertIs(exc,caught.exception)
        report=slot.read()
        self.assertEqual('cleanup',report['terminal_failure'])
        self.assertEqual(1,report['host_feedback_verified_actions'])
        self.assertNotIn('private fixture',str(report))

    def test_slot_is_one_shot_and_returns_independent_copy(self):
        slot=loop.LocalReportSlot()
        result=self.run_loop(slot)
        self.assertEqual(result,slot.read())
        result['samples'].clear()
        snapshot=slot.read()
        self.assertEqual(1,len(snapshot['samples']))
        snapshot['samples'].clear()
        self.assertEqual(1,len(slot.read()['samples']))
        calls=len(self.mobile.calls)
        with self.assertRaises(loop.RDCError):
            self.run_loop(slot)
        self.assertEqual(calls,len(self.mobile.calls))

    def test_early_invalid_request_is_delivered(self):
        slot=loop.LocalReportSlot()
        self.assertIsNone(slot.read())
        report=self.run_loop(slot,max_actions=0)
        self.assertEqual('invalid_arguments',report['status'])
        self.assertEqual(report,slot.read())
        self.assertEqual([],self.mobile.calls)

    def test_primary_and_cleanup_error_keep_original_and_handoff(self):
        slot=loop.LocalReportSlot()
        exc=RuntimeError('primary fixture')
        with patch.object(self.mobile._local_preview_feed,'publish',side_effect=exc), \
             patch.object(self.mobile._local_preview_feed,'end',side_effect=RuntimeError('cleanup fixture')):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(slot)
        self.assertIs(exc,caught.exception)
        self.assertEqual('body',slot.read()['terminal_failure'])
        self.assertEqual(['preview end'],slot.read()['cleanup_failures'])
        self.assertEqual(0,slot.read()['admitted_local_actions'])

    def test_handoff_storage_failure_does_not_replace_primary(self):
        slot=loop.LocalReportSlot()
        exc=RuntimeError('primary fixture')
        with patch.object(loop.LocalReportSlot,'_store',side_effect=RuntimeError('slot fixture')), \
             patch.object(self.mobile._local_preview_feed,'publish',side_effect=exc):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(slot)
        self.assertIs(exc,caught.exception)
        self.assertEqual('failed',exc.rdc_local_report['handoff_status'])
        self.assertIsNone(slot.read())
