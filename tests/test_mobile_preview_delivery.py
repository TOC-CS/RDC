"""Synthetic, deterministic preview delivery boundaries; no device or network."""
import unittest
from unittest.mock import patch
from rdc.mobile import Mobile
from rdc.adapters import Adapters
from rdc.errors import RDCError
from tests.test_mobile_local_preview_feed import LocalPreviewTests

class DeliveryTests(unittest.TestCase):
    def setUp(self):
        self.fixture=LocalPreviewTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.m=self.fixture.mobile
        self.a=self.fixture.adapters
        self.sid=self.fixture.sid
        self.feed=self.m._local_preview_feed
        self.token=self.feed.begin(self.sid)
        self.frame=dict(session_id=self.sid, observation_source='verified_frame',
                        privacy_sensitive=False,visual_gesture_available=True,
                        mime_type='image/jpeg',data='/9j/2Q==',source_width=400,
                        source_height=640,input_width=400,input_height=640,
                        captured_at_ms=1234567,capture_time_source='host_receive')
        self.now=10.0
        clock=patch('rdc.mobile_preview_feed.monotonic',side_effect=lambda:self.now)
        clock.start()
        self.addCleanup(clock.stop)
        self.assertTrue(self.feed.publish(self.token,self.frame,self.now))

    def change(self,mode):
        if mode=='revoke': self.feed.revoke(self.sid)
        elif mode=='replace': self.feed.publish(self.token,self.frame | {'data':'/9j/AA=='},self.now)
        elif mode=='invalid': self.feed.publish(self.token,self.frame | {'privacy_sensitive':True},self.now)
        elif mode=='foreign':
            self.feed.end(self.token)
            self.feed.begin('mobile-other')
        elif mode=='same_session':
            self.feed.end(self.token)
            token=self.feed.begin(self.sid)
            self.feed.publish(token,self.frame,self.now)
        elif mode=='expire': self.now+=.301
        elif mode=='quarantine': self.feed.quarantine(self.token)
        elif mode=='mobile_close': self.m._closed=True
        elif mode=='adapter_close': self.a._closed=True

    def after_read(self,mode,boundary):
        obj,method=(self.feed,'read') if boundary=='mobile' else (self.m,'local_preview_snapshot')
        original=getattr(obj,method)
        def delayed(sid):
            result=original(sid)
            self.change(mode)
            return result
        try:
            with patch.object(obj,method,side_effect=delayed):
                return self.m.local_preview_snapshot(self.sid) if boundary=='mobile' else self.a.snapshot(self.sid)
        finally:
            self.m._closed=False
            self.a._closed=False

    def assert_refusal(self,mode,boundary):
        with self.assertRaises(RDCError) as err:
            self.after_read(mode,boundary)
        self.assertIn(err.exception.code,('mobile_preview_busy','closed'))
        self.assertEqual(self.fixture.capture_count(),0)

    def test_mobile_revoke(self): self.assert_refusal('revoke','mobile')
    def test_mobile_replace(self): self.assert_refusal('replace','mobile')
    def test_mobile_invalid(self): self.assert_refusal('invalid','mobile')
    def test_mobile_foreign(self): self.assert_refusal('foreign','mobile')
    def test_mobile_same_session(self): self.assert_refusal('same_session','mobile')
    def test_mobile_expiry(self): self.assert_refusal('expire','mobile')
    def test_mobile_quarantine(self): self.assert_refusal('quarantine','mobile')
    def test_mobile_close(self): self.assert_refusal('mobile_close','mobile')
    def test_adapter_revoke(self): self.assert_refusal('revoke','adapter')
    def test_adapter_replace(self): self.assert_refusal('replace','adapter')
    def test_adapter_expiry(self): self.assert_refusal('expire','adapter')
    def test_adapter_close(self): self.assert_refusal('adapter_close','adapter')
    def test_foreign_revoke_refuses_copy_but_retains_owned_frame(self):
        generation = self.feed.generation()
        self.feed.revoke('mobile-other')
        with self.assertRaises(RDCError):
            self.feed.validate_delivery(self.sid,generation,True)
        self.assertEqual(self.frame['data'],self.a.snapshot(self.sid)['data'])
        self.assertEqual(0,self.fixture.capture_count())

    def test_unchanged(self):
        r=self.a.snapshot(self.sid)
        self.assertEqual(r['preview_sequence'],1)
        self.assertNotIn('generation',r)
        self.assertNotIn('token',r)
        self.assertEqual(self.fixture.capture_count(),0)

