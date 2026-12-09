"""Exact terminal decision guard evidence from existing clock reads (host only)."""
import copy
import sys
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class DecisionGateTests(unittest.TestCase):
    def trial(self, stage, later, delta):
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        names = {'before_decision': 'decision_started',
                 'after_decision': 'decision_done', 'reserve': 'dispatch_started'}
        import inspect
        lines, first = inspect.getsourcelines(loop.run_local_control)
        line = next(first+i for i,s in enumerate(lines)
                    if s.strip() == names[stage]+' = perf_counter_ns()')
        limit = 200000000 if stage == 'reserve' else 300000000
        origin = clock.now_ns + (50000000 if later else 0)
        reads = calls = 0
        def ns():
            nonlocal reads
            if sys._getframe(1).f_lineno == line and sys._getframe(1).f_code is loop.run_local_control.__code__:
                reads += 1
                if reads == (2 if later else 1):
                    clock.now_ns = origin+limit+delta
            return clock.ns()
        def decide(_):
            nonlocal calls
            calls += 1
            return gesture() if stage == 'reserve' or (later and calls == 1) else None
        with patch.object(loop, 'perf_counter_ns', ns):
            r = loop.run_local_control(mobile, SID, decide,
                max_actions=2 if later else 1, report_slot=slot)
        self.assertEqual(r, slot.read())
        self.assertEqual('decision_deadline' if delta > 0 else
                         'action_limit' if stage == 'reserve' else 'completed', r['status'])
        return r, limit

    def test_exact_failure_marker_and_shape(self):
        for stage in ('before_decision','after_decision','reserve'):
            for later in (False,True):
                for delta in (-1,0,1):
                    with self.subTest(stage=stage,later=later,delta=delta):
                        r, limit = self.trial(stage,later,delta)
                        self.assertEqual(1,r['decision_gate_version'])
                        if delta <= 0:
                            self.assertNotIn('decision_gate_failure',r)
                            continue
                        self.assertEqual(dict(stage=stage,cycle_ns=limit+delta,limit_ns=limit),
                                         r['decision_gate_failure'])
                        for change in (
                            lambda q: q.pop('decision_gate_failure'),
                            lambda q: q['decision_gate_failure'].update(cycle_ns=limit),
                            lambda q: q['decision_gate_failure'].update(limit_ns=True),
                            lambda q: q.update(status='completed'),
                            lambda q: q['decision_gate_failure'].update(stage='invalid'),
                        ):
                            bad=copy.deepcopy(r)
                            change(bad)
                            with self.assertRaises(ValueError):
                                loop._validate_local_report(bad)

    def test_legacy_and_false_deadline(self):
        r,_ = self.trial('after_decision',False,0)
        bad = copy.deepcopy(r)
        bad['status']='decision_deadline'
        bad['decision_attempts'][-1]['outcome']='decision_deadline'
        with self.assertRaises(ValueError):
            loop._validate_local_report(bad)
        bad.pop('decision_gate_version',None)
        loop._validate_local_report(bad)
