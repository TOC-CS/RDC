"""Compact native JPEG feedback: retain the exact stock privacy and identity gates."""
import base64
import copy
import hashlib
import io
import unittest

from PIL import Image
from rdc.errors import RDCError
from rdc.mobile import Mobile, validate_mobile_profiles
from tests.test_mobile_visual_input import VisualDriver, TREE, WINDOW, SECURE


OPT_IN = 'rdc:nativeJPEGFeedback'
COMMAND = 'mobile: rdcNativeJPEGFeedback'


def profile(enabled=True):
    result = {'platformName': 'iOS', 'automationName': 'XCUITest',
              'endpoint': 'http://127.0.0.1:4723',
              'capabilities': {'appium:udid': 'fixture-tablet',
                               'appium:bundleId': 'org.example.first'}}
    if enabled:
        result['capabilities'][OPT_IN] = True
    return {'first': result}


def jpeg(size=(400, 800)):
    stream = io.BytesIO()
    Image.new('RGB', size, '#445566').save(stream, format='JPEG', quality=80)
    return stream.getvalue()


class NativeJPEGDriver(VisualDriver):
    def __init__(self, profiles):
        self.native_capture_calls = 0
        self.reply_change = None
        self.after_capture = None
        self.encoded = jpeg()
        super().__init__(profiles)

    def _http(self, profile, method, path, body=None, timeout=35):
        if (method == 'POST' and path.endswith('/execute/sync') and
                body and body.get('script') == COMMAND):
            self.calls.append((method, path, copy.deepcopy(body)))
            self.native_capture_calls += 1
            spec = body['args'][0]['spec']
            response = {'schema': 1, 'request_id': spec['request_id'],
                        'encoding': 'jpeg',
                        'data': base64.b64encode(self.encoded).decode(),
                        'sha256': hashlib.sha256(self.encoded).hexdigest()}
            if self.reply_change:
                self.reply_change(response)
            if self.after_capture:
                self.after_capture()
            return response
        return super()._http(profile, method, path, body, timeout)


