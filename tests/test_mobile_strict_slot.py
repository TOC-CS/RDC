"""Bounded numeric receipt contracts, synthetic host fixtures only."""
import copy
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from rdc import mobile_local_loop as loop

class StrictSlotTests(unittest.TestCase):
    def report(self, **kwargs):
        clock = Clock()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            return loop.run_local_control(Fixture(clock), SID, lambda f: gesture(), **kwargs)

    def test_malformed_shapes_rejected(self):
        good = self.report()
        good['handoff_status'] = 'delivered'
        mutations = [
            lambda r: r['samples'][0].update(extra='private'),
            lambda r: r['samples'][0].update(contact_count=True),
            lambda r: r['samples'][0].update(sequence=0),
            lambda r: r['samples'][0].update(decision_ms=-1),
            lambda r: r.update(status='arbitrary'),
            lambda r: r.update(protocol_acknowledged_actions=1),
            lambda r: r['publication_phases'][0].update(return_ms=-1),
            lambda r: r.update(decision_attempts=r['decision_attempts']*33),
            lambda r: r['publication_phases'][0].update(entry_ms=21, return_ms=20),
            lambda r: r['publication_phases'][0].update(duration_ms=50),
        ]
        for change in mutations:
            with self.subTest(change=change):
                bad = copy.deepcopy(good)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())

    def test_capacity_and_protocol_unknown_allowed(self):
        slot = loop.LocalReportSlot()
        report = self.report(max_actions=32, report_slot=slot)
        self.assertEqual(32, report['host_feedback_verified_actions'])
        self.assertEqual(0, report['protocol_acknowledged_actions'])
        self.assertEqual(report, slot.read())

    def test_postcommit_interrupt_distinguished(self):
        clock = Clock()
        mobile = Fixture(clock)
        slot = loop.LocalReportSlot()
        primary = RuntimeError('primary')
        store = loop.LocalReportSlot._store
        def commit_interrupt(self, report):
            store(self, report)
            raise KeyboardInterrupt()
        with patch.object(loop, 'perf_counter_ns', clock.ns), patch.object(loop.LocalReportSlot, '_store', commit_interrupt), patch.object(mobile._local_preview_feed, 'publish', side_effect=primary):
            with self.assertRaises(RuntimeError) as caught:
                loop.run_local_control(mobile, SID, lambda f: gesture(), report_slot=slot)
        self.assertIs(primary, caught.exception)
        self.assertEqual('delivered', slot.read()['handoff_status'])
        self.assertEqual('delivered', primary.rdc_local_report['handoff_status'])
        self.assertEqual('interrupted', primary.rdc_local_report['handoff_return_status'])

    def test_causal_cross_field_contradictions(self):
        good = self.report()
        good['handoff_status'] = 'delivered'
        def refused(r):
            r['samples'][0].update(native_action_state='proven_not_submitted', expired_before_dispatch=True)
            r['native_action_outcomes'].update(unknown=0, proven_not_submitted=1)
        def ack_no_entry(r):
            r['samples'][0].update(native_action_state='protocol_ack', wrapper_call_entered=False,
                                   acknowledged=False, feedback_verified=False)
            r['native_action_outcomes'].update(unknown=0, protocol_ack=1)
            r.update(protocol_acknowledged_actions=1, wrapper_call_attempts=0,
                     acknowledged_actions=0, wrapper_acknowledged_actions=0, host_feedback_verified_actions=0)
        def rejected(r):
            r['publication_phases'][0]['outcome'] = 'rejected'
            r['preview_publication_outcomes'].update(accepted=1, rejected=1)
        mutations = {
            'refusal_with_feedback': refused,
            'ack_without_entry': ack_no_entry,
            'cycle_exceeds_total': lambda r: r['samples'][0].update(closed_loop_ms=r['total_ms']+1),
            'initial_after_publication': lambda r: r.update(initial_frame_ms=r['publication_phases'][0]['entry_ms']+1),
            'missing_initial': lambda r: r.pop('initial_frame_ms'),
            'publication_after_rejection': rejected,
            'cleanup_failure_without_failure': lambda r: r.update(terminal_failure='cleanup'),
            'missing_feedback_tails': lambda r: r.update(final_host_feedback_tail_ms=None, final_host_visual_tail_ms=None),
        }
        for name, change in mutations.items():
            with self.subTest(case=name):
                bad = copy.deepcopy(good)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())
