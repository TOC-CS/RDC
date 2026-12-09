"""Actual Mobile/Adapters integration: previews cannot queue behind control."""
import tempfile
import threading
import unittest
from pathlib import Path
from unittest.mock import patch

from rdc.adapters import Adapters
from rdc.config import Settings
from rdc.engine import Engine
from rdc.errors import RDCError
from tests.test_mobile_visual_input import VisualDriver
import tests.test_mobile_integration as integration


class LocalPreviewTests(unittest.TestCase):
    def setUp(self):
        profiles={'first':{'platformName':'iOS','automationName':'XCUITest',
                  'endpoint':'http://127.0.0.1:4723',
                  'capabilities':{'appium:udid':'fixture-tablet',
                                  'appium:bundleId':'org.example.first'}}}
        self.mobile=VisualDriver(profiles)
        self.addCleanup(self.mobile.close)
        self.sid=self.mobile.call('rdc_mobile_start',{'profile':'first'})['session_id']
        self.adapters=Adapters.__new__(Adapters)
        self.adapters.mobile=self.mobile
        self.adapters._closed=False
        self.adapters._native_lock=threading.RLock()

    def capture_count(self):
        return sum(path.endswith('/screenshot') for _,path,_ in self.mobile.calls)

    def preview_in_thread(self):
        result={}
        done=threading.Event()
        def run():
            try: result['frame']=self.adapters.snapshot(self.sid)
            except RDCError as e: result['error']=e.code
            finally: done.set()
        thread=threading.Thread(target=run,daemon=True)
        thread.start()
        return thread,done,result

    def run_preview_contract(self, decide):
        # These tests verify preview isolation, not admission latency. Keep
        # real thread waits and the preview freshness clock, but isolate the
        # loop's 300 ms admission clock from host scheduling and image
        # decoding variability. Dedicated deadline tests cover that limit.
        with patch('rdc.mobile_local_loop.perf_counter_ns', return_value=1_000_000_000):
            report=self.mobile.run_local_control(self.sid,decide,max_edge=400)
        self.assertEqual('completed',report['status'],report)
        return report

    def test_active_loop_preview_reuses_verified_frame_without_waiting(self):
        outcomes=[]
        def decide(frame):
            thread,done,result=self.preview_in_thread()
            outcomes.append((thread,done.wait(.25),result,frame.jpeg_base64))
            return None
        self.run_preview_contract(decide)
        self.assertEqual(1,len(outcomes))
        thread,returned,result,expected=outcomes[0]
        thread.join(2)
        self.assertTrue(returned,'preview waited for the control execution lock')
        self.assertEqual(self.capture_count(),1,'extra native screenshot was requested')
        view=result['frame']
        self.assertEqual(expected,view['data'])
        self.assertTrue(view['preview_only'])
        self.assertFalse(view['visual_gesture_available'])
        self.assertIsNone(view['observation_id'])
        self.assertNotIn('controls',view)

    def test_busy_native_command_does_not_queue_preview(self):
        with self.mobile._lock:
            thread,done,result=self.preview_in_thread()
            returned=done.wait(.25)
        thread.join(2)
        self.assertTrue(returned,'preview waited for native work')
        self.assertEqual('mobile_preview_busy',result.get('error'))
        self.assertEqual(0,self.capture_count())

    def test_revoked_local_frame_is_not_served(self):
        outcomes=[]
        def decide(frame):
            self.mobile._invalidate(self.mobile._sessions[self.sid])
            thread,done,result=self.preview_in_thread()
            outcomes.append((thread,done.wait(.25),result))
            return None
        self.run_preview_contract(decide)
        thread,returned,result=outcomes[0]
        thread.join(2)
        self.assertTrue(returned)
        self.assertEqual('mobile_preview_busy',result.get('error'))
        self.assertEqual(1,self.capture_count())

    def test_idle_preview_retains_normal_guarded_capture(self):
        self.run_preview_contract(lambda frame:None)
        view=self.adapters.snapshot(self.sid)
        self.assertEqual(2,self.capture_count())
        self.assertEqual(self.sid,view['session_id'])
        self.assertNotIn('preview_only',view)