class IdleDeliveryTests(unittest.TestCase):
    def setUp(self):
        self.fixture=LocalPreviewTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.m=self.fixture.mobile
        self.a=self.fixture.adapters
        self.sid=self.fixture.sid

    def after_capture(self, boundary, mutation):
        obj, name = (self.m, 'snapshot') if boundary=='mobile' else (self.m, 'preview_snapshot')
        original=getattr(obj,name)
        def delayed(*args, **kwargs):
            result=original(*args, **kwargs)
            mutation()
            return result
        with patch.object(obj,name,side_effect=delayed):
            return self.m.preview_snapshot(self.sid) if boundary=='mobile' else self.a.snapshot(self.sid)

    def test_mobile_close_after_capture(self):
        with self.assertRaises(RDCError):
            self.after_capture('mobile',self.m.close)
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_mobile_close_after_capture(self):
        with self.assertRaises(RDCError):
            self.after_capture('adapter',self.m.close)
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_ownership_transition(self):
        def change():
            token=self.m._local_preview_feed.begin(self.sid)
            self.m._local_preview_feed.end(token)
        with self.assertRaises(RDCError):
            self.after_capture('adapter',change)
        self.assertEqual(1,self.fixture.capture_count())

    def test_mobile_ownership_transition(self):
        def change():
            token=self.m._local_preview_feed.begin(self.sid)
            self.m._local_preview_feed.end(token)
        with self.assertRaises(RDCError):
            self.after_capture('mobile',change)
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_containment(self):
        with self.assertRaises(RDCError):
            self.after_capture('adapter',self.m._preview_revoke_fault.set)
        self.assertEqual(1,self.fixture.capture_count())

    def test_mobile_containment(self):
        with self.assertRaises(RDCError):
            self.after_capture('mobile',self.m._local_authority_fault.set)
        self.assertEqual(1,self.fixture.capture_count())

    def test_mobile_session_close_after_capture(self):
        with self.assertRaises(RDCError):
            self.after_capture('mobile', lambda: self.m.call(
                'rdc_mobile_close', {'session_id':self.sid}))
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_session_close_after_capture(self):
        with self.assertRaises(RDCError):
            self.after_capture('adapter', lambda: self.m.call(
                'rdc_mobile_close', {'session_id':self.sid}))
        self.assertEqual(1,self.fixture.capture_count())

    def test_mobile_session_invalidate_after_capture(self):
        with self.assertRaises(RDCError):
            self.after_capture('mobile', lambda: self.m._invalidate(
                self.m._sessions[self.sid]))
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_session_invalidate_after_capture(self):
        with self.assertRaises(RDCError):
            self.after_capture('adapter', lambda: self.m._invalidate(
                self.m._sessions[self.sid]))
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_concurrent_session_close(self):
        import threading
        copied, closed = threading.Event(), threading.Event()
        outcomes = []
        original = self.m.preview_snapshot
        def delayed(*args, **kwargs):
            frame = original(*args, **kwargs)
            copied.set()
            if not closed.wait(3):
                raise RuntimeError('fixture synchronization timeout')
            return frame
        def reader():
            try:
                self.a.snapshot(self.sid)
                outcomes.append('frame')
            except RDCError as exc:
                outcomes.append(exc.code)
        with patch.object(self.m,'preview_snapshot',side_effect=delayed):
            thread = threading.Thread(target=reader, daemon=True)
            thread.start()
            try:
                self.assertTrue(copied.wait(3))
                self.assertTrue(self.m.call('rdc_mobile_close',
                    {'session_id':self.sid})['closed'])
            finally:
                closed.set()
                thread.join(3)
        self.assertFalse(thread.is_alive())
        self.assertEqual(['mobile_preview_busy'],outcomes)
        self.assertEqual(1,self.fixture.capture_count())

    def changed_observation(self, mode):
        from tests.test_mobile_visual_input import TREE, WINDOW
        session=self.m._sessions[self.sid]
        self.m.call('rdc_mobile_observe',{'session_id':self.sid})
        self.assertTrue(session['observation_id'])
        if mode=='hierarchy':
            self.m.xml=TREE.format(WINDOW+'<XCUIElementTypeButton type="XCUIElementTypeButton" name="Changed" enabled="true" visible="true" x="20" y="20" width="40" height="40" />')
        else:
            original=self.m._http
            def http(profile,method,path,body=None,timeout=35):
                if path.endswith('/window/rect'):
                    return {'x':0,'y':0,'width':402,'height':804}
                return original(profile,method,path,body,timeout)
            self.m._http=http
            self.m.xml=TREE.format(WINDOW.replace('width="400"','width="402"').replace('height="800"','height="804"'))
        return session

    def changed_delivery(self,boundary,mode,external=None):
        session=self.changed_observation(mode)
        if external=='before':
            original=self.m._source
            calls=[]
            def source(*args,**kwargs):
                result=original(*args,**kwargs)
                calls.append(1)
                if len(calls)==2:
                    self.m._local_preview_feed.revoke('mobile-foreign')
                return result
            with patch.object(self.m,'_source',side_effect=source):
                return self.m.preview_snapshot(self.sid) if boundary=='mobile' else self.a.snapshot(self.sid)
        if external=='after':
            return self.after_capture(boundary,lambda:self.m._invalidate(session))
        result=self.m.preview_snapshot(self.sid) if boundary=='mobile' else self.a.snapshot(self.sid)
        self.assertIsNone(session['observation_id'])
        self.assertFalse(session['handles'])
        self.assertNotIn('generation',result)
        self.assertNotIn('_delivery',result)
        return result

    def test_mobile_hierarchy_change_delivers(self):
        self.assertTrue(self.changed_delivery('mobile','hierarchy')['data'])
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_hierarchy_change_delivers(self):
        self.assertTrue(self.changed_delivery('adapter','hierarchy')['data'])
        self.assertEqual(1,self.fixture.capture_count())

    def test_mobile_geometry_change_delivers(self):
        self.assertTrue(self.changed_delivery('mobile','geometry')['data'])
        self.assertEqual(1,self.fixture.capture_count())

    def test_adapter_geometry_change_delivers(self):
        self.assertTrue(self.changed_delivery('adapter','geometry')['data'])
        self.assertEqual(1,self.fixture.capture_count())

    def test_self_invalidation_does_not_absorb_earlier_foreign_revoke(self):
        with self.assertRaises(RDCError):
            self.changed_delivery('adapter','hierarchy','before')
        self.assertEqual(1,self.fixture.capture_count())

    def test_self_invalidation_does_not_absorb_later_revoke(self):
        with self.assertRaises(RDCError):
            self.changed_delivery('adapter','hierarchy','after')
        self.assertEqual(1,self.fixture.capture_count())

    def test_idle_positive(self):
        self.assertIn('data',self.a.snapshot(self.sid))
        self.assertEqual(1,self.fixture.capture_count())