class NativeJPEGFeedbackTests(unittest.TestCase):
    def make(self, enabled=True):
        driver = NativeJPEGDriver(profile(enabled))
        self.addCleanup(driver.close)
        sid = driver.call('rdc_mobile_start', {'profile': 'first'})['session_id']
        driver.calls.clear()
        return driver, sid

    def capture(self, driver, sid):
        return driver.call('rdc_mobile_screenshot', {
            'session_id': sid, 'max_edge': 400, 'include_observation': True})

    def test_opt_in_is_core_only_and_compact_path_uses_one_native_jpeg(self):
        driver = NativeJPEGDriver(profile())
        self.addCleanup(driver.close)
        sid = driver.call('rdc_mobile_start', {'profile': 'first'})['session_id']
        create = next(b for m,p,b in driver.calls if p == '/session')
        self.assertNotIn(OPT_IN, create['capabilities']['alwaysMatch'])
        driver.calls.clear()
        result = self.capture(driver, sid)
        self.assertEqual(driver.native_capture_calls, 1)
        self.assertFalse(any(p.endswith('/screenshot') for m,p,b in driver.calls))
        self.assertEqual(sum(p.endswith('/source') for m,p,b in driver.calls), 2)
        self.assertEqual(sum(p.endswith('/window/rect') for m,p,b in driver.calls), 2)
        self.assertEqual(sum(p.endswith('/context') for m,p,b in driver.calls), 2)
        self.assertEqual(result['mime_type'], 'image/jpeg')
        self.assertEqual((result['capture_width'], result['capture_height']), (400,800))
        self.assertEqual((result['source_width'], result['source_height']), (200,400))
        self.assertEqual((result['input_width'],result['input_height']), (400,800))
        self.assertTrue(result['visual_gesture_available'])
        with Image.open(io.BytesIO(base64.b64decode(result['data']))) as im:
            self.assertEqual(im.size, (200,400))
            self.assertEqual(im.format, 'JPEG')

    def test_default_and_full_resolution_capture_keep_original_png_route(self):
        for enabled in (False, True):
            with self.subTest(enabled=enabled):
                driver, sid = self.make(enabled)
                if enabled:
                    result = driver.call('rdc_mobile_screenshot', {'session_id':sid})
                    self.assertEqual(result['mime_type'], 'image/png')
                else:
                    result = self.capture(driver,sid)
                    self.assertEqual(result['mime_type'], 'image/jpeg')
                self.assertEqual(driver.native_capture_calls, 0)
                self.assertEqual(sum(p.endswith('/screenshot') for m,p,b in driver.calls),1)

    def test_malformed_or_cross_request_image_never_falls_back(self):
        for change in (lambda r:r.update(request_id='wrong'),
                       lambda r:r.update(sha256='0'*64),
                       lambda r:r.update(encoding='png'),
                       lambda r:r.update(extra=True)):
            with self.subTest(change=change):
                driver,sid=self.make()
                driver.reply_change=change
                with self.assertRaises(RDCError):
                    self.capture(driver,sid)
                self.assertEqual(driver.native_capture_calls,1)
                self.assertFalse(any(p.endswith('/screenshot') for m,p,b in driver.calls))
                self.assertIsNone(driver._sessions[sid]['observation_id'])

    def test_privacy_probe_after_native_capture_still_blocks_image(self):
        driver,sid=self.make()
        driver.after_capture=lambda:setattr(driver,'xml',TREE.format(WINDOW+SECURE))
        with self.assertRaises(RDCError) as error:
            self.capture(driver,sid)
        self.assertEqual(error.exception.code,'screenshot_redaction_required')
        self.assertEqual(driver.native_capture_calls,1)
        self.assertTrue(driver._sessions[sid]['sensitive'])
        with self.assertRaises(RDCError):
            self.capture(driver,sid)
        self.assertEqual(driver.native_capture_calls,1)

    def test_foreground_change_rejects_original_image_and_handle(self):
        driver,sid=self.make()
        driver.after_capture=lambda:setattr(driver,'foreground',('org.example.first',99))
        with self.assertRaises(RDCError):
            self.capture(driver,sid)
        self.assertEqual(driver.native_capture_calls,1)
        self.assertIsNone(driver._sessions[sid]['observation_id'])

    def test_jpeg_format_and_geometry_are_not_inferred_from_driver_label(self):
        for data in (b'not-an-image',jpeg((800,400))):
            with self.subTest(length=len(data)):
                driver,sid=self.make()
                driver.encoded=data
                with self.assertRaises(RDCError):
                    self.capture(driver,sid)
                self.assertEqual(driver.native_capture_calls,1)
                self.assertIsNone(driver._sessions[sid]['observation_id'])

    def test_switched_owner_app_uses_stock_capture_without_native_attempt(self):
        profiles=profile()
        alternate=copy.deepcopy(profiles['first'])
        alternate['capabilities'].pop(OPT_IN)
        alternate['capabilities']['appium:bundleId']='org.example.second'
        profiles['second']=alternate
        driver=NativeJPEGDriver(profiles)
        self.addCleanup(driver.close)
        sid=driver.call('rdc_mobile_start',{'profile':'first'})['session_id']
        state=driver.call('rdc_mobile_app_state',{'session_id':sid,'profile':'second'})
        driver.call('rdc_mobile_app_open',{'session_id':sid,'profile':'second',
                    'app_observation_id':state['app_observation_id']})
        driver.calls.clear()
        result=self.capture(driver,sid)
        self.assertEqual(result['mime_type'],'image/jpeg')
        self.assertEqual(driver.native_capture_calls,0)
        self.assertEqual(sum(p.endswith('/screenshot') for m,p,b in driver.calls),1)

    def test_opt_in_requires_owned_local_ios_scope(self):
        for endpoint,bundle in (('https://remote.example.invalid','org.example.first'),
                                ('http://127.0.0.1:4723',None)):
            p=profile()
            p['first']['endpoint']=endpoint
            if bundle is None: p['first']['capabilities'].pop('appium:bundleId')
            with self.assertRaises(RDCError):
                validate_mobile_profiles(p)


if __name__=='__main__':
    unittest.main()
