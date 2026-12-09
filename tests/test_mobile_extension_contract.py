"""Strict revision-selected extension contract; legacy remains readable."""
import copy
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from tests.test_mobile_decision_gate import DecisionGateTests as GateFixture

class ExtensionContractTests(unittest.TestCase):
    def reports(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            success = loop.run_local_control(Fixture(clock), SID,
                lambda _: gesture(), report_slot=slot)
        failure, _ = GateFixture().trial('reserve', False, 1)
        return success, failure

    def test_current_contract_accepts_success_and_terminal_failure(self):
        for report in self.reports():
            loop.validate_revision_extensions(report, publication_gate=1, decision_gate=1)

    def test_downgrade_is_legacy_only(self):
        for report in self.reports():
            for fields in [('publication_gate_version',), ('decision_gate_version',),
                           ('publication_gate_version', 'decision_gate_version')]:
                legacy = copy.deepcopy(report)
                for field in fields:
                    legacy.pop(field)
                    if field == 'decision_gate_version':
                        legacy.pop('decision_gate_failure', None)
                    if field == 'publication_gate_version':
                        for phase in legacy['publication_phases']:
                            phase.pop('deadline_gate_ns', None)
                with self.subTest(fields=fields):
                    with self.assertRaises(ValueError):
                        loop.validate_revision_extensions(legacy, publication_gate=1, decision_gate=1)

    def test_invalid_contract_is_rejected(self):
        report = self.reports()[0]
        for value in (None, True, 0, 2, '1'):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    loop.validate_revision_extensions(report, publication_gate=value, decision_gate=1)

    def test_admitted_attempt_requires_observed_decision_duration(self):
        success = self.reports()[0]
        bad = copy.deepcopy(success)
        del bad['decision_attempts'][0]['decision_ms']
        loop._validate_local_report(bad)  # legacy readability retained
        with self.assertRaises(ValueError):
            loop.validate_revision_extensions(bad, publication_gate=1, decision_gate=1)

    def test_verified_feedback_requires_observed_wrapper_and_driver_timings(self):
        success = self.reports()[0]
        for keys in (('dispatch_wall_ms',), ('driver_ack_ms', 'driver_action_to_frame_ms')):
            with self.subTest(keys=keys):
                bad = copy.deepcopy(success)
                for key in keys:
                    del bad['samples'][0][key]
                loop._validate_local_report(bad)
                with self.assertRaises(ValueError):
                    loop.validate_revision_extensions(bad, publication_gate=1, decision_gate=1)

    def test_normal_terminal_decision_requires_duration(self):
        for later in (False, True):
            for kind in ('stop', 'invalid', 'decision_failed', 'stale'):
                with self.subTest(later=later, kind=kind):
                    clock = Clock()
                    fixture = Fixture(clock)
                    calls = 0
                    def decide(_):
                        nonlocal calls
                        calls += 1
                        clock.advance(7)
                        if later and calls == 1:
                            return gesture()
                        if kind == 'stop':
                            return None
                        if kind == 'invalid':
                            return {}
                        if kind == 'decision_failed':
                            raise RuntimeError('synthetic callback')
                        fixture._sessions[SID]['observation_id'] = 'stale'
                        return gesture()
                    with patch.object(loop, 'perf_counter_ns', clock.ns):
                        slot = loop.LocalReportSlot()
                        loop.run_local_control(fixture, SID, decide, max_actions=2, report_slot=slot)
                    report = slot.read()
                    loop.validate_revision_extensions(report, publication_gate=1, decision_gate=1)
                    bad = copy.deepcopy(report)
                    del bad['decision_attempts'][-1]['decision_ms']
                    loop._validate_local_report(bad)
                    with self.assertRaises(ValueError):
                        loop.validate_revision_extensions(bad, publication_gate=1, decision_gate=1)

    def test_normal_entered_wrapper_requires_wall_and_cycle_end(self):
        for later in (False, True):
            for kind in ('uncertain', 'feedback', 'identity'):
                clock = Clock()
                fixture = Fixture(clock)
                calls = 0
                def decide(_):
                    nonlocal calls
                    calls += 1
                    if not later or calls == 2:
                        fixture.failure = kind
                    return gesture()
                with patch.object(loop, 'perf_counter_ns', clock.ns):
                    slot = loop.LocalReportSlot()
                    loop.run_local_control(fixture, SID, decide, max_actions=2, report_slot=slot)
                report = slot.read()
                loop.validate_revision_extensions(report, publication_gate=1, decision_gate=1)
                for key in ('dispatch_wall_ms', 'closed_loop_ms'):
                    with self.subTest(later=later, kind=kind, key=key):
                        bad = copy.deepcopy(report)
                        del bad['samples'][-1][key]
                        loop._validate_local_report(bad)
                        with self.assertRaises(ValueError):
                            loop.validate_revision_extensions(bad, publication_gate=1, decision_gate=1)
