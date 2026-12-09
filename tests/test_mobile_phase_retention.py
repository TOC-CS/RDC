"""Synthetic line-boundary interruption and phase evidence tests."""
import copy
import inspect
import sys
import unittest
from unittest.mock import patch

from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class PhaseRetentionTests(unittest.TestCase):
    def strict(self, report):
        loop.validate_revision_extensions(report, publication_gate=1,
                                         decision_gate=1, phase_observation=1)

    def interrupt(self, marker, target, *, check_cleanup=False, foreign=False):
        source, first = inspect.getsourcelines(loop.run_local_control)
        sites = [first+i for i, line in enumerate(source)
                 if line.strip() == marker.strip()]
        # The expiry check occurs in both except and finally; target the
        # latter by its preceding outcome assignment, not by line number.
        if marker.strip() == 'if admission.expired_before_dispatch:':
            site = next(i for i in sites if
                        source[i-first-1].strip() == "sample['native_action_state'] = admission.outcome")
        else:
            site = sites[0]
        clock, slot = Clock(), loop.LocalReportSlot()
        fixture = Fixture(clock)
        primary = KeyboardInterrupt('synthetic line boundary')
        hits = 0
        foreign_admission, foreign_binding = object(), object()

        def trace(frame, event, arg):
            nonlocal hits
            if (event == 'line' and frame.f_code is loop.run_local_control.__code__
                    and frame.f_lineno == site):
                hits += 1
                if hits == target:
                    if foreign:
                        fixture._sessions[SID]['_local_dispatch_admission'] = foreign_admission
                        fixture._sessions[SID]['_local_dispatch_binding'] = foreign_binding
                    raise primary
            return trace

        with patch.object(loop, 'perf_counter_ns', clock.ns):
            with self.assertRaises(KeyboardInterrupt) as caught:
                sys.settrace(trace)
                try:
                    loop.run_local_control(fixture, SID, lambda _: gesture(),
                                           max_actions=3, report_slot=slot)
                finally:
                    sys.settrace(None)
        self.assertIs(caught.exception, primary)
        self.assertEqual(hits, target)
        report = slot.read()
        self.assertIsNotNone(report)
        self.strict(report)
        if check_cleanup:
            session = fixture._sessions[SID]
            if foreign:
                self.assertIs(foreign_admission, session['_local_dispatch_admission'])
                self.assertIs(foreign_binding, session['_local_dispatch_binding'])
            else:
                self.assertNotIn('_local_dispatch_admission', session)
                self.assertNotIn('_local_dispatch_binding', session)
            self.assertIsNone(session['observation_id'])
            self.assertEqual('complete', report['cleanup_status'])
            self.assertEqual(target, sum(n == 'rdc_mobile_visual_gesture'
                                         for n, _ in fixture.calls))
        return report

    def test_first_index_initial_boundary_retains_receipt(self):
        report = self.interrupt("body_phase = 'decision_start'", 1)
        self.assertEqual([1, 'initial'], report['body_phase'])
        self.assertEqual([], report['samples'])
        self.assertEqual([], report['decision_attempts'])

    def test_verified_frame_cannot_be_at_earlier_phase(self):
        for seq in (1, 2, 3):
            report = self.interrupt("body_phase = 'publication'", seq)
            for phase in ('admission', 'wrapper', 'wrapper_return',
                          'driver_validate', 'frame_validate'):
                with self.subTest(seq=seq, phase=phase):
                    bad = copy.deepcopy(report)
                    bad['body_phase'] = [seq, phase]
                    with self.assertRaises(ValueError):
                        self.strict(bad)

    def test_adjacent_decision_markers_and_previous_gate(self):
        for seq in (1, 2):
            early = self.interrupt('decision_failure = None', seq)
            late = self.interrupt("body_phase = 'dispatch_start'", seq)
            for label in ('decision_validate', 'dispatch_start', 'admission'):
                bad = copy.deepcopy(early)
                bad['body_phase'] = [seq, label]
                with self.subTest(seq=seq, label=label), self.assertRaises(ValueError):
                    self.strict(bad)
            for label in ('decision_start', 'callback'):
                bad = copy.deepcopy(late)
                bad['body_phase'] = [seq, label]
                with self.subTest(seq=seq, label=label), self.assertRaises(ValueError):
                    self.strict(bad)
            bad = self.interrupt("report['decision_attempts'].append(attempt)", seq)
            bad['publication_phases'][-1].pop('gate_cycle_ns')
            with self.assertRaises(ValueError):
                self.strict(bad)

    def test_adjacent_wrapper_and_driver_markers(self):
        for seq in (1, 2):
            wrapper = self.interrupt("body_phase = 'wrapper_return'", seq)
            self.assertTrue(wrapper['samples'][-1]['acknowledged'])
            for label in ('admission', 'frame_ready'):
                bad = copy.deepcopy(wrapper)
                bad['body_phase'] = [seq, label]
                with self.subTest(seq=seq, label=label), self.assertRaises(ValueError):
                    self.strict(bad)
            driver = self.interrupt("body_phase = 'frame_validate'", seq)
            for label in ('wrapper', 'wrapper_return'):
                bad = copy.deepcopy(driver)
                bad['body_phase'] = [seq, label]
                with self.subTest(seq=seq, label=label), self.assertRaises(ValueError):
                    self.strict(bad)

    def test_wrapper_phase_required_and_forbidden_observations(self):
        for seq in (1, 2):
            admission = self.interrupt("body_phase = 'wrapper'", seq)
            wrapper = self.interrupt("body_phase = 'wrapper_return'", seq)
            returned = self.interrupt("body_phase = 'driver_validate'", seq)
            self.assertFalse(admission['samples'][-1].get('wrapper_call_entered', False))
            self.assertTrue(wrapper['samples'][-1]['acknowledged'])
            self.assertIn('dispatch_wall_ms', returned['samples'][-1])
            for receipt, phases in (
                    (admission, ('wrapper_return', 'driver_validate')),
                    (wrapper, ('admission', 'driver_validate')),
                    (returned, ('admission',))):
                for phase in phases:
                    bad = copy.deepcopy(receipt)
                    bad['body_phase'] = [seq, phase]
                    with self.subTest(seq=seq, phase=phase), self.assertRaises(ValueError):
                        self.strict(bad)

    def test_interrupted_inner_cleanup_recovers_only_owned_authority(self):
        for seq in (1, 2):
            for marker in (
                    "sample['native_action_state'] = admission.outcome",
                    '                if admission.expired_before_dispatch:',
                    "if session.get('_local_dispatch_admission') is admission:",
                    "session.pop('_local_dispatch_admission', None)",
                    "if session.get('_local_dispatch_binding') is binding:",
                    "session.pop('_local_dispatch_binding', None)"):
                with self.subTest(seq=seq, marker=marker):
                    self.interrupt(marker, seq, check_cleanup=True)

    def test_frame_ready_cannot_have_unverified_elapsed_endpoint(self):
        receipt = self.interrupt("body_phase = 'publication'", 1)
        bad = copy.deepcopy(receipt)
        bad['body_phase'] = [1, 'frame_ready']
        bad['samples'][0]['feedback_verified'] = False
        bad['host_feedback_verified_actions'] = 0
        bad['final_host_feedback_tail_ms'] = None
        bad['final_host_visual_tail_ms'] = round(
            bad['total_ms'] - bad['initial_frame_ms'], 6)
        bad['phase_observations'] = loop._phase_observations(bad)
        with self.assertRaises(ValueError):
            self.strict(bad)

    def test_outer_cleanup_never_clears_foreign_authority(self):
        for seq in (1, 2):
            self.interrupt("sample['native_action_state'] = admission.outcome",
                           seq, check_cleanup=True, foreign=True)

    def test_failed_owned_cleanup_is_quarantined_and_primary_retained(self):
        for key in ('_local_dispatch_admission', '_local_dispatch_binding'):
            with self.subTest(key=key):
                clock, slot = Clock(), loop.LocalReportSlot()
                fixture = Fixture(clock)
                primary = RuntimeError('synthetic owned cleanup fault')

                class FaultySession(dict):
                    def pop(self, name, *default):
                        if name == key:
                            raise primary
                        return super().pop(name, *default)

                session = FaultySession(fixture._sessions[SID])
                fixture._sessions[SID] = session
                with patch.object(loop, 'perf_counter_ns', clock.ns):
                    with self.assertRaises(RuntimeError) as caught:
                        loop.run_local_control(fixture, SID, lambda _: gesture(),
                                               max_actions=2, report_slot=slot)
                self.assertIs(caught.exception, primary)
                report = slot.read()
                self.strict(report)
                self.assertEqual('failed', report['cleanup_status'])
                self.assertIn('owned dispatch authority', report['cleanup_failures'])
                self.assertEqual('cleanup_required', session.get('setup_status'))
                self.assertIsNone(session['observation_id'])
                self.assertEqual(1, sum(n == 'rdc_mobile_visual_gesture'
                                        for n, _ in fixture.calls))

    def test_compound_owned_cleanup_fence_fault_retains_receipt(self):
        for key in ('_local_dispatch_admission', '_local_dispatch_binding'):
            with self.subTest(key=key):
                clock, slot = Clock(), loop.LocalReportSlot()
                fixture = Fixture(clock)
                primary = KeyboardInterrupt('synthetic owned pop')
                fence = RuntimeError('synthetic fence write')
                class FaultySession(dict):
                    def pop(self, name, *default):
                        if name == key:
                            raise primary
                        return super().pop(name, *default)
                    def update(self, *args, **kwargs):
                        if kwargs.get('setup_status') == 'cleanup_required':
                            raise fence
                        return super().update(*args, **kwargs)
                session = FaultySession(fixture._sessions[SID])
                fixture._sessions[SID] = session
                with patch.object(loop, 'perf_counter_ns', clock.ns):
                    with self.assertRaises(KeyboardInterrupt) as caught:
                        loop.run_local_control(fixture, SID, lambda _: gesture(),
                                               max_actions=2, report_slot=slot)
                    self.assertIs(caught.exception, primary)
                    report = slot.read()
                    self.strict(report)
                    self.assertEqual('failed', report['cleanup_status'])
                    self.assertIn('owned dispatch authority', report['cleanup_failures'])
                    self.assertIn('owned authority fence', report['cleanup_failures'])
                    self.assertTrue(fixture._local_authority_fault.is_set())
                    self.assertIsNone(session['observation_id'])
                    before = len(fixture.calls)
                    next_report = loop.run_local_control(fixture, SID, lambda _: gesture())
                    self.assertEqual('session_unavailable', next_report['status'])
                    self.assertEqual(before, len(fixture.calls))
                self.assertEqual(1, sum(n == 'rdc_mobile_visual_gesture'
                                        for n, _ in fixture.calls))
