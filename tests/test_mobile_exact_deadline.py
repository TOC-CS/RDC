"""Host-only exact integer clock boundary tests; no device or transport."""
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Fixture, SID, gesture


class ExactClock:
    def __init__(self, origin):
        self.tick = origin

    def __call__(self):
        return self.tick / 1_000_000_000

    def ns(self):
        return self.tick

    def advance(self, ms):
        self.tick += round(ms * 1_000_000)


class ExactDeadlineTests(unittest.TestCase):
    def test_reserve_admission_is_origin_independent(self):
        for origin in (1_000_000_000, 1_000_000_000_000_000_000):
            for delta in (-1, 0, 1):
                with self.subTest(origin=origin, delta_ns=delta):
                    clock = ExactClock(origin)
                    mobile = Fixture(clock)
                    slot = loop.LocalReportSlot()
                    def decide(_):
                        clock.tick = origin + 200_000_000 + delta
                        return gesture()
                    with patch.object(loop, 'perf_counter_ns', clock.ns):
                        report = loop.run_local_control(mobile, SID, decide, report_slot=slot)
                    self.assertEqual('action_limit' if delta <= 0 else 'decision_deadline',
                                     report['status'])
                    self.assertEqual(int(delta <= 0), report['wrapper_call_attempts'])
                    self.assertFalse(report['physical_qualification'])
                    self.assertEqual(report, slot.read())

    def test_native_permit_boundary_is_origin_independent(self):
        for origin in (1_000_000_000, 1_000_000_000_000_000_000):
            for delta in (-1, 0, 1):
                with self.subTest(origin=origin, delta_ns=delta):
                    clock = ExactClock(origin)
                    mobile = Fixture(clock)
                    original = mobile.call
                    def call(name, args):
                        if name == 'rdc_mobile_visual_gesture':
                            session = mobile._sessions[SID]
                            permit = session['_local_dispatch_admission']
                            clock.tick = origin + 200_000_000 + delta
                            permit.enter(*session['_local_dispatch_binding'])
                            permit.enter_transport(*session['_local_dispatch_binding'])
                            permit.acknowledge()
                        return original(name, args)
                    mobile.call = call
                    with patch.object(loop, 'perf_counter_ns', clock.ns):
                        report = loop.run_local_control(mobile, SID, lambda _: gesture())
                    self.assertEqual('action_limit' if delta <= 0 else 'dispatch_deadline',
                                     report['status'])
                    self.assertEqual(int(delta <= 0), report['protocol_acknowledged_actions'])
                    self.assertEqual(int(delta > 0), report['native_action_outcomes']['proven_not_submitted'])
