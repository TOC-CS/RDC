"""Host-only snapshot status publication fault regressions."""
import unittest
from unittest.mock import patch
from rdc.errors import RDCError
from tests.test_mobile_visual_input import VisualDriver, TREE, WINDOW, SECURE

class SnapshotOutcomeTests(unittest.TestCase):
    def setUp(self):
        self.mobile = VisualDriver({'first': {'platformName':'iOS','automationName':'XCUITest',
            'endpoint':'http://127.0.0.1:4723','capabilities':
            {'appium:udid':'fixture-device','appium:bundleId':'org.example.first'}}})
        self.sid = self.mobile.call('rdc_mobile_start',{'profile':'first'})['session_id']
        self.original = self.mobile._publish_status

    def tearDown(self):
        self.mobile.close()

    def publish(self,busy=False):
        if busy:
            return self.original(busy=True)
        raise RuntimeError('synthetic final status publication failure')

    def captures(self):
        return sum(p.endswith('/screenshot') for _,p,_ in self.mobile.calls)

    def test_direct_primary_error_preserved(self):
        error=RDCError('screenshot_failed','fixture')
        with patch.object(self.mobile,'_snapshot',side_effect=error) as capture, \
             patch.object(self.mobile,'_publish_status',side_effect=self.publish):
            with self.assertRaises(RDCError) as caught:
                self.mobile.snapshot(self.sid)
            self.assertIs(caught.exception,error)
            capture.assert_called_once()
        self.assertTrue(self.mobile.status()['status_stale'])

    def test_public_fresh_verified_frame_survives_status_fault(self):
        before=self.captures()
        with patch.object(self.mobile,'_publish_status',side_effect=self.publish):
            result=self.mobile.call('rdc_mobile_screenshot',{'session_id':self.sid,'include_observation':True})
        self.assertEqual('unavailable',result['status_publication'])
        self.assertTrue(result['data'])
        self.assertTrue(result['visual_gesture_available'])
        self.assertEqual(result['observation_id'],self.mobile._sessions[self.sid]['observation_id'])
        self.assertEqual(before+1,self.captures())
        self.assertTrue(self.mobile.status()['status_stale'])

    def test_public_secure_capture_never_returns_pixels(self):
        self.mobile.xml=TREE.format(WINDOW+SECURE)
        before=self.captures()
        with patch.object(self.mobile,'_publish_status',side_effect=self.publish):
            with self.assertRaises(RDCError) as caught:
                self.mobile.call('rdc_mobile_screenshot',{'session_id':self.sid,'include_observation':True})
        self.assertEqual('screenshot_redaction_required',caught.exception.code)
        self.assertEqual(before,self.captures())
        self.assertIsNone(self.mobile._sessions[self.sid]['observation_id'])

    def test_idle_preview_retains_guarded_frame_and_releases_lock(self):
        with patch.object(self.mobile,'_publish_status',side_effect=self.publish):
            result=self.mobile.preview_snapshot(self.sid)
        self.assertEqual('unavailable',result['status_publication'])
        self.assertTrue(result['data'])
        self.assertTrue(self.mobile.status()['status_stale'])
        self.assertTrue(self.mobile.snapshot(self.sid)['data'])

    def test_initial_busy_failure_never_calls_capture(self):
        with patch.object(self.mobile,'_publish_status',side_effect=RuntimeError('busy failed')), \
             patch.object(self.mobile,'_snapshot') as capture:
            with self.assertRaises(RuntimeError):
                self.mobile.snapshot(self.sid)
            capture.assert_not_called()

    def test_local_initial_frame_can_reach_decision_after_status_fault(self):
        failed=[]
        def once(busy=False):
            if not busy and not failed:
                failed.append(True)
                raise RuntimeError('synthetic final status failure')
            return self.original(busy=busy)
        observed=[]
        with patch.object(self.mobile,'_publish_status',side_effect=once):
            result=self.mobile.run_local_control(self.sid,lambda frame: observed.append(frame.observation_id),max_actions=1)
        self.assertEqual('completed',result['status'])
        self.assertEqual(1,len(observed))
        self.assertEqual(0,result['acknowledged_actions'])
        self.assertIsNone(self.mobile._sessions[self.sid]['observation_id'])
