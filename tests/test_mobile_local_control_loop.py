"""Local feedback loop contracts, without a phone, game, or hosted model."""
import copy
import threading
from time import monotonic
import unittest
from unittest.mock import patch

from rdc.errors import RDCError
from rdc.mobile_local_loop import Contact, Gesture, run_local_control
from tests.test_mobile_visual_input import VisualDriver

SID = 'fixture-session'
IDENTITY = ('org.example.fixture', 17)


class Clock:
    def __init__(self):
        self.now_ns = 1_000_000_000
    def __call__(self):
        return self.now_ns / 1_000_000_000
    def ns(self):
        return self.now_ns
    def advance(self, ms):
        self.now_ns += round(ms * 1_000_000)


class Fixture:
    def __init__(self, clock):
        self._lock = threading.RLock()
        self._local_authority_fault = threading.Event()
        from rdc.mobile_preview_feed import LocalPreviewFeed
        self._local_preview_feed = LocalPreviewFeed()
        self.clock = clock
        self.calls = []
        self.sequence = 0
        self.capture_ms = 20
        self.action_ms = 30
        self.failure = None
        self.invalid_frame = None
        self.identity = IDENTITY
        self._closed = False
        self._sessions = {SID: {'session_id': SID, 'platform': 'iOS',
                                'profile': 'fixture', 'sensitive': False,
                                'setup_status': None, 'observation_id': None,
                                'handles': {}}}
    def _publish_status(self):
        pass
    def _invalidate(self, s):
        s['observation_id'] = None
        s.pop('visual_frame', None)
    def _frame(self):
        self.sequence += 1
        oid = 'frame-' + str(self.sequence)
        s = self._sessions[SID]
        s['observation_id'] = oid
        s['visual_frame'] = {'observation_id': oid, 'identity': self.identity,
                             'deadline': self.clock() + 30, 'captured_monotonic': monotonic()}
        frame = {'session_id': SID, 'observation_id': oid,
                 'observation_source': 'verified_frame', 'privacy_sensitive': False,
                 'visual_gesture_available': True, 'mime_type': 'image/jpeg',
                 'capture_time_source': 'host_receive', 'captured_at_ms': 1,
                 'data': '/9j/2Q==', 'source_width': 400, 'source_height': 640,
                 'input_width': 400, 'input_height': 640}
        if self.invalid_frame:
            self.invalid_frame(frame)
        return frame
    def call(self, name, args):
        self.calls.append((name, copy.deepcopy(args)))
        if name == 'rdc_mobile_screenshot':
            self.clock.advance(self.capture_ms)
            return self._frame()
        if name == 'rdc_mobile_visual_gesture':
            s = self._sessions[SID]
            assert args['observation_id'] == s['observation_id']
            self._invalidate(s)
            self.clock.advance(self.action_ms)
            if self.failure == 'uncertain':
                raise RDCError('mobile_unavailable', 'unknown')
            if self.failure == 'feedback':
                return {'session_id': SID, 'performed': 'visual_gesture',
                        'frame_status': 'unavailable'}
            if self.failure == 'identity':
                self.identity = ('org.example.fixture', 18)
            return self._frame() | {'performed': 'visual_gesture', 'frame_status': 'captured',
                                   'timings_ms': {'input_acknowledgement': 15,
                                                  'action_to_frame': self.action_ms}}
        raise AssertionError(name)


def gesture():
    return Gesture((Contact(20, 30, 40, 50),), move_ms=50, hold_ms=0)