class IdleReceiptTests(unittest.TestCase):
    def test_claim_is_feed_session_generation_and_single_capture_bound(self):
        from rdc.mobile_preview_feed import LocalPreviewFeed
        feed,other=LocalPreviewFeed(),LocalPreviewFeed()
        receipt=feed.idle_delivery('mobile-a')
        for target,sid in ((other,'mobile-a'),(feed,'mobile-b')):
            with self.assertRaises(RDCError):
                target.claim_idle_delivery(sid,receipt)
        feed.claim_idle_delivery('mobile-a',receipt)
        with self.assertRaises(RDCError):
            feed.claim_idle_delivery('mobile-a',receipt)
        feed.revoke('mobile-a',delivery=receipt)
        feed.validate_delivery('mobile-a',receipt,False)
        feed.revoke('mobile-a',delivery=receipt)
        with self.assertRaises(RDCError):
            feed.validate_delivery('mobile-a',receipt,False)

    def test_stale_receipt_cannot_start_capture(self):
        from rdc.mobile_preview_feed import LocalPreviewFeed
        feed=LocalPreviewFeed()
        receipt=feed.idle_delivery('mobile-a')
        feed.revoke('mobile-b')
        with self.assertRaises(RDCError):
            feed.claim_idle_delivery('mobile-a',receipt)

    def test_active_owner_cannot_be_claimed_as_idle(self):
        from rdc.mobile_preview_feed import LocalPreviewFeed
        feed=LocalPreviewFeed()
        token=feed.begin('mobile-b')
        receipt=feed.idle_delivery('mobile-a')
        with self.assertRaises(RDCError):
            feed.claim_idle_delivery('mobile-a',receipt)
        feed.end(token)
        with self.assertRaises(RDCError):
            feed.claim_idle_delivery('mobile-a',receipt)


class ClockFailureDeliveryTests(unittest.TestCase):
    setUp = DeliveryTests.setUp
    # The two clock failures must irrevocably discard the copied frame.
    def check_failure(self, validate):
        epoch=self.feed.generation()
        with patch('rdc.mobile_preview_feed.monotonic',side_effect=RuntimeError('clock fault')):
            with self.assertRaisesRegex(RuntimeError,'clock fault'):
                if validate:
                    self.feed.validate_delivery(self.sid,epoch,True)
                else:
                    self.feed.read(self.sid)
        with self.assertRaises(RDCError):
            self.feed.read(self.sid)
        self.assertGreater(self.feed.generation(),epoch)
        self.assertTrue(self.feed.publish(self.token,self.frame,self.now))
        self.assertIn('data',self.feed.read(self.sid))

    def test_read_clock_failure(self): self.check_failure(False)
    def test_validation_clock_failure(self): self.check_failure(True)
