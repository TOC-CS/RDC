"""Exact host-only gate evidence, including the time after publication returns."""
import copy
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class PublicationGateTests(unittest.TestCase):
    def trial(self, seq, delta=0, delay_at_gate=False, fault=False, origin=10**9):
        clock = Clock()
        clock.now_ns = origin
        mobile = Fixture(clock)
        slot = loop.LocalReportSlot()
        real = mobile._local_preview_feed.publish
        calls = 0
        armed = 0
        failure = RuntimeError('gate sample unavailable')
        def publish(*args):
            nonlocal calls, armed
            calls += 1
            if calls == seq + 1:
                delay = (280 if seq == 0 else 250 if seq == 1 else 270)*10**6+delta
                if delay_at_gate or fault:
                    armed = delay if not fault else -1
                else:
                    clock.now_ns += delay
            return real(*args)
        reads = 0
        def now():
            nonlocal armed, reads
            if armed:
                reads += 1
                if reads == 2:
                    delay, armed = armed, 0
                    if delay == -1:
                        raise failure
                    clock.now_ns += delay
            return clock.ns()
        with patch.object(loop, 'perf_counter_ns', now), patch.object(
                mobile._local_preview_feed, 'publish', side_effect=publish):
            if fault:
                with self.assertRaises(RuntimeError) as caught:
                    loop.run_local_control(mobile, SID, lambda _: gesture(),
                                           max_actions=max(seq,1), report_slot=slot)
                self.assertIs(failure, caught.exception)
                report = slot.read()
                self.assertIsNotNone(report)
            else:
                report = loop.run_local_control(mobile, SID,
                    (lambda _: None) if seq == 0 else (lambda _: gesture()),
                    max_actions=max(seq,1), report_slot=slot)
                self.assertEqual(report, slot.read())
        return report

    def test_legacy_success_cannot_contradict_known_deadlines(self):
        for seq in (1,2):
            with self.subTest(seq=seq):
                r = self.trial(seq,1)
                self.assertEqual('publication_deadline',r['status'])
                r.pop('publication_gate_version',None)
                for p in r['publication_phases']:
                    p.pop('gate_cycle_ns',None)
                r['status']='action_limit'
                with self.assertRaises(ValueError):
                    loop._validate_local_report(r)
        r = self.trial(1)
        r.pop('publication_gate_version',None)
        for p in r['publication_phases']:
            p.pop('gate_cycle_ns',None)
        r['samples'][0]['driver_action_to_frame_ms']=300.000001
        with self.assertRaises(ValueError):
            loop._validate_local_report(r)

    def test_exact_gate_boundary_and_status(self):
        for origin in (10**9,10**18):
            for seq in (0,1,2):
                for delta in (-1,0,1):
                    with self.subTest(origin=origin,seq=seq,delta=delta):
                        r=self.trial(seq,delta,True,origin=origin)
                        p=r['publication_phases'][-1]
                        self.assertEqual(1,r['publication_gate_version'])
                        self.assertEqual(300000000+delta,p['gate_cycle_ns'])
                        self.assertEqual('publication_deadline' if delta>0 else
                            'completed' if seq==0 else 'action_limit',r['status'])
                        self.assertFalse(r['physical_qualification'])
                        bad=copy.deepcopy(r)
                        bad['publication_phases'][-1]['gate_cycle_ns']=300000000 if delta>0 else 300000001
                        with self.assertRaises(ValueError):
                            loop._validate_local_report(bad)

    def test_gate_clock_failure_preserves_accepted_outcome(self):
        for seq in (0,1,2):
            with self.subTest(seq=seq):
                r=self.trial(seq,fault=True)
                p=r['publication_phases'][-1]
                self.assertEqual(1,r['publication_gate_version'])
                self.assertEqual('accepted',p['outcome'])
                self.assertIn('return_ms',p)
                self.assertNotIn('gate_cycle_ns',p)
                self.assertEqual('internal_error',r['status'])
                self.assertEqual('body',r['terminal_failure'])
                self.assertEqual(seq,r['wrapper_call_attempts'])

    def test_versioned_gate_shape_and_storage(self):
        r = self.trial(2)
        changes = (
            lambda q: q.update(publication_gate_version=True),
            lambda q: q['publication_phases'][0].pop('gate_cycle_ns'),
            lambda q: q['publication_phases'][1].update(gate_cycle_ns=True),
            lambda q: q['publication_phases'][1].update(gate_cycle_ns=-1),
            lambda q: q['publication_phases'][1].update(gate_cycle_ns=10**15+1),
            lambda q: q['publication_phases'][1].update(gate_cycle_ns=1),
            lambda q: q['publication_phases'][-1].update(gate_cycle_ns=300000001),
            lambda q: q.pop('publication_gate_version'),
        )
        for i, change in enumerate(changes):
            with self.subTest(i=i):
                bad = copy.deepcopy(r)
                change(bad)
                with self.assertRaises(ValueError):
                    loop._validate_local_report(bad)
        clock, slot = Clock(), loop.LocalReportSlot()
        with patch.object(loop, 'perf_counter_ns', clock.ns):
            report = loop.run_local_control(Fixture(clock), SID, lambda _: gesture(),
                                            max_actions=32, report_slot=slot)
        self.assertEqual('action_limit', report['status'])
        self.assertEqual(33, len(report['publication_phases']))
        self.assertEqual(report, slot.read())
        self.assertLessEqual(len(slot._encoded), 65536)
