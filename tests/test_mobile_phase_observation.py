"""Synthetic observation provenance; no device or input outside fixtures."""
import copy
import inspect
import sys
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class PhaseObservationTests(unittest.TestCase):
    def fault(self, marker, target, last=False):
        source, first = inspect.getsourcelines(loop.run_local_control)
        sites = [first+i for i, line in enumerate(source) if line.strip() == marker]
        site = sites[-1] if last else sites[0]
        clock, slot = Clock(), loop.LocalReportSlot()
        fixture = Fixture(clock)
        primary = RuntimeError('synthetic clock')
        hits = 0
        def timed():
            nonlocal hits
            frame = sys._getframe(1)
            if frame.f_code.co_name == 'run_local_control' and frame.f_lineno == site:
                hits += 1
                if hits == target:
                    raise primary
            return clock.ns()
        with patch.object(loop, 'perf_counter_ns', timed):
            with self.assertRaises(RuntimeError) as caught:
                loop.run_local_control(fixture, SID, lambda _: gesture(),
                                       max_actions=3, report_slot=slot)
        self.assertIs(caught.exception, primary)
        report = slot.read()
        self.assertIsNotNone(report)
        self.assertEqual(target, hits)
        return report

    def validate(self, report):
        loop.validate_revision_extensions(report, publication_gate=1, decision_gate=1,
                                          phase_observation=1)

    def test_observed_markers_survive_body_fault(self):
        for marker, last in [('decision_done = perf_counter_ns()', False),
                             ('dispatch_started = perf_counter_ns()', False),
                             ('returned = perf_counter_ns()', True),
                             ('frame_ready = perf_counter_ns()', True)]:
            for target in (1, 2, 3):
                with self.subTest(marker=marker, target=target):
                    report = self.fault(marker, target, last)
                    self.validate(report)
                    for field, keys in [('decision_attempts', ('decision_ms',)),
                                        ('samples', ('dispatch_wall_ms',)),
                                        ('samples', ('driver_ack_ms', 'driver_action_to_frame_ms'))]:
                        if not report[field] or not all(k in report[field][-1] for k in keys):
                            continue
                        bad = copy.deepcopy(report)
                        for key in keys:
                            del bad[field][-1][key]
                        with self.assertRaises(ValueError):
                            self.validate(bad)

    def test_expected_version_and_masks_fail_closed(self):
        report = self.fault('frame_ready = perf_counter_ns()', 1, True)
        self.validate(report)
        for change in ('phase_observation_version', 'phase_observations'):
            bad = copy.deepcopy(report)
            del bad[change]
            with self.assertRaises(ValueError):
                self.validate(bad)
        for value in (True, -1, 8192, '1'):
            bad = copy.deepcopy(report)
            bad['phase_observations'][-1] = value
            with self.assertRaises(ValueError):
                self.validate(bad)
