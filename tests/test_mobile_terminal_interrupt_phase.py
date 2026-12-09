"""Synthetic failure and monotonic timing contracts; no physical controls."""
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from rdc import mobile_local_loop as loop

class TerminalInterruptPhaseTests(unittest.TestCase):
    def setUp(self):
        self.clock = Clock()
        self.mobile = Fixture(self.clock)

    def run_loop(self, decide=lambda frame: gesture(), **kw):
        with patch.object(loop, 'perf_counter_ns', self.clock.ns):
            return loop.run_local_control(self.mobile, SID, decide, **kw)

    def test_initial_only_tail_distinct_from_action_feedback(self):
        def cleanup():
            self.clock.advance(350)
        with patch.object(self.mobile, '_publish_status', side_effect=cleanup):
            report = self.run_loop(lambda frame: None)
        self.assertEqual(370., report['total_ms'])
        self.assertEqual(350., report['final_host_visual_tail_ms'])
        self.assertIsNone(report['final_host_feedback_tail_ms'])

    def test_interrupted_wrapper_retains_elapsed_unknown(self):
        real = self.mobile.call
        interrupt = KeyboardInterrupt()
        def call(name, args):
            if name == 'rdc_mobile_visual_gesture':
                self.clock.advance(175)
                raise interrupt
            return real(name, args)
        with patch.object(self.mobile, 'call', side_effect=call):
            with self.assertRaises(KeyboardInterrupt) as caught:
                self.run_loop()
        self.assertIs(interrupt, caught.exception)
        row = interrupt.rdc_local_report['samples'][0]
        self.assertEqual(175., row['dispatch_wall_ms'])
        self.assertEqual(195., row['closed_loop_ms'])
        self.assertEqual('unknown', row['native_action_state'])
        self.assertFalse(row['acknowledged'])

    def test_handoff_interrupt_does_not_mask_primary(self):
        primary = RuntimeError('primary fixture')
        slot = loop.LocalReportSlot()
        with patch.object(self.mobile._local_preview_feed, 'publish', side_effect=primary), patch.object(loop.LocalReportSlot, '_store', side_effect=KeyboardInterrupt()):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(report_slot=slot)
        self.assertIs(primary, caught.exception)
        self.assertEqual('failed', primary.rdc_local_report['handoff_status'])
        self.assertIsNone(slot.read())

    def test_handoff_interrupt_without_primary_is_propagated(self):
        slot = loop.LocalReportSlot()
        interrupt = KeyboardInterrupt()
        with patch.object(loop.LocalReportSlot, '_store', side_effect=interrupt):
            with self.assertRaises(KeyboardInterrupt) as caught:
                self.run_loop(report_slot=slot)
        self.assertIs(interrupt, caught.exception)
        self.assertIsNone(slot.read())
