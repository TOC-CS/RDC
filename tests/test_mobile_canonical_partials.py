"""Synthetic line-boundary faults; no live mobile operations."""
import inspect
import sys
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class CanonicalPartialTests(unittest.TestCase):
    def interrupt_after(self, marker, *, before=False):
        source, start = inspect.getsourcelines(loop.run_local_control)
        lines = [start+i+(0 if before else 1) for i, line in enumerate(source) if marker in line]
        self.assertEqual(1, len(lines))
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        primary = KeyboardInterrupt()
        fired = []
        def trace(frame, event, arg):
            if (event == 'line' and frame.f_code.co_filename == loop.__file__
                    and frame.f_lineno == lines[0] and not fired):
                fired.append(True)
                raise primary
            return trace
        previous = sys.gettrace()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            try:
                sys.settrace(trace)
                with self.assertRaises(KeyboardInterrupt) as caught:
                    loop.run_local_control(mobile, SID, lambda f: gesture(), report_slot=slot)
            finally:
                sys.settrace(previous)
        self.assertIs(primary, caught.exception)
        self.assertEqual([True], fired)
        report = slot.read()
        self.assertIsNotNone(report)
        self.assertEqual('body', report['terminal_failure'])
        self.assertFalse(report['physical_qualification'])
        self.assertIsNone(mobile._sessions[SID]['observation_id'])
        return report, [n for n, _ in mobile.calls if n == 'rdc_mobile_visual_gesture']

    def test_admission_append_is_canonical(self):
        r, actions = self.interrupt_after("report['samples'].append(sample)")
        self.assertEqual(1, r['admitted_local_actions'])
        self.assertEqual('admitted', r['decision_attempts'][0]['outcome'])
        self.assertEqual(0, r['wrapper_call_attempts'])
        self.assertEqual([], actions)

    def test_ack_flag_is_canonical(self):
        r, actions = self.interrupt_after("sample['acknowledged'] = True")
        self.assertEqual(1, r['wrapper_acknowledged_actions'])
        self.assertEqual(1, r['acknowledged_actions'])
        self.assertEqual(0, r['host_feedback_verified_actions'])
        self.assertEqual(1, len(actions))

    def test_publication_outcome_is_canonical(self):
        r, actions = self.interrupt_after("phase['outcome'] = 'accepted' if accepted is True else 'rejected'")
        self.assertEqual('accepted', r['publication_phases'][0]['outcome'])
        self.assertEqual({'accepted': 1, 'rejected': 0, 'error': 0}, r['preview_publication_outcomes'])
        self.assertEqual([], actions)

    def test_verified_feedback_retains_cycle_duration(self):
        r, actions = self.interrupt_after("sample.update(feedback_verified=True, closed_loop_ms=")
        self.assertEqual(1, r['host_feedback_verified_actions'])
        self.assertEqual(50., r['samples'][0]['closed_loop_ms'])
        self.assertEqual(1, len(actions))

    def test_unobserved_publication_return_remains_unknown(self):
        r, actions = self.interrupt_after("phase['outcome'] = 'accepted' if accepted is True else 'rejected'", before=True)
        self.assertEqual('unknown', r['publication_phases'][0]['outcome'])
        self.assertEqual({'accepted': 0, 'rejected': 0, 'error': 0}, r['preview_publication_outcomes'])
        self.assertEqual([], actions)