class LocalLoopTests(unittest.TestCase):
    def setUp(self):
        self.clock = Clock()
        self.mobile = Fixture(self.clock)
    def run_loop(self, decide, **kwargs):
        with patch('rdc.mobile_local_loop.perf_counter_ns', self.clock.ns):
            return run_local_control(self.mobile, SID, decide, **kwargs)
    def actions(self):
        return [a for n, a in self.mobile.calls if n == 'rdc_mobile_visual_gesture']
    def test_two_local_actions_use_next_verified_frame_without_extra_capture(self):
        ids = []
        def decide(frame):
            self.clock.advance(10)
            ids.append(frame.observation_id)
            return gesture() if len(ids) <= 2 else None
        r = self.run_loop(decide, max_actions=3)
        self.assertEqual('completed', r['status'])
        self.assertEqual(['frame-1', 'frame-2', 'frame-3'], ids)
        self.assertEqual([a['observation_id'] for a in self.actions()], ids[:2])
        self.assertEqual(1, sum(n == 'rdc_mobile_screenshot' for n, _ in self.mobile.calls))
        self.assertEqual(2, r['acknowledged_actions'])
        self.assertAlmostEqual(r['samples'][0]['closed_loop_ms'], 60.)
        self.assertAlmostEqual(r['samples'][1]['closed_loop_ms'], 40.)
        self.assertNotIn('data', str(r))
        self.assertFalse(r['physical_qualification'])
    def test_slow_initial_capture_never_dispatches_or_decides(self):
        self.mobile.capture_ms = 301
        r = self.run_loop(lambda frame: self.fail('decision on late frame'))
        self.assertEqual('initial_frame_deadline', r['status'])
        self.assertEqual([], self.actions())
    def test_slow_decision_stops_before_mutation(self):
        def decide(frame):
            self.clock.advance(290)
            return gesture()
        r = self.run_loop(decide)
        self.assertEqual('decision_deadline', r['status'])
        self.assertEqual([], self.actions())
    def test_entire_first_cycle_is_measured_and_fails_not_only_dispatch(self):
        self.mobile.capture_ms = 180
        self.mobile.action_ms = 130
        r = self.run_loop(lambda frame: gesture(), max_actions=3)
        self.assertEqual('closed_loop_deadline', r['status'])
        self.assertEqual(1, len(self.actions()))
        self.assertAlmostEqual(310, r['samples'][0]['closed_loop_ms'])
        self.assertEqual(1, r['acknowledged_actions'])
    def test_uncertain_input_not_replayed(self):
        self.mobile.failure = 'uncertain'
        r = self.run_loop(lambda frame: gesture(), max_actions=3)
        self.assertEqual('input_outcome_unknown', r['status'])
        self.assertEqual(1, len(self.actions()))
        self.assertEqual(0, r['acknowledged_actions'])
        self.assertIsNone(self.mobile._sessions[SID]['observation_id'])
    def test_acknowledged_action_with_no_feedback_stops(self):
        self.mobile.failure = 'feedback'
        r = self.run_loop(lambda frame: gesture(), max_actions=3)
        self.assertEqual('feedback_unavailable', r['status'])
        self.assertEqual(1, r['acknowledged_actions'])
        self.assertEqual(1, len(self.actions()))
    def test_foreground_change_refuses_further_input(self):
        self.mobile.failure = 'identity'
        r = self.run_loop(lambda frame: gesture(), max_actions=3)
        self.assertEqual('feedback_unavailable', r['status'])
        self.assertEqual(1, len(self.actions()))
    def test_protected_or_unverified_frames_never_reach_controller(self):
        for change in (lambda f:f.update(privacy_sensitive=True),
                       lambda f:f.update(visual_gesture_available=False),
                       lambda f:f.update(observation_source='plain'),
                       lambda f:f.update(session_id='other')):
            with self.subTest(change=change):
                self.mobile.invalid_frame = change
                r = self.run_loop(lambda frame: self.fail('unverified controller frame'))
                self.assertEqual('initial_frame_unavailable', r['status'])
        self.assertEqual([], self.actions())
    def test_rejects_unbounded_or_invalid_local_controller_outputs(self):
        for value in ({'action':'arbitrary'}, Gesture((Contact(-1,0,1,1),)),
                      Gesture((Contact(1,1,1,1),),move_ms=200,hold_ms=100),
                      Gesture((Contact(1,1,1,1),Contact(1,1,2,2)))):
            with self.subTest(value=value):
                r = self.run_loop(lambda frame: value)
                self.assertEqual('invalid_decision', r['status'])
        self.assertEqual([], self.actions())
    def test_exact_budget_boundary_and_max_actions(self):
        self.mobile.capture_ms = 50
        self.mobile.action_ms = 250
        r = self.run_loop(lambda frame: gesture(), max_actions=1)
        self.assertEqual('action_limit', r['status'])
        self.assertEqual(1, r['acknowledged_actions'])
        self.assertEqual(1, len(self.actions()))
    def test_controller_exception_never_dispatches(self):
        def decide(frame):
            raise RuntimeError('untrusted error text')
        r = self.run_loop(decide)
        self.assertEqual('decision_failed', r['status'])
        self.assertNotIn('untrusted error text', str(r))
        self.assertEqual([], self.actions())
    def test_cleanup_failure_releases_lock_and_preserves_first_error(self):
        # Fake adapter only. Probe from a different thread because RLock
        # re-entry on the owner thread would conceal a leaked acquisition.
        for mask in range(8):
            with self.subTest(mask=mask):
                self.mobile=Fixture(self.clock)
                def fail(name):
                    def call(*args):
                        raise RuntimeError(name)
                    return call
                from contextlib import ExitStack
                with ExitStack() as stack:
                    for bit, obj, attr in [
                        (1,self.mobile,'_invalidate'),
                        (2,self.mobile,'_publish_status'),
                        (4,self.mobile._local_preview_feed,'end')]:
                        if mask & bit:
                            stack.enter_context(patch.object(obj,attr,side_effect=fail(attr)))
                    if mask:
                        first=next(name for bit,name in [
                            (1,'_invalidate'),(2,'_publish_status'),(4,'end')] if mask & bit)
                        with self.assertRaisesRegex(RuntimeError,'^'+first+'$'):
                            self.run_loop(lambda frame:None)
                    else:
                        self.assertEqual('completed',self.run_loop(lambda frame:None)['status'])
                available=[]
                def probe():
                    acquired=self.mobile._lock.acquire(blocking=False)
                    available.append(acquired)
                    if acquired:
                        self.mobile._lock.release()
                t=threading.Thread(target=probe)
                t.start();t.join(timeout=2)
                self.assertFalse(t.is_alive())
                self.assertEqual([True],available)
                self.assertEqual([],self.actions())

    def test_cleanup_preserves_body_failure_and_revokes_preview(self):
        feed=self.mobile._local_preview_feed
        with patch.object(feed,'publish',side_effect=RuntimeError('body')), \
             patch.object(feed,'end',side_effect=RuntimeError('end')), \
             patch.object(feed,'revoke',wraps=feed.revoke) as revoke:
            with self.assertRaisesRegex(RuntimeError,'^body$') as caught:
                self.run_loop(lambda frame:None)
            revoke.assert_called_once_with(SID)
            self.assertIn('Local control cleanup failed: preview end',caught.exception.__notes__)
        available=[]
        def probe():
            acquired=self.mobile._lock.acquire(blocking=False)
            available.append(acquired)
            if acquired:self.mobile._lock.release()
        t=threading.Thread(target=probe)
        t.start();t.join(timeout=2)
        self.assertEqual([True],available)
        self.assertEqual([],self.actions())

    def test_cleanup_failure_does_not_attach_to_ambient_exception(self):
        feed=self.mobile._local_preview_feed
        try:
            raise ValueError('caller')
        except ValueError as ambient:
            with patch.object(feed,'end',side_effect=RuntimeError('end')):
                with self.assertRaisesRegex(RuntimeError,'^end$'):
                    self.run_loop(lambda frame:None)
            self.assertFalse(getattr(ambient,'__notes__',[]))
        self.assertEqual([],self.actions())

    def test_double_preview_cleanup_failure_quarantines_owned_slot(self):
        feed=self.mobile._local_preview_feed
        def publish(token,result,captured):
            from time import monotonic
            return original(token,result | {'capture_time_source':'host_receive',
                                             'captured_at_ms':1},monotonic())
        original=feed.publish
        with patch.object(feed,'publish',side_effect=publish), \
             patch.object(feed,'revoke',side_effect=RuntimeError('revoke')), \
             patch.object(feed,'end',side_effect=RuntimeError('end')):
            with self.assertRaisesRegex(RuntimeError,'^revoke$'):
                self.run_loop(lambda frame:None)
        with self.assertRaises(RDCError):
            feed.read(SID)
        self.assertIsNone(feed._frame)
        from time import monotonic
        candidate=self.mobile._frame() | {'capture_time_source':'host_receive',
                                         'captured_at_ms':1}
        self.assertFalse(original(feed._token,candidate,monotonic()))
        with self.assertRaises(RuntimeError):
            feed.begin(SID)
        self.assertEqual([],self.actions())

    def test_protocol_ack_survives_result_assembly_fault(self):
        profiles={'first':{'platformName':'iOS','automationName':'XCUITest',
                  'endpoint':'http://127.0.0.1:4723',
                  'capabilities':{'appium:udid':'owner-tablet',
                                  'appium:bundleId':'org.example.first'}}}
        m=VisualDriver(profiles)
        self.addCleanup(m.close)
        sid=m.call('rdc_mobile_start',{'profile':'first'})['session_id']
        original=m._info
        injected=[]
        def info(session):
            if not injected and any(method=='POST' and path.endswith('/actions')
                                    for method,path,body in m.calls):
                injected.append(True)
                raise RuntimeError('synthetic result assembly failure')
            return original(session)
        with patch.object(m,'_info',side_effect=info):
            r=m.run_local_control(sid,lambda frame:gesture(),max_actions=3,max_edge=400)
        self.assertEqual(1,sum(method=='POST' and path.endswith('/actions')
                               for method,path,body in m.calls))
        self.assertEqual('protocol_ack',r['samples'][0]['native_action_state'])
        self.assertFalse(r['samples'][0]['feedback_verified'])
        self.assertNotIn('_local_dispatch_admission',m._sessions[sid])
        self.assertFalse(r['physical_qualification'])

    def test_protocol_failure_remains_unknown_without_replay(self):
        profiles={'first':{'platformName':'iOS','automationName':'XCUITest',
                  'endpoint':'http://127.0.0.1:4723',
                  'capabilities':{'appium:udid':'owner-tablet',
                                  'appium:bundleId':'org.example.first'}}}
        m=VisualDriver(profiles)
        self.addCleanup(m.close)
        sid=m.call('rdc_mobile_start',{'profile':'first'})['session_id']
        m.failed=True
        r=m.run_local_control(sid,lambda frame:gesture(),max_actions=3,max_edge=400)
        self.assertEqual('unknown',r['samples'][0]['native_action_state'])
        self.assertFalse(r['samples'][0]['feedback_verified'])
        self.assertEqual(1,sum(method=='POST' and path.endswith('/actions')
                               for method,path,body in m.calls))
        self.assertEqual(1,sum(method=='DELETE' and path.endswith('/actions')
                               for method,path,body in m.calls))

    def test_existing_core_route_integration(self):
        # Existing controlled HTTP fixture, not a physical driver.
        profiles={'first':{'platformName':'iOS','automationName':'XCUITest',
                  'endpoint':'http://127.0.0.1:4723',
                  'capabilities':{'appium:udid':'owner-tablet',
                                  'appium:bundleId':'org.example.first'}}}
        m=VisualDriver(profiles)
        self.addCleanup(m.close)
        sid=m.call('rdc_mobile_start',{'profile':'first'})['session_id']
        r=m.run_local_control(sid,lambda frame:gesture(),max_actions=1,max_edge=400)
        self.assertEqual('action_limit',r['status'])
        self.assertEqual(1,r['acknowledged_actions'])
        self.assertEqual('protocol_ack',r['samples'][0]['native_action_state'])
        self.assertTrue(r['samples'][0]['feedback_verified'])
        self.assertEqual(1,sum(method=='POST' and path.endswith('/actions') for method,path,body in m.calls))
        self.assertNotIn('rdc_mobile_run_local_control',[row['name'] for row in m.catalog()])
        self.assertIsNone(m._sessions[sid]['observation_id'])
        cached = next(row for row in m.status()['sessions'] if row['session_id'] == sid)
        self.assertIsNone(cached['observation_id'])

if __name__ == '__main__':unittest.main()
