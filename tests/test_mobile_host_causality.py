"""Synthetic same-clock causal contradictions in the base terminal report."""
import copy
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class HostCausalityTests(unittest.TestCase):
    def report(self):
        clock = Clock()
        def decide(frame):
            clock.advance(10)
            return gesture()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            return loop.run_local_control(Fixture(clock), SID, decide,
                                          max_actions=2, report_slot=loop.LocalReportSlot())

    def test_known_causal_conflicts_rejected(self):
        good = self.report()
        changes = {
            'decision_exceeds_feedback_to_admit':
                lambda r: r['samples'][1].update(decision_ms=11),
            'decision_disagrees_with_attempt':
                lambda r: r['decision_attempts'][1].update(decision_ms=9),
            'first_wrapper_return_after_feedback':
                lambda r: r['samples'][0].update(dispatch_wall_ms=31),
            'second_wrapper_return_after_feedback':
                lambda r: r['samples'][1].update(dispatch_wall_ms=31),
            'publication_before_verified_feedback':
                lambda r: r['publication_phases'][1].update(entry_ms=59, return_ms=59),
            'admission_before_prior_publication_return':
                lambda r: r['publication_phases'][1].update(return_ms=71, duration_ms=11),
        }
        for name, change in changes.items():
            with self.subTest(name=name):
                bad = copy.deepcopy(good)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())

    def test_valid_report_and_missing_partial_return(self):
        good = self.report()
        slot = loop.LocalReportSlot()
        slot._claim()
        slot._store(good)
        self.assertEqual(good, slot.read())
        partial = copy.deepcopy(good)
        partial.update(status='internal_error', terminal_failure='body')
        partial['samples'][1].pop('dispatch_wall_ms')
        slot = loop.LocalReportSlot()
        slot._claim()
        slot._store(partial)
        self.assertEqual(partial, slot.read())

    def extended_report(self, initial_only=False):
        clock = Clock()
        mobile = Fixture(clock)
        mobile._publish_status = lambda: clock.advance(40 if not initial_only else 120)
        def decide(frame):
            if initial_only:
                return None
            clock.advance(10)
            return gesture()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            return loop.run_local_control(mobile, SID, decide, max_actions=2,
                                          report_slot=loop.LocalReportSlot())

    def test_reconcile_terminal_tails_and_cleanup(self):
        good = self.extended_report()
        initial = self.extended_report(initial_only=True)
        self.assertEqual(140, good['total_ms'])
        self.assertEqual(140, initial['total_ms'])
        self.assertEqual(40, good['final_host_feedback_tail_ms'])
        self.assertEqual(120, initial['final_host_visual_tail_ms'])
        def partial(r):
            r.update(status='internal_error', terminal_failure='body')
            r['samples'][0].pop('closed_loop_ms')
            r['samples'][1]['dispatch_wall_ms'] = 100
        cases = [
            ('verified_tail', good, lambda r: r.update(final_host_feedback_tail_ms=1, final_host_visual_tail_ms=1)),
            ('missing_normal_endpoint', good, lambda r: r['samples'][1].pop('closed_loop_ms')),
            ('partial_lower_bound', good, partial),
            ('cleanup_overlaps_publication', good, lambda r: r.update(cleanup_ms=80)),
            ('initial_only_tail', initial, lambda r: r.update(final_host_visual_tail_ms=1)),
        ]
        for name, source, change in cases:
            with self.subTest(name=name):
                bad = copy.deepcopy(source)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())

    def test_terminal_partial_and_rounding_retained(self):
        good = self.extended_report()
        partial = copy.deepcopy(good)
        partial.update(status='internal_error', terminal_failure='body')
        partial['samples'][0].pop('closed_loop_ms')
        partial.update(final_host_feedback_tail_ms=None, final_host_visual_tail_ms=None)
        rounded = copy.deepcopy(good)
        rounded.update(final_host_feedback_tail_ms=40.000001, final_host_visual_tail_ms=40.000001)
        for report in (good, self.extended_report(initial_only=True), partial, rounded):
            slot = loop.LocalReportSlot()
            slot._claim()
            slot._store(report)
            self.assertEqual(report, slot.read())

    def test_residual_partial_and_nonadmitted_bounds(self):
        good = self.extended_report()
        initial = self.extended_report(initial_only=True)
        def partial(r):
            r.update(status='internal_error', terminal_failure='body')
            r['samples'][0].pop('closed_loop_ms')
            r['samples'][0]['dispatch_wall_ms'] = 45
            r.update(final_host_feedback_tail_ms=None, final_host_visual_tail_ms=None)
        cases = [
            ('partial_wrapper_overlaps_publication', good, partial),
            ('stop_after_total', initial, lambda r: r['decision_attempts'][0].update(decision_ms=130)),
            ('stop_overlaps_cleanup', initial, lambda r: (
                r['decision_attempts'][0].update(decision_ms=30), r.update(cleanup_ms=120))),
        ]
        for name, source, change in cases:
            with self.subTest(name=name):
                bad = copy.deepcopy(source)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())

    def test_nonadmitted_decision_boundary_and_unknown_retained(self):
        initial = self.extended_report(initial_only=True)
        exact = copy.deepcopy(initial)
        exact['decision_attempts'][0]['decision_ms'] = 10
        exact['cleanup_ms'] = 110
        unknown = copy.deepcopy(initial)
        unknown.update(status='internal_error', terminal_failure='body')
        unknown['decision_attempts'][0].pop('decision_ms')
        for report in (exact, unknown):
            slot = loop.LocalReportSlot()
            slot._claim()
            slot._store(report)
            self.assertEqual(report, slot.read())

    def test_unknown_origin_relative_cycle_and_tail_bounds(self):
        partial = self.extended_report()
        partial.update(status='internal_error', terminal_failure='body')
        partial['samples'][0].pop('closed_loop_ms')
        slot = loop.LocalReportSlot()
        slot._claim()
        slot._store(partial)
        self.assertEqual(partial, slot.read())
        for name, change in (
            ('relative_cycle', lambda r: r['samples'][1].update(closed_loop_ms=1)),
            ('tail_before_known_work', lambda r: r.update(
                final_host_feedback_tail_ms=100, final_host_visual_tail_ms=100)),
            ('tail_after_publication_entry', lambda r: r.update(
                final_host_feedback_tail_ms=39, final_host_visual_tail_ms=39)),
        ):
            with self.subTest(name=name):
                bad = copy.deepcopy(partial)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())

    def test_unknown_origin_tail_rounding_and_absence(self):
        partial = self.extended_report()
        partial.update(status='internal_error', terminal_failure='body')
        partial['samples'][0].pop('closed_loop_ms')
        for tail in (None, 40.000001, 39.999999):
            candidate = copy.deepcopy(partial)
            candidate.update(final_host_feedback_tail_ms=tail, final_host_visual_tail_ms=tail)
            slot = loop.LocalReportSlot()
            slot._claim()
            slot._store(candidate)
            self.assertEqual(candidate, slot.read())

    def test_propagated_partial_interval_and_cleanup(self):
        partial = self.extended_report()
        partial.update(status='internal_error', terminal_failure='body')
        partial['samples'][0].pop('closed_loop_ms')
        def shifted(r, endpoint):
            r['samples'][1].update(feedback_to_dispatch_ms=30., closed_loop_ms=60.)
            r['publication_phases'][2].update(entry_ms=endpoint, return_ms=endpoint)
            r.update(total_ms=endpoint+40, final_host_feedback_tail_ms=40.,
                     final_host_visual_tail_ms=40.)
        def cycle_conflict(r):
            r['samples'][1]['closed_loop_ms'] = 90.
        def missing_publication(r, tail):
            r['publication_phases'].pop()
            r['preview_publication_outcomes']['accepted'] -= 1
            r.update(final_host_feedback_tail_ms=tail, final_host_visual_tail_ms=tail)
        for name, change in (
            ('propagated_gap_and_wall', lambda r: shifted(r, 110.)),
            ('propagated_known_cycle', cycle_conflict),
            ('tail_after_cleanup', lambda r: missing_publication(r, 20.)),
        ):
            with self.subTest(name=name):
                bad = copy.deepcopy(partial)
                change(bad)
                slot = loop.LocalReportSlot()
                slot._claim()
                with self.assertRaises(ValueError):
                    slot._store(bad)
                self.assertIsNone(slot.read())
        for change in (lambda r: shifted(r, 120.),
                       lambda r: missing_publication(r, 40.),
                       lambda r: missing_publication(r, None)):
            candidate = copy.deepcopy(partial)
            change(candidate)
            slot = loop.LocalReportSlot()
            slot._claim()
            slot._store(candidate)
            self.assertEqual(candidate, slot.read())

    def test_prior_endpoint_intersection_before_cycle_translation(self):
        for count, minimum in ((2, 170.), (3, 230.), (4, 290.)):
            clock = Clock()
            mobile = Fixture(clock)
            mobile._publish_status = lambda: clock.advance(40)
            def decide(frame):
                clock.advance(10)
                return gesture()
            with patch.object(loop, 'perf_counter_ns', clock.ns):
                base = loop.run_local_control(mobile, SID, decide, max_actions=count,
                                              report_slot=loop.LocalReportSlot())
            # This legacy interval fixture deliberately shifts earlier
            # timestamps; it has no independently observed gate samples.
            base.pop('publication_gate_version')
            for phase in base['publication_phases']:
                phase.pop('gate_cycle_ns', None)
            base.update(status='internal_error', terminal_failure='body')
            base['samples'][0].pop('closed_loop_ms')
            for index in range(1, count):
                base['samples'][index].update(feedback_to_dispatch_ms=30.,
                                              closed_loop_ms=90. if index == 1 else 60.)
                t = 100. if index == 1 else 170. + 60. * (index - 2)
                base['publication_phases'][index].update(entry_ms=t, return_ms=t)
            for endpoint in (minimum-20., minimum-10., minimum-1., minimum-0.000001,
                             minimum, minimum+10., minimum+20., minimum+21.):
                with self.subTest(count=count, endpoint=endpoint):
                    candidate = copy.deepcopy(base)
                    candidate['publication_phases'][-1].update(entry_ms=endpoint,
                                                               return_ms=endpoint)
                    candidate.update(total_ms=endpoint+40, final_host_feedback_tail_ms=40.,
                                     final_host_visual_tail_ms=40.)
                    slot = loop.LocalReportSlot()
                    slot._claim()
                    if minimum-0.000002 <= endpoint <= minimum+(20. if count == 2 else 0.):
                        slot._store(candidate)
                        self.assertEqual(candidate, slot.read())
                    else:
                        with self.assertRaises(ValueError):
                            slot._store(candidate)
                        self.assertIsNone(slot.read())
