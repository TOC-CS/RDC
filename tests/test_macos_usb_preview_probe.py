"""Exercise the actual native USB capture-admission policy on macOS."""
from pathlib import Path
import json
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / 'native-mobile/macos/RDCUSBPreviewProbe.m'


@unittest.skipUnless(sys.platform == 'darwin' and shutil.which('xcrun'), 'Requires the macOS SDK')
class USBPreviewAdmissionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.work = tempfile.TemporaryDirectory(prefix='rdc-usb-preview-test-')
        cls.addClassCleanup(cls.work.cleanup)
        cls.binary = Path(cls.work.name) / 'probe'
        subprocess.run(['xcrun','clang','-fobjc-arc','-Wall','-Werror',
                        '-framework','Foundation','-framework','AVFoundation',
                        '-framework','CoreMediaIO','-framework','IOKit',
                        str(SOURCE),'-o',str(cls.binary)], check=True, capture_output=True)
    def evaluate(self, **changes):
        value = {'expected_uid':'fixture-usb-device','matched_uid':'fixture-usb-device',
                 'screen_devices_allowed':True,'wireless_devices_allowed':False,
                 'connected':True,'usb':True,'muxed':True,'video':True,
                 'camera_authorization':'authorized'}
        value.update(changes)
        p=subprocess.run([str(self.binary),'--fixture-evaluate'],
                         input=json.dumps(value),text=True,capture_output=True,check=True,timeout=5)
        result=json.loads(p.stdout)
        self.assertNotIn('fixture-usb-device',p.stdout)
        self.assertFalse(result['capture_started'])
        self.assertFalse(result['input_authority'])
        return result
    def test_exact_authorized_usb_screen_source_is_only_a_candidate(self):
        r=self.evaluate()
        self.assertEqual('eligible_for_separate_scope_qualification',r['status'])
        self.assertTrue(r['exact_source_match'])
        self.assertTrue(r['capture_transport_candidate'])
    def test_missing_or_different_source_never_selects_a_fallback(self):
        for uid in ('',None,'other-device'):
            with self.subTest(uid=uid):
                r=self.evaluate(matched_uid=uid)
                self.assertEqual('exact_source_unavailable',r['status'])
                self.assertFalse(r['capture_transport_candidate'])
    def test_consent_denial_or_unknown_requires_owner_action(self):
        for value in ('denied','restricted','not_determined','unknown'):
            with self.subTest(value=value):
                r=self.evaluate(camera_authorization=value)
                self.assertEqual('capture_permission_required',r['status'])
                self.assertFalse(r['capture_transport_candidate'])
    def test_disconnected_nonusb_or_camera_only_source_refuses(self):
        for changes in ({'connected':False},{'usb':False},
                        {'muxed':False},{'video':False}):
            with self.subTest(changes=changes):
                self.assertEqual('unsupported_capture_source',self.evaluate(**changes)['status'])
    def test_discovery_policy_is_not_changed_or_overridden(self):
        for changes in ({'screen_devices_allowed':False},{'screen_devices_allowed':None},
                        {'wireless_devices_allowed':True},{'wireless_devices_allowed':None}):
            with self.subTest(changes=changes):
                self.assertEqual('discovery_policy_unavailable',self.evaluate(**changes)['status'])
    def test_malformed_boundary_evidence_does_not_qualify(self):
        for changes in ({'usb':1},{'connected':'yes'},{'extra':True},
                        {'expected_uid':None}):
            with self.subTest(changes=changes):
                self.assertFalse(self.evaluate(**changes)['capture_transport_candidate'])


if __name__=='__main__':
    unittest.main()
