"""Decision guard stage feasibility, synthetic host evidence only."""
import copy
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests import test_mobile_decision_gate as prior
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class DecisionStageTests(unittest.TestCase):
    def test_impossible_stage_relabels_and_start(self):
        for later in (False, True):
            original, _ = prior.DecisionGateTests().trial('after_decision', later, 30_000_000)
            for name, mutate in (
                ('late_start', lambda r: r['decision_attempts'][-1].update(decision_ms=1)),
                ('reserve_long_decision', lambda r: r['decision_gate_failure'].update(stage='reserve', limit_ns=200_000_000)),
            ):
                with self.subTest(later=later, name=name):
                    bad = copy.deepcopy(original)
                    mutate(bad)
                    with self.assertRaises(ValueError):
                        loop._validate_local_report(bad)

    def test_integral_reserve_and_late_valid_sample(self):
        for later in (False, True):
            r, _ = prior.DecisionGateTests().trial('reserve', later, 100_000_001)
            loop._validate_local_report(r)
            bad = copy.deepcopy(r)
            bad['decision_gate_failure']['limit_ns'] -= 1
            with self.assertRaises(ValueError):
                loop._validate_local_report(bad)

    def test_zero_reserve_limit(self):
        c, slot = Clock(), loop.LocalReportSlot()
        m = Fixture(c)
        g = gesture()
        with patch.object(loop, 'perf_counter_ns', c.ns):
            r = loop.run_local_control(m, SID, lambda _: loop.Gesture(g.contacts, 200, 50), report_slot=slot)
        self.assertEqual(r, slot.read())
        self.assertEqual(r['decision_gate_failure']['limit_ns'], 0)
        self.assertEqual(r['status'], 'decision_deadline')