class PreviewSlotTests(unittest.TestCase):
    def setUp(self):
        from rdc.mobile_preview_feed import LocalPreviewFeed
        self.feed=LocalPreviewFeed()
        self.token=self.feed.begin('mobile-fixture')
        self.frame={'session_id':'mobile-fixture','observation_source':'verified_frame',
                    'privacy_sensitive':False,'visual_gesture_available':True,
                    'mime_type':'image/jpeg','data':'/9j/2Q==',
                    'source_width':400,'source_height':640,'input_width':400,
                    'input_height':640,'captured_at_ms':1234567,
                    'capture_time_source':'host_receive'}

    def test_expired_frame_is_discarded_not_replayed(self):
        with patch('rdc.mobile_preview_feed.monotonic',return_value=10.0):
            self.assertTrue(self.feed.publish(self.token,self.frame,10.0))
            self.assertEqual(1,self.feed.read('mobile-fixture')['preview_sequence'])
        with patch('rdc.mobile_preview_feed.monotonic',return_value=10.301):
            with self.assertRaises(RDCError) as e:self.feed.read('mobile-fixture')
            self.assertEqual('mobile_preview_busy',e.exception.code)
        with patch('rdc.mobile_preview_feed.monotonic',return_value=10.01):
            with self.assertRaises(RDCError):self.feed.read('mobile-fixture')

    def test_latest_only_exact_session_and_owner_token(self):
        with patch('rdc.mobile_preview_feed.monotonic',return_value=10.0):
            self.assertTrue(self.feed.publish(self.token,self.frame,10.0))
            self.assertIsNone(self.feed.read('mobile-other'))
            self.assertFalse(self.feed.publish(object(),self.frame,10.0))
            changed=self.frame | {'data':'/9j/AA=='}
            self.assertTrue(self.feed.publish(self.token,changed,10.0))
            r=self.feed.read('mobile-fixture')
            self.assertEqual(2,r['preview_sequence'])
            self.assertEqual('/9j/AA==',r['data'])
            self.feed.end(object())
            self.assertEqual(2,self.feed.read('mobile-fixture')['preview_sequence'])
            self.feed.end(self.token)
            self.assertIsNone(self.feed.read('mobile-fixture'))
            self.assertFalse(self.feed.publish(self.token,self.frame,10.0))

    def test_protected_or_malformed_replacement_revokes_prior_image(self):
        with patch('rdc.mobile_preview_feed.monotonic',return_value=10.0):
            for changes in ({'privacy_sensitive':True},{'visual_gesture_available':False},
                            {'session_id':'mobile-other'},{'capture_time_source':'unknown'}):
                self.assertTrue(self.feed.publish(self.token,self.frame,10.0))
                self.assertFalse(self.feed.publish(self.token,self.frame | changes,10.0))
                with self.assertRaises(RDCError):self.feed.read('mobile-fixture')


class PreviewProtocolTests(unittest.TestCase):
    def test_busy_result_is_explicit_and_not_a_failed_or_live_image(self):
        class Busy(integration.CombinedAdapters):
            def snapshot(self,session_id=None):
                raise RDCError('mobile_preview_busy','Waiting for verified feedback.')
        with tempfile.TemporaryDirectory() as temp:
            base=Path(temp)
            with patch('rdc.adapters.Adapters',Busy):
                engine=Engine(Settings(state_dir=base/'state',roots=[base]))
            try:
                result=engine.call('rdc_preview_frame',{'session_id':integration.MOBILE})
                self.assertTrue(result['ok'],result)
                self.assertTrue(result['preview_waiting'])
                self.assertEqual('mobile_control_busy',result['preview_status'])
                self.assertEqual(integration.MOBILE,result['session_id'])
                self.assertNotIn('data',result)
                self.assertNotIn('captured_at',result)
            finally:
                engine.close()

    def test_reused_preview_preserves_original_capture_timestamp(self):
        class Reused(integration.CombinedAdapters):
            def snapshot(self,session_id=None):
                return super().snapshot(session_id) | {
                    'preview_only':True,'preview_frame_source':'local_control_verified',
                    'captured_at_ms':1234567890123,'capture_time_source':'host_receive'}
        with tempfile.TemporaryDirectory() as temp:
            base=Path(temp)
            with patch('rdc.adapters.Adapters',Reused):
                engine=Engine(Settings(state_dir=base/'state',roots=[base]))
            try:
                result=engine.call('rdc_preview_frame',{'session_id':integration.MOBILE})
                self.assertTrue(result['ok'],result)
                self.assertEqual(1234567890.123,result['captured_at'])
            finally:
                engine.close()


if __name__=='__main__':
    unittest.main()
