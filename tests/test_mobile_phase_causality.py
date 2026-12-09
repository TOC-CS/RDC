"""Phase causality tests on synthetic host receipts only."""
import copy
import unittest
from rdc import mobile_local_loop as loop
from tests import test_mobile_phase_observation as observation

class PhaseCausalityTests(unittest.TestCase):
    def strict(self, report):
        loop.validate_revision_extensions(report, publication_gate=1,
                                         decision_gate=1, phase_observation=1)

    def test_body_phase_impossible_at_frame_clock_failure(self):
        fixture = observation.PhaseObservationTests()
        for seq in (1, 2, 3):
            report = fixture.fault('frame_ready = perf_counter_ns()', seq, True)
            self.strict(report)
            for phase in ([0, 'initial'], [1, 'callback'],
                          [seq, 'publication'], [seq+1, 'wrapper']):
                with self.subTest(seq=seq, phase=phase):
                    bad = copy.deepcopy(report)
                    bad['body_phase'] = phase
                    with self.assertRaises(ValueError):
                        self.strict(bad)

    def test_real_partial_phase_records(self):
        fixture = observation.PhaseObservationTests()
        for marker, last in [('decision_started = perf_counter_ns()', False),
                             ('decision_done = perf_counter_ns()', False),
                             ('dispatch_started = perf_counter_ns()', False),
                             ('returned = perf_counter_ns()', True),
                             ('frame_ready = perf_counter_ns()', True)]:
            for seq in (1, 2, 3):
                with self.subTest(marker=marker, seq=seq):
                    self.strict(fixture.fault(marker, seq, last))

    def test_publication_label_at_next_loop_index_boundary(self):
        fixture = observation.PhaseObservationTests()
        for seq in (2, 3):
            report = fixture.fault('decision_started = perf_counter_ns()', seq)
            report['body_phase'] = [seq, 'publication']
            self.strict(report)
