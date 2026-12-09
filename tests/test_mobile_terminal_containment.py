"""Host-only containment regressions for terminal cleanup interruptions."""
import threading
import unittest
from unittest.mock import patch

from rdc import mobile_local_loop as loop
from rdc.errors import RDCError
from rdc.mobile import Mobile
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from tests.test_mobile_visual_input import VisualDriver


class TerminalContainmentTests(unittest.TestCase):
    def strict(self, slot):
        report = slot.read()
        self.assertIsNotNone(report)
        loop.validate_revision_extensions(report, publication_gate=1,
                                         decision_gate=1, phase_observation=1)
        return report

    def test_event_publication_failure_retains_primary_and_receipt(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        m = Fixture(clock)
        m._preview_revoke_fault = threading.Event()
        primary = KeyboardInterrupt('fixture primary')
        secondary = KeyboardInterrupt('fixture event')
        class Fault(dict):
            def pop(self, key, *args):
                if key == '_local_dispatch_admission':
                    raise primary
                return super().pop(key, *args)
        s = Fault(m._sessions[SID])
        m._sessions[SID] = s
        with patch.object(m._local_authority_fault, 'set', side_effect=secondary), \
             patch.object(loop, 'perf_counter_ns', clock.ns):
            with self.assertRaises(KeyboardInterrupt) as caught:
                loop.run_local_control(m, SID, lambda _: gesture(), report_slot=slot)
            self.assertIs(caught.exception, primary)
            report = self.strict(slot)
            self.assertIn('owned authority fence', report['cleanup_failures'])
            self.assertIsNone(s['observation_id'])
            before = len(m.calls)
            self.assertEqual('session_unavailable', loop.run_local_control(
                m, SID, lambda _: gesture())['status'])
            self.assertEqual(before, len(m.calls))

    def test_compound_preview_teardown_never_returns_retained_frame(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        m = Fixture(clock)
        m._preview_revoke_fault = threading.Event()
        m._invalidate = lambda s: Mobile._invalidate(m, s)
        primary = KeyboardInterrupt('fixture revoke')
        secondary = RuntimeError('fixture teardown')
        with patch.object(m._local_preview_feed, 'revoke', side_effect=primary), \
             patch.object(m._local_preview_feed, 'quarantine', side_effect=secondary), \
             patch.object(m._local_preview_feed, 'end', side_effect=secondary), \
             patch.object(m._preview_revoke_fault, 'set', side_effect=secondary), \
             patch.object(loop, 'perf_counter_ns', clock.ns):
            with self.assertRaises(KeyboardInterrupt) as caught:
                loop.run_local_control(m, SID, lambda _: None, report_slot=slot)
            self.assertIs(caught.exception, primary)
            self.strict(slot)
            self.assertIsNone(m._sessions[SID]['observation_id'])
            with self.assertRaises(RDCError):
                Mobile.local_preview_snapshot(m, SID)

    def test_public_paths_fail_closed_after_interrupted_revoke(self):
        m = VisualDriver({'first':{'platformName':'iOS','automationName':'XCUITest',
            'endpoint':'http://127.0.0.1:4723','capabilities':{
            'appium:udid':'fixture','appium:bundleId':'org.example.first'}}})
        sid = m.call('rdc_mobile_start', {'profile':'first'})['session_id']
        try:
            m.call('rdc_mobile_screenshot', {'session_id':sid,'include_observation':True})
            primary = KeyboardInterrupt('fixture revoke')
            with patch.object(m._local_preview_feed, 'revoke', side_effect=primary), \
                 patch.object(m._preview_revoke_fault, 'set', side_effect=RuntimeError('fixture event')):
                with self.assertRaises(KeyboardInterrupt) as caught:
                    m._invalidate(m._sessions[sid])
                self.assertIs(caught.exception, primary)
            before = len(m.calls)
            for operation in (lambda:m.local_preview_snapshot(sid),
                              lambda:m.snapshot(sid),
                              lambda:m.call('rdc_mobile_observe', {'session_id':sid})):
                with self.assertRaises(RDCError) as caught:
                    operation()
                self.assertEqual('mobile_cleanup_required',caught.exception.code)
            self.assertEqual(before,len(m.calls))
        finally:
            m.close()
