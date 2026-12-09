"""Mobile safety regressions using the existing local HTTP driver fixture."""
import copy
import base64
import io
import json
import unittest
import test_mobile as fixture
from test_mobile import NativeDriver, settings
from rdc.mobile import Mobile
from rdc.errors import RDCError


class ChangingGeometryDriver(NativeDriver):
    def respond(self, method):
        if self.path.endswith('/screenshot') and getattr(self.server.state, 'rotate_on_capture', False):
            self.server.state.rect = {'x': 0, 'y': 0, 'width': 800, 'height': 400}
        return super().respond(method)


class FailedWDAStartDriver(NativeDriver):
    def respond(self, method):
        if method == 'POST' and self.path.endswith('/session'):
            self.server.state.start_attempts = getattr(self.server.state, 'start_attempts', 0) + 1
            self.reply({'error': 'session not created',
                        'message': 'Unable to launch WebDriverAgent. xcodebuild failed with code 65. PRIVATE_SIGNING_DETAILS'}, 500)
            return
        return super().respond(method)


class MobileRepairTests(unittest.TestCase):
    setUp = fixture.MobileTests.setUp
    tearDown = fixture.MobileTests.tearDown
    start = fixture.MobileTests.start
    observe = fixture.MobileTests.observe
    snapshot = fixture.MobileTests.snapshot

    def test_same_physical_device_via_endpoint_alias_cannot_start_twice(self):
        self.mobile.close()
        self.profiles['second'] = copy.deepcopy(self.profiles['phone'])
        self.profiles['second']['endpoint'] = self.endpoint.replace('127.0.0.1', 'localhost')
        self.mobile = Mobile(settings(mobile_profiles=self.profiles))
        self.start()
        with self.assertRaises(RDCError) as failure:
            self.mobile.call('rdc_mobile_start', {'profile': 'second'})
        self.assertEqual('profile_in_use', failure.exception.code)
        self.assertEqual(1, self.driver.created)

    def test_distinct_devices_may_share_one_driver_endpoint(self):
        self.mobile.close()
        self.profiles['second'] = copy.deepcopy(self.profiles['phone'])
        self.profiles['second']['capabilities']['appium:udid'] = 'OTHER_DEVICE'
        self.mobile = Mobile(settings(mobile_profiles=self.profiles))
        first = self.start()
        second = self.mobile.call('rdc_mobile_start', {'profile': 'second'})['session_id']
        self.assertNotEqual(first, second)
        self.assertEqual(2, len(self.driver.active))

    def test_failed_revalidation_consumes_old_observation_without_input(self):
        sid = self.start()
        observed = self.observe(sid)
        args = {'session_id': sid, 'observation_id': observed['observation_id'],
                'handle': next(c['handle'] for c in observed['controls'] if c['name'] == 'Save')}
        self.driver.fail_path = '/source'
        with self.assertRaises(RDCError):
            self.mobile.call('rdc_mobile_tap', args)
        self.driver.fail_path = None
        with self.assertRaises(RDCError) as failure:
            self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual('stale_observation', failure.exception.code)
        self.assertFalse(any(path.endswith('/click') for _, path, _ in self.driver.requests))
        fresh = self.observe(sid)
        args['observation_id'] = fresh['observation_id']
        self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual(1, sum(path.endswith('/click') for _, path, _ in self.driver.requests))

    def test_rotation_during_capture_cannot_return_wrong_coordinate_scale(self):
        self.server.RequestHandlerClass = ChangingGeometryDriver
        sid = self.start()
        self.driver.rotate_on_capture = True
        with self.assertRaises(RDCError) as failure:
            self.snapshot(sid)
        self.assertEqual('screenshot_failed', failure.exception.code)

    def test_capture_without_rotation_keeps_verified_scale(self):
        self.server.RequestHandlerClass = ChangingGeometryDriver
        sid = self.start()
        shot = self.snapshot(sid)
        self.assertEqual((400, 800), (shot['input_width'], shot['input_height']))
        self.assertEqual((0.5, 0.5), (shot['input_scale_x'], shot['input_scale_y']))


    def test_capture_failure_consumes_observation_without_replaying_input(self):
        sid = self.start()
        observed = self.observe(sid)
        args = {'session_id': sid, 'observation_id': observed['observation_id'],
                'handle': next(c['handle'] for c in observed['controls'] if c['name'] == 'Save')}
        self.driver.fail_path = '/screenshot'
        with self.assertRaises(RDCError):
            self.snapshot(sid)
        self.driver.fail_path = None
        with self.assertRaises(RDCError) as failure:
            self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual('stale_observation', failure.exception.code)
        self.assertFalse(any(path.endswith('/click') for _, path, _ in self.driver.requests))
        fresh = self.observe(sid)
        args['observation_id'] = fresh['observation_id']
        self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual(1, sum(path.endswith('/click') for _, path, _ in self.driver.requests))

    def test_capture_geometry_failure_remains_stale_after_geometry_recovers(self):
        self.server.RequestHandlerClass = ChangingGeometryDriver
        sid = self.start()
        observed = self.observe(sid)
        args = {'session_id': sid, 'observation_id': observed['observation_id'],
                'handle': next(c['handle'] for c in observed['controls'] if c['name'] == 'Save')}
        self.driver.rotate_on_capture = True
        with self.assertRaises(RDCError):
            self.snapshot(sid)
        self.driver.rotate_on_capture = False
        self.driver.rect = {'x': 0, 'y': 0, 'width': 400, 'height': 800}
        with self.assertRaises(RDCError) as failure:
            self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual('stale_observation', failure.exception.code)
        self.assertFalse(any(path.endswith('/click') for _, path, _ in self.driver.requests))

    def test_wda_start_failure_reports_bounded_cause_and_keeps_unknown_latch(self):
        self.server.RequestHandlerClass = FailedWDAStartDriver
        with self.assertRaises(RDCError) as failure:
            self.start()
        self.assertEqual('mobile_creation_unknown', failure.exception.code)
        status = self.mobile.status()
        self.assertEqual('creation_unknown', status['sessions'][0]['setup_status'])
        self.assertEqual('wda_launch_failed', status['sessions'][0].get('setup_failure'))
        self.assertNotIn('PRIVATE_SIGNING_DETAILS', json.dumps(status))
        self.assertNotIn('PRIVATE_DEVICE_ID', json.dumps(status))
        with self.assertRaises(RDCError) as blocked:
            self.start()
        self.assertEqual('profile_in_use', blocked.exception.code)
        self.assertEqual(1, self.driver.start_attempts)


    def test_combined_frame_returns_fresh_usable_controls_without_third_source(self):
        sid = self.start()
        self.driver.requests.clear()
        shot = self.mobile.call('rdc_mobile_screenshot',
                                {'session_id': sid, 'include_observation': True})
        self.assertIsNotNone(shot['observation_id'])
        self.assertEqual('verified_frame', shot['observation_source'])
        self.assertEqual(2, sum(path.endswith('/source') for _, path, _ in self.driver.requests))
        handle = next(c['handle'] for c in shot['controls'] if c['name'] == 'Save')
        self.mobile.call('rdc_mobile_tap', {'session_id': sid,
                         'observation_id': shot['observation_id'], 'handle': handle})
        self.assertEqual(1, sum(path.endswith('/click') for _, path, _ in self.driver.requests))

    def test_combined_frame_failure_invalidates_prior_controls(self):
        sid = self.start()
        prior = self.observe(sid)
        self.driver.fail_path = '/screenshot'
        with self.assertRaises(RDCError) as failure:
            self.mobile.call('rdc_mobile_screenshot',
                             {'session_id': sid, 'include_observation': True})
        self.assertEqual('screenshot_failed', failure.exception.code)
        self.assertIsNone(self.mobile.status()['sessions'][0]['observation_id'])
        self.driver.fail_path = None
        with self.assertRaises(RDCError) as stale:
            self.mobile.call('rdc_mobile_tap', {'session_id': sid,
                'observation_id': prior['observation_id'], 'handle': 'c1'})
        self.assertEqual('stale_observation', stale.exception.code)

    def test_plain_frame_preserves_token_and_combined_frame_replaces_it(self):
        sid = self.start()
        prior = self.observe(sid)
        plain = self.snapshot(sid)
        self.assertEqual(prior['observation_id'], plain['observation_id'])
        self.assertNotIn('controls', plain)
        combined = self.mobile.call('rdc_mobile_screenshot',
                                    {'session_id': sid, 'include_observation': True})
        self.assertNotEqual(prior['observation_id'], combined['observation_id'])
        self.assertEqual(combined['observation_id'], self.mobile.status()['sessions'][0]['observation_id'])


    def use_ios_fixture(self):
        self.mobile.close()
        self.profiles['phone'] = {'platformName': 'iOS', 'automationName': 'XCUITest',
            'endpoint': self.endpoint, 'capabilities': {'appium:udid': 'PRIVATE_DEVICE_ID',
            'appium:bundleId': 'test.example', 'appium:noReset': True}}
        self.driver.source = fixture.IOS_XML
        self.driver.fixture_bundle = 'test.example'
        self.mobile = Mobile(settings(mobile_profiles=self.profiles))

    def test_compact_frame_keeps_logical_coordinates_and_fresh_controls(self):
        self.use_ios_fixture()
        from PIL import Image
        sid = self.start()
        self.driver.requests.clear()
        shot = self.mobile.call('rdc_mobile_screenshot', {'session_id': sid,
                                'include_observation': True, 'max_edge': 320})
        self.assertEqual('image/jpeg', shot['mime_type'])
        with Image.open(io.BytesIO(base64.b64decode(shot['data']))) as image:
            self.assertEqual((160, 320), image.size)
            self.assertNotIn('exif', image.info)
        self.assertEqual((400, 800), (shot['input_width'], shot['input_height']))
        self.assertEqual((800, 1600), (shot['capture_width'], shot['capture_height']))
        self.assertEqual((2.5, 2.5), (shot['input_scale_x'], shot['input_scale_y']))
        self.assertEqual(2, sum(path.endswith('/source') for _, path, _ in self.driver.requests))
        handle = next(c['handle'] for c in shot['controls'] if c['name'] == 'Save')
        self.mobile.call('rdc_mobile_tap', {'session_id': sid,
                         'observation_id': shot['observation_id'], 'handle': handle})

    def test_image_orientation_mismatch_refuses_frame_and_consumes_controls(self):
        self.use_ios_fixture()
        sid = self.start()
        self.observe(sid)
        self.driver.screenshot = base64.b64encode(fixture.png(1600, 800)).decode()
        with self.assertRaises(RDCError) as error:
            self.snapshot(sid)
        self.assertEqual('screenshot_failed', error.exception.code)
        self.assertIsNone(self.mobile.status()['sessions'][0]['observation_id'])

    def test_image_aspect_mismatch_refuses_frame(self):
        self.use_ios_fixture()
        sid = self.start()
        self.driver.screenshot = base64.b64encode(fixture.png(800, 1000)).decode()
        with self.assertRaises(RDCError) as error:
            self.snapshot(sid)
        self.assertEqual('screenshot_failed', error.exception.code)

    def test_compact_decode_failure_never_publishes_new_controls(self):
        self.use_ios_fixture()
        sid = self.start()
        self.observe(sid)
        self.driver.screenshot = base64.b64encode(fixture.png()[:40]).decode()
        with self.assertRaises(RDCError) as error:
            self.mobile.call('rdc_mobile_screenshot', {'session_id': sid,
                             'include_observation': True, 'max_edge': 320})
        self.assertEqual('screenshot_failed', error.exception.code)
        self.assertIsNone(self.mobile.status()['sessions'][0]['observation_id'])
