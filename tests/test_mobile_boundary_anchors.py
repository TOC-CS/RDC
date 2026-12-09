"""Synthetic interruption boundaries, without device operations."""
import inspect
import sys
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class BoundaryAnchorTests(unittest.TestCase):
    def interrupt(self, marker, occurrence=1, foreign=False, after=False):
        source, start = inspect.getsourcelines(loop.run_local_control)
        lines = [start+i+int(after) for i, line in enumerate(source) if marker in line]
        self.assertEqual(1, len(lines))
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        session = mobile._sessions[SID]
        original = mobile._publish_status
        def cleanup():
            clock.advance(40)
            original()
        mobile._publish_status = cleanup
        primary = KeyboardInterrupt()
        hits = []
        foreign_binding, foreign_admission = object(), object()
        def trace(frame, event, arg):
            if (event == 'line' and frame.f_code.co_filename == loop.__file__
                    and frame.f_lineno == lines[0]):
                hits.append(True)
                if len(hits) == occurrence:
                    if foreign:
                        session['_local_dispatch_binding'] = foreign_binding
                        session['_local_dispatch_admission'] = foreign_admission
                    raise primary
            return trace
        previous = sys.gettrace()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            try:
                sys.settrace(trace)
                with self.assertRaises(KeyboardInterrupt) as caught:
                    loop.run_local_control(mobile, SID, lambda f: gesture(),
                                           max_actions=2, report_slot=slot)
            finally:
                sys.settrace(previous)
        self.assertIs(primary, caught.exception)
        self.assertEqual(occurrence, len(hits))
        report = slot.read()
        self.assertIsNotNone(report)
        self.assertFalse(report['physical_qualification'])
        self.assertEqual('body', report['terminal_failure'])
        self.assertIsNone(session['observation_id'])
        if foreign:
            self.assertIs(foreign_binding, session['_local_dispatch_binding'])
            self.assertIs(foreign_admission, session['_local_dispatch_admission'])
        else:
            self.assertNotIn('_local_dispatch_binding', session)
            self.assertNotIn('_local_dispatch_admission', session)
        actions = [n for n, _ in mobile.calls if n == 'rdc_mobile_visual_gesture']
        return report, actions

    def test_interrupt_between_binding_and_admission(self):
        r, actions = self.interrupt("session['_local_dispatch_admission'] = admission")
        self.assertEqual([], actions)
        self.assertEqual(0, r['wrapper_call_attempts'])

    def test_foreign_state_not_removed(self):
        r, actions = self.interrupt("session['_local_dispatch_admission'] = admission", foreign=True)
        self.assertEqual([], actions)
        self.assertEqual(0, r['wrapper_call_attempts'])

    def test_second_verified_frame_is_tail_anchor(self):
        r, actions = self.interrupt("sample.update(feedback_verified=True, closed_loop_ms=", occurrence=2, after=True)
        self.assertEqual(2, len(actions))
        self.assertEqual(2, r['host_feedback_verified_actions'])
        self.assertEqual(40., r['final_host_feedback_tail_ms'])
        self.assertEqual(40., r['final_host_visual_tail_ms'])

    def test_initial_marker_interruption_has_no_tail(self):
        r, actions = self.interrupt("report['initial_frame_ms'] = _ms(started, frame_ready)")
        self.assertEqual([], actions)
        self.assertNotIn('initial_frame_ms', r)
        self.assertIsNone(r['final_host_visual_tail_ms'])
