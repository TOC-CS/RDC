"""Synthetic fake-clock publication phase contracts, no physical input."""
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from rdc import mobile_local_loop as loop


class PublicationPhaseTests(unittest.TestCase):
    def setUp(self):
        self.clock = Clock()
        self.mobile = Fixture(self.clock)

    def run_loop(self, decide, **kwargs):
        with patch.object(loop, 'perf_counter_ns', self.clock.ns):
            return loop.run_local_control(self.mobile, SID, decide, **kwargs)

    def test_expired_initial_publication_never_enters_decision(self):
        real = self.mobile._local_preview_feed.publish
        def delayed(*args):
            self.clock.advance(350)
            return real(*args)
        with patch.object(self.mobile._local_preview_feed, 'publish', side_effect=delayed):
            report = self.run_loop(lambda frame: self.fail('expired decision entered'))
        self.assertEqual('publication_deadline', report['status'])
        self.assertEqual(0, report['local_decision_attempts'])
        self.assertEqual(0, report['admitted_local_actions'])
        self.assertEqual([{'sequence': 0, 'outcome': 'accepted',
                           'entry_ms': 20., 'return_ms': 370., 'duration_ms': 350.,
                           'gate_cycle_ns': 370000000}],
                         report['publication_phases'])

    def test_late_final_publication_is_not_action_limit(self):
        real = self.mobile._local_preview_feed.publish
        calls = []
        def delayed(*args):
            calls.append(1)
            if len(calls) == 2:
                self.clock.advance(350)
            return real(*args)
        with patch.object(self.mobile._local_preview_feed, 'publish', side_effect=delayed):
            report = self.run_loop(lambda frame: gesture())
        self.assertEqual('publication_deadline', report['status'])
        self.assertEqual(1, report['host_feedback_verified_actions'])
        self.assertEqual(50., report['samples'][0]['closed_loop_ms'])
        self.assertEqual(350., report['publication_phases'][1]['duration_ms'])
        self.assertEqual(350., report['final_host_feedback_tail_ms'])
        self.assertFalse(report['physical_qualification'])

    def test_interrupt_duration_is_retained_without_inventing_outcome(self):
        slot = loop.LocalReportSlot()
        primary = KeyboardInterrupt()
        def decide(frame):
            self.clock.advance(75)
            raise primary
        with self.assertRaises(KeyboardInterrupt) as caught:
            self.run_loop(decide, report_slot=slot)
        self.assertIs(primary, caught.exception)
        attempt = slot.read()['decision_attempts'][0]
        self.assertEqual('unknown', attempt['outcome'])
        self.assertEqual(75., attempt['decision_ms'])
        self.assertEqual(0, slot.read()['admitted_local_actions'])

    def test_secondary_publication_clock_fault_preserves_primary_and_outcome(self):
        for primary in (RuntimeError('feed'), KeyboardInterrupt(), None):
            with self.subTest(primary=type(primary).__name__):
                self.clock = Clock()
                self.mobile = Fixture(self.clock)
                slot = loop.LocalReportSlot()
                timer_fault = RuntimeError('timer')
                armed = False
                real = self.mobile._local_preview_feed.publish
                def publish(*args):
                    nonlocal armed
                    armed = True
                    if primary is not None:
                        raise primary
                    return real(*args)
                def clock():
                    nonlocal armed
                    if armed:
                        armed = False
                        raise timer_fault
                    return self.clock.ns()
                expected = primary if primary is not None else timer_fault
                with patch.object(loop, 'perf_counter_ns', clock), patch.object(
                        self.mobile._local_preview_feed, 'publish', side_effect=publish) as call:
                    with self.assertRaises(type(expected)) as caught:
                        loop.run_local_control(self.mobile, SID, lambda frame: self.fail(
                            'decision entered after missing clock'), report_slot=slot)
                self.assertIs(expected, caught.exception)
                report = slot.read()
                self.assertIsNotNone(report)
                phase = report['publication_phases'][0]
                self.assertEqual('error' if primary is not None else 'accepted', phase['outcome'])
                self.assertNotIn('return_ms', phase)
                self.assertNotIn('duration_ms', phase)
                self.assertEqual(1, call.call_count)
                self.assertEqual(0, report['wrapper_call_attempts'])
                self.assertEqual('complete', report['cleanup_status'])
                self.assertFalse(report['physical_qualification'])
