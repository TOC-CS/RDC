"""Publication gate causality, including terminal decisions, host only."""
import copy
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class GateCausalityTests(unittest.TestCase):
    def receipt(self, count, stop=False, delay=1):
        clock = Clock()
        n = 0
        def decide(_):
            nonlocal n
            n += 1
            clock.advance(delay)
            return None if stop and n == count + 1 else gesture()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            return loop.run_local_control(Fixture(clock), SID, decide,
                max_actions=count + int(stop), report_slot=loop.LocalReportSlot())

    def test_admitted_gate_before_decision(self):
        for count in (1, 2, 4, 8, 32):
            r = self.receipt(count)
            for i in sorted({0, count-1}):
                origin = sum(x['closed_loop_ms'] for x in r['samples'][:max(0,i-1)])
                frame = r['initial_frame_ms'] if i == 0 else sum(
                    x['closed_loop_ms'] for x in r['samples'][:i])
                row = r['samples'][i]
                start = frame + row['feedback_to_dispatch_ms'] - row['decision_ms']
                for delta in (0, .5, 2):
                    with self.subTest(count=count, i=i, delta=delta):
                        q = copy.deepcopy(r)
                        q['publication_phases'][i]['gate_cycle_ns'] = round((start-origin+delta)*1e6)
                        if delta:
                            with self.assertRaises(ValueError):
                                loop._validate_local_report(q)
                        else:
                            loop._validate_local_report(q)

    def test_terminal_gate_before_decision(self):
        for count in (0, 1, 3):
            r = self.receipt(count, True, 5)
            origin = sum(x['closed_loop_ms'] for x in r['samples'][:max(0,count-1)])
            end = r['total_ms'] - r['cleanup_ms']
            for delta in (0, 4):
                with self.subTest(count=count, delta=delta):
                    q = copy.deepcopy(r)
                    q['publication_phases'][count]['gate_cycle_ns'] = round((end-origin-5+delta)*1e6)
                    if delta:
                        with self.assertRaises(ValueError):
                            loop._validate_local_report(q)
                    else:
                        loop._validate_local_report(q)
