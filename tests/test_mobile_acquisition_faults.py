"""Host-only synthetic acquisition and wrapper timing fault regressions."""
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from rdc import mobile_local_loop as loop


class AcquisitionFaultTests(unittest.TestCase):
    def test_unknown_acquisition_preserves_single_use_receipt(self):
        for fault in (RuntimeError('acquire'), KeyboardInterrupt()):
            with self.subTest(fault=type(fault).__name__):
                clock, slot = Clock(), loop.LocalReportSlot()
                mobile = Fixture(clock)
                calls = []
                class UncertainLock:
                    def acquire(self, **kwargs):
                        calls.append('acquire')
                        raise fault
                    def release(self):
                        calls.append('release')
                mobile._lock = UncertainLock()
                with patch.object(loop, 'perf_counter_ns', clock.ns):
                    with self.assertRaises(type(fault)) as caught:
                        loop.run_local_control(mobile, SID, lambda _: gesture(), report_slot=slot)
                self.assertIs(fault, caught.exception)
                self.assertEqual(['acquire'], calls)
                self.assertEqual([], mobile.calls)
                report = slot.read()
                self.assertIsNotNone(report)
                self.assertEqual(7, report['terminal_report_version'])
                self.assertEqual('unknown', report['acquisition_ownership'])
                self.assertIs(report['acquisition_interrupted'], not isinstance(fault, Exception))
                self.assertEqual('acquisition', report['terminal_failure'])
                self.assertEqual('not_run', report['cleanup_status'])
                self.assertEqual('internal_error', report['status'])
                self.assertIsNone(report['total_ms'])
                self.assertIsNone(report['cleanup_ms'])
                self.assertEqual(0, report['wrapper_call_attempts'])
                self.assertIsNot(report, slot.read())
                loop._validate_local_report(report)
                for change in ({'acquisition_ownership': 'idle'}, {'acquisition_interrupted': 1},
                               {'total_ms': 0}, {'cleanup_status': 'complete'},
                               {'terminal_failure': 'body'}, {'status': 'busy'},
                               {'terminal_report_version': 5}):
                    with self.assertRaises(ValueError):
                        loop._validate_local_report(report | change)
                with self.assertRaises(loop.RDCError):
                    slot._claim()

    def test_v4_cancellation_cannot_claim_prelock_disposition(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        with patch.object(loop, 'perf_counter_ns', clock.ns), patch.object(
                mobile._local_preview_feed, 'end', side_effect=KeyboardInterrupt()):
            with self.assertRaises(KeyboardInterrupt):
                loop.run_local_control(mobile, SID, lambda _: None, report_slot=slot)
        report = slot.read()
        self.assertEqual(4, report['terminal_report_version'])
        loop._validate_local_report(report)
        for status in ('busy', 'invalid_arguments'):
            with self.assertRaises(ValueError):
                loop._validate_local_report(report | {'status': status})

    def test_valid_wrapper_ack_survives_return_clock_fault(self):
        for fault in (RuntimeError('return clock'), KeyboardInterrupt()):
            with self.subTest(fault=type(fault).__name__):
                clock, slot = Clock(), loop.LocalReportSlot()
                mobile = Fixture(clock)
                original = mobile.call
                armed = False
                def call(name, args):
                    nonlocal armed
                    result = original(name, args)
                    if name == 'rdc_mobile_visual_gesture':
                        armed = True
                    return result
                mobile.call = call
                def now():
                    nonlocal armed
                    if armed:
                        armed = False
                        raise fault
                    return clock.ns()
                with patch.object(loop, 'perf_counter_ns', now):
                    with self.assertRaises(type(fault)) as caught:
                        loop.run_local_control(mobile, SID, lambda _: gesture(), max_actions=2, report_slot=slot)
                self.assertIs(fault, caught.exception)
                report = slot.read()
                self.assertIsNotNone(report)
                self.assertEqual(1, report['wrapper_acknowledged_actions'])
                self.assertEqual(0, report['host_feedback_verified_actions'])
                self.assertNotIn('dispatch_wall_ms', report['samples'][0])
                self.assertEqual(1, report['wrapper_call_attempts'])
                self.assertFalse(mobile._lock._is_owned())
                self.assertIsNone(mobile._sessions[SID]['observation_id'])
                loop._validate_local_report(report)

    def test_wrapper_cancellation_not_replaced_by_secondary_clock_fault(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        original = mobile.call
        primary = KeyboardInterrupt()
        armed = False
        def call(name, args):
            nonlocal armed
            if name == 'rdc_mobile_visual_gesture':
                armed = True
                raise primary
            return original(name, args)
        mobile.call = call
        def now():
            nonlocal armed
            if armed:
                armed = False
                raise RuntimeError('secondary clock')
            return clock.ns()
        with patch.object(loop, 'perf_counter_ns', now):
            with self.assertRaises(KeyboardInterrupt) as caught:
                loop.run_local_control(mobile, SID, lambda _: gesture(), report_slot=slot)
        self.assertIs(primary, caught.exception)
        report = slot.read()
        self.assertIsNotNone(report)
        self.assertEqual(1, report['wrapper_call_attempts'])
        self.assertEqual(0, report['wrapper_acknowledged_actions'])
        self.assertFalse(mobile._lock._is_owned())
        loop._validate_local_report(report)
