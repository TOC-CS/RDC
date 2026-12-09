"""Bounded native iOS gestures through the production-compatible Mobile adapter."""
import json
import unittest

import test_mobile as fixture
from rdc.errors import RDCError
from rdc.mobile import Mobile, ELEMENT_KEY


class GestureTests(unittest.TestCase):
    tearDown = fixture.MobileTests.tearDown
    start = fixture.MobileTests.start
    observe = fixture.MobileTests.observe

    def setUp(self):
        fixture.MobileTests.setUp(self)
        self.mobile.close()
        self.profiles['phone'].update(platformName='iOS', automationName='XCUITest',
            capabilities={'appium:udid':'OWNER_IPAD', 'appium:bundleId':'test.example'})
        self.mobile = Mobile(fixture.settings(mobile_profiles=self.profiles))
        self.driver.source = fixture.IOS_XML
        self.rect = dict(x=10, y=130, width=100, height=50)
        self.calls = []
        original = self.mobile._wd

        def wd(session, method, path, body=None, **options):
            self.calls.append((method, path, body))
            if (method,path,body) == ('POST','/execute/sync',{'script':'mobile: activeAppInfo','args':[]}):
                return {'bundleId':'test.example','pid':101}
            if path == '/element/native-element/rect':
                return self.rect
            return original(session, method, path, body, **options)
        self.mobile._wd = wd
        self.sid = self.start()
        self.prior = self.observe(self.sid)
        self.left = dict(start_x=24, start_y=148, end_x=44, end_y=156)
        self.right = dict(start_x=96, start_y=160, end_x=75, end_y=149, hold_ms=180)
        self.args = dict(session_id=self.sid, observation_id=self.prior['observation_id'],
                         anchor_handle='c2', touches=[self.left, self.right], move_ms=80, hold_ms=30)
        self.calls.clear()

    def gesture(self, **changes):
        return self.mobile.call('rdc_mobile_gesture', self.args | changes)

    def refused(self, code, **changes):
        with self.assertRaises(RDCError) as caught:
            self.gesture(**changes)
        self.assertEqual(code, caught.exception.code)

    def posts(self):
        return [body for method, path, body in self.calls if (method, path) == ('POST', '/actions')]

    def test_two_paths_one_dispatch_independent_release_and_fresh_redacted_controls(self):
        self.driver.sources = [fixture.IOS_XML, fixture.IOS_XML.replace('Save', 'Saved')]
        r = self.gesture(post_observation=True)
        self.assertEqual(('gesture','observed'), (r['performed'], r['observation_status']))
        self.assertNotEqual(self.prior['observation_id'], r['observation_id'])
        self.assertIn('Saved', r['text'])
        self.assertNotIn('PRIVATE_', json.dumps(r))
        self.assertEqual(1, len(self.posts()))
        long, short = self.posts()[0]['actions']
        self.assertEqual(['rdc-touch-2','rdc-touch-1'], [long['id'], short['id']])
        for contact, dx, dy, sx, sy, hold in [(short,20,8,-36,-7,30),(long,-21,-11,36,5,180)]:
            seq = contact['actions']
            self.assertEqual({ELEMENT_KEY:'native-element'}, seq[0]['origin'])
            self.assertEqual((sx,sy), (seq[0]['x'],seq[0]['y']))
            self.assertEqual(('pointer',dx,dy,80), tuple(seq[3][k] for k in ('origin','x','y','duration')))
            self.assertEqual(hold, sum(t.get('duration',0) for t in seq[4:]))
            self.assertEqual('pointerUp', seq[-1]['type'])
        self.assertEqual('pause', long['actions'][len(short['actions'])-1]['type'])
        self.assertEqual({'x':44,'y':156}, r['cursor'])
        self.refused('stale_observation')
        self.assertEqual(1,len(self.posts()))

    def test_single_and_equal_release(self):
        self.gesture(touches=[self.left])
        self.assertEqual(1,len(self.posts()[0]['actions']))
        self.args['observation_id'] = self.observe(self.sid)['observation_id']
        self.gesture(hold_ms=180)
        a,b = self.posts()[1]['actions']
        self.assertEqual(len(a['actions']),len(b['actions']))
        self.assertEqual('rdc-touch-1',a['id'])

    def test_catalog_and_invalid_inputs(self):
        tool = next(t for t in self.mobile.catalog() if t['name']=='rdc_mobile_gesture')
        self.assertTrue(tool['x-rdc-mutating'])
        self.assertFalse(tool['annotations']['idempotentHint'])
        for changes in [dict(touches=[]),dict(touches=[self.left]*3),dict(touches=[self.left]*2),
                        dict(touches=[self.left | {'end_x':110}]),dict(touches=[self.left | {'start_y':129}]),
                        dict(touches=[self.left | {'hold_ms':2001}]),dict(move_ms=49),dict(hold_ms=-1),
                        dict(anchor_handle='c1'),dict(extra=True),dict(touches=[self.left | {'start_x':True}])]:
            self.refused('invalid_arguments', **changes)
        self.refused('stale_observation',anchor_handle='c99')
        self.assertFalse(self.posts())

    def test_changed_or_invalid_live_rectangle_consumes_observation(self):
        for changes in [dict(x=12),dict(x=False),dict(width=float('nan')),dict(height=-1)]:
            self.rect.update(x=10,y=130,width=100,height=50)
            self.rect.update(changes)
            self.args['observation_id'] = self.observe(self.sid)['observation_id']
            self.refused('stale_observation')
            self.refused('stale_observation')
        self.assertFalse(self.posts())

    def test_source_changed_or_secure(self):
        self.driver.source = fixture.IOS_XML.replace('TextField','SecureTextField')
        self.refused('stale_observation')
        self.args['observation_id'] = self.observe(self.sid)['observation_id']
        self.refused('secure_input_required')
        self.assertFalse(self.posts())

    def test_failed_input_with_failed_release_requires_cleanup(self):
        self.driver.fail_path = '/actions'
        self.refused('mobile_cleanup_required',post_observation=True)
        self.refused('mobile_cleanup_required')
        self.assertEqual(['POST','DELETE'],[m for m,p,_ in self.calls if p=='/actions'])

    def test_failed_readback_keeps_acknowledgement(self):
        self.driver.sources = [fixture.IOS_XML,'<bad']
        r = self.gesture(post_observation=True)
        self.assertEqual(('gesture','unavailable',None),(r['performed'],r['observation_status'],r['observation_id']))
        self.refused('stale_observation')
        self.assertEqual(1,len(self.posts()))


    def test_ios_xpath_starts_at_application_with_or_without_source_wrapper(self):
        for xml in (fixture.IOS_XML,fixture.IOS_XML.replace('<AppiumAUT>','').replace('</AppiumAUT>','')):
            self.driver.source = xml
            self.args['observation_id'] = self.observe(self.sid)['observation_id']
            self.gesture()
            lookups = [b for m,p,b in self.calls if p=='/element']
            self.assertEqual('/*[1]/*[3]',lookups[-1]['value'])

    def test_odd_width_rejects_merged_starts_and_rounded_outside_points(self):
        self.driver.source = fixture.IOS_XML.replace('width="100"', 'width="101"')
        self.rect['width'] = 101
        for paths in ([self.left | {'start_x':60},self.left | {'start_x':61}],
                      [self.left | {'start_x':61,'end_x':10}]):
            self.args['observation_id'] = self.observe(self.sid)['observation_id']
            self.refused('invalid_arguments',touches=paths)
        self.assertFalse(self.posts())

    def test_uncertain_dispatch_releases_once_and_preserves_failure(self):
        wd = self.mobile._wd
        def lost(session,method,path,body=None,**options):
            if (method,path)==('POST','/actions'):
                self.calls.append((method,path,body))
                raise RDCError('mobile_unavailable','test')
            return wd(session,method,path,body,**options)
        self.mobile._wd = lost
        self.refused('mobile_unavailable')
        self.refused('stale_observation')
        self.assertEqual(['POST','DELETE'],[m for m,p,_ in self.calls if p=='/actions'])
        self.assertTrue(self.observe(self.sid)['observation_id'])

    def test_android_refuses_ios_gesture(self):
        self.mobile.close()
        self.profiles['phone'].update(platformName='Android',automationName='UiAutomator2',
            capabilities={'appium:udid':'OWNER_PHONE','appium:appPackage':'test.example',
                          'appium:appActivity':'.MainActivity'})
        self.mobile = Mobile(fixture.settings(mobile_profiles=self.profiles))
        self.driver.source = fixture.ANDROID_XML
        self.sid = self.start()
        self.args.update(session_id=self.sid,observation_id=self.observe(self.sid)['observation_id'])
        self.refused('invalid_arguments')
        self.assertFalse(any(p.endswith('/actions') for _,p,_ in self.driver.requests))

    def test_multi_leg_path_rejection(self):
        point = {'x':50,'y':150}
        a = self.left | {'via':[point]}
        b = self.right | {'via':[point]}
        for name, paths, ms in [
            ('unequal_via', [self.left, b], 50),
            ('missing_coordinate', [self.left | {'via':[{'x':50}]}, b], 50),
            ('x_out', [self.left | {'via':[point | {'x':110}]}, b], 50),
            ('y_out', [a, self.right | {'via':[point | {'y':129}]}], 50),
            ('move_ms_low', [self.left, self.right], 49),
            ('move_ms_high', [self.left, self.right], 2001),
            ('total_ms_high', [a,b], 1001),
            ('too_many', [self.left | {'via':[point]*8}], 50),
        ]:
            with self.subTest(name):
                self.refused('invalid_arguments', touches=paths, move_ms=ms)
                self.assertEqual(self.posts(), [])

    def test_two_legs_change_direction_without_lifting_or_resubmitting(self):
        a = self.left | {'via':[{'x':36,'y':158}]}
        b = self.right | {'via':[{'x':96,'y':160}]}
        self.gesture(touches=[a,b],move_ms=1000)
        self.assertEqual(1,len(self.posts()))
        long,short = self.posts()[0]['actions']
        for track,deltas in [(long,[(0,0),(-21,-11)]),(short,[(12,10),(8,-2)])]:
            events = track['actions']
            self.assertEqual(1,sum(e['type']=='pointerDown' for e in events))
            self.assertEqual(1,sum(e['type']=='pointerUp' for e in events))
            self.assertEqual(deltas,[(e['x'],e['y']) for e in events[3:5]])
            self.assertTrue(all(e['origin']=='pointer' and e['duration']==1000 for e in events[3:5]))

    def test_engine_routes_gesture_through_review_and_pause_before_dispatch(self):
        import tempfile
        from pathlib import Path
        from rdc.config import Settings
        from rdc.engine import Engine
        with tempfile.TemporaryDirectory() as tmp:
            engine = Engine(Settings(state_dir=Path(tmp)/'state',roots=[Path(tmp)],
                                     browser_backend='disabled',mobile_profiles=self.profiles))
            try:
                before = len(self.driver.requests)
                result = engine.call('rdc_mobile_gesture',self.args)
                self.assertEqual('pending_approval',result['status'])
                engine.pause(True)
                result = engine.call('rdc_mobile_gesture',self.args)
                self.assertEqual('paused',result['error']['code'])
                self.assertEqual(before,len(self.driver.requests))
            finally:
                engine.close()
