"""Native preview admission uses existing owner policy and exact sources."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
from rdc.config import Settings
from rdc.engine import Engine
from rdc.errors import RDCError

SID='12345678-1234-1234-1234-123456789abc'
PID='87654321-4321-4321-4321-cba987654321'

class Adapters:
    def __init__(self):
        self.sources=[{'session_id':SID,'backend':'playwright','width':800,'height':600}]
        self.calls=[]
    def status(self): return {'browser':{'sessions':self.sources},'mobile':{'sessions':[]}}
    def close(self): self.calls.append('adapter_close')

class Viewer:
    def __init__(self):self.calls=[]
    def open(self,session_id,job_id=None,reopen=False):
        self.calls.append(('open',session_id,job_id,reopen))
        return {'preview_id':PID,'session_id':session_id,'status':'open','close_keeps_working':True}
    def close(self,preview_id):
        self.calls.append(('close',preview_id))
        return {'preview_id':preview_id,'status':'closed','close_keeps_working':True}
    def shutdown(self):self.calls.append(('shutdown',))

class DesktopPreviewAdmission(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        host=patch('platform.mac_ver',return_value=('14.0',('','',''),'arm64'))
        host.start();self.addCleanup(host.stop)
        arch=patch('platform.machine',return_value='arm64')
        arch.start();self.addCleanup(arch.stop)
        self.settings=Settings(state_dir=Path(self.tmp.name)/'state',roots=[Path(self.tmp.name)],approval_mode='trusted')
        self.engine=Engine(self.settings)
        self.engine.adapters.close()
        self.engine.adapters=Adapters()
        self.viewer=Viewer()
        self.engine._desktop_preview=self.viewer
    def tearDown(self):
        self.engine.close();self.tmp.cleanup()
    def enable(self):self.settings.desktop_preview_enabled=True

    def test_engine_wires_exact_job_completion_to_native_controller(self):
        self.engine._desktop_preview = None
        controller = self.engine._get_desktop_preview()
        self.assertTrue(callable(controller.task))
        with patch.object(self.engine.jobs, 'status', return_value={'job': {'status': 'completed'}}):
            self.assertEqual(controller.task(PID), {'job_id': PID, 'status': 'completed', 'complete': True})

    @patch('sys.platform', 'darwin')
    def test_approval_disarm_survives_late_owner_decision_without_capture(self):
        self.enable()
        self.engine._desktop_preview = None
        self.settings.approval_mode = 'review'
        args = {'session_id': SID, 'open_id': PID, 'idempotency_key': 'original'}
        queued = self.engine.call('rdc_preview_desktop_open', args)
        self.assertTrue(queued['ok'], queued)
        rid = queued['request_id']
        read = self.engine.call('rdc_preview_desktop_request_status', {'request_id':rid, 'open_id':PID})
        self.assertTrue(read['ok'], read)
        self.assertEqual(read['request']['arguments'], args)
        self.assertNotIn('digest', read['request'])
        wrong = self.engine.call('rdc_preview_desktop_request_status', {'request_id':rid, 'open_id':SID})
        self.assertFalse(wrong['ok'])
        close = self.engine.call('rdc_preview_desktop_close', {'open_id':PID})
        self.assertTrue(close['ok'], close)
        approved = self.engine.decide(rid, True)
        self.assertEqual(approved.get('status'), 'closed', approved)
        self.assertEqual(approved['open_id'], PID)
        self.assertFalse((self.settings.state_dir/'desktop-preview-helper').exists())
        self.assertEqual(self.engine.adapters.sources[0]['session_id'], SID)

    @patch('sys.platform', 'darwin')
    def test_app_status_cannot_read_other_approval_types_or_close_multiple_targets(self):
        self.enable()
        self.settings.approval_mode = 'review'
        queued = self.engine.call('rdc_preview_desktop_open', {'session_id':SID})
        rid = queued['request_id']
        for name in ('rdc_preview_desktop_open','rdc_job_run'):
            with self.engine.store.connection() as db:
                db.execute('UPDATE approvals SET name=? WHERE id=?', (name, rid))
            denied = self.engine.call('rdc_preview_desktop_request_status', {'request_id':rid, 'open_id':PID})
            self.assertFalse(denied['ok'], denied)
            self.assertNotIn('request', denied)
        for args in ({},{'open_id':SID,'preview_id':PID}):
            self.assertFalse(self.engine.call('rdc_preview_desktop_close', args)['ok'])
        catalog = {item['name']:item for item in self.engine.catalog()}
        self.assertEqual(catalog['rdc_request_status']['_meta']['ui']['visibility'], ['model'])
        self.assertEqual(catalog['rdc_preview_desktop_request_status']['_meta']['ui']['visibility'], ['app'])

    def test_default_setting_does_not_open_desktop_windows(self):
        self.assertIs(self.settings.public().get('desktop_preview_enabled'),False)
        with patch('sys.platform','darwin'):
            r=self.engine.call('rdc_preview_desktop_open',{'session_id':SID})
        self.assertEqual(r['error']['code'],'capability_disabled')
        self.assertEqual(self.viewer.calls,[])

    def test_flag_is_boolean_and_roundtrips_without_changing_other_grants(self):
        with self.assertRaises(RDCError):
            Settings(state_dir=Path(self.tmp.name)/'bad',roots=[Path(self.tmp.name)],desktop_preview_enabled='true')
        self.enable()
        path=Path(self.tmp.name)/'config.json';self.settings.save(path)
        settings=Settings.load(path)
        self.assertTrue(settings.desktop_preview_enabled)
        self.assertEqual(settings.desktop_mode,'disabled')
        self.assertTrue(settings.background_only)

    def test_read_only_open_advertises_fallback_without_launching(self):
        self.enable()
        with patch('sys.platform','darwin'):
            r=self.engine.call('rdc_preview_open',{'session_id':SID})
        self.assertTrue(r['viewer'].get('desktop_preview_available'))
        self.assertEqual(self.viewer.calls,[])

    def test_trusted_explicit_open_uses_only_bound_source(self):
        self.enable()
        with patch('sys.platform','darwin'):
            r=self.engine.call('rdc_preview_desktop_open',{'session_id':SID,'idempotency_key':'fixed'})
        self.assertTrue(r['ok'],r)
        self.assertEqual(self.viewer.calls,[('open',SID,None,False)])
        self.assertEqual(self.engine.adapters.calls,[])

    def test_review_queues_once_and_never_launches_before_owner_decision(self):
        self.enable();self.settings.approval_mode='review'
        with patch('sys.platform','darwin'):
            first=self.engine.call('rdc_preview_desktop_open',{'session_id':SID,'idempotency_key':'fixed'})
            second=self.engine.call('rdc_preview_desktop_open',{'session_id':SID,'idempotency_key':'fixed'})
        self.assertEqual(first.get('status'),'pending_approval')
        self.assertEqual(first['request_id'],second['request_id'])
        self.assertEqual(self.viewer.calls,[])

    def test_close_is_safe_while_paused_and_keeps_source_alive(self):
        self.enable();self.settings.approval_mode='review';self.engine.pause(True)
        r=self.engine.call('rdc_preview_desktop_close',{'preview_id':PID})
        self.assertTrue(r['ok'],r)
        self.assertEqual(self.viewer.calls,[('close',PID)])
        self.assertEqual(self.engine.adapters.sources[0]['session_id'],SID)
        self.assertEqual(self.engine.adapters.calls,[])
        self.assertEqual(self.engine.store.approvals(),[])

    def test_unknown_mobile_and_full_display_cannot_open_desktop_fallback(self):
        self.enable()
        with patch('sys.platform','darwin'):
            for source in [PID,'desktop','android-adb','mobile-'+SID]:
                r=self.engine.call('rdc_preview_desktop_open',{'session_id':source})
                self.assertFalse(r['ok'],(source,r))
        self.assertEqual(self.viewer.calls,[])

    @patch('sys.platform', 'darwin')
    def test_stale_source_does_not_consume_lease_capacity(self):
        self.enable()
        self.engine._desktop_preview = None
        r = self.engine.call('rdc_preview_desktop_open', {'session_id':PID, 'open_id':SID})
        self.assertEqual(r['error']['code'], 'session_not_found')
        self.assertFalse(self.engine._desktop_preview and self.engine._desktop_preview.leases)

    def test_legacy_macos_keeps_embedded_preview_without_native_launch_or_review(self):
        self.enable()
        self.engine._desktop_preview = None
        shot = {'session_id':SID, 'mime_type':'image/png', 'width':800, 'height':600,
                'data':'synthetic-preview'}
        with patch('sys.platform','darwin'), patch('platform.mac_ver', return_value=('12.7.6', ('','',''), 'x86_64')), patch('platform.machine', return_value='x86_64'), patch.object(self.engine.adapters, 'snapshot', create=True, return_value=shot) as snapshot:
            opened = self.engine.call('rdc_preview_open', {'session_id':SID})
            self.assertTrue(opened['ok'], opened)
            self.assertFalse(opened['viewer']['desktop_preview_available'])
            self.assertFalse(opened['viewer']['desktop_preview_disarm_available'])
            frame = self.engine.call('rdc_preview_frame', {'session_id':SID})
            self.assertTrue(frame['ok'], frame)
            self.assertEqual(frame['session_id'],SID)
            self.assertEqual(frame['data'],shot['data'])
            snapshot.assert_called_once_with(SID)
            for mode in ('trusted','review'):
                self.settings.approval_mode=mode
                for args in ({'session_id':SID},{'session_id':SID,'open_id':PID}):
                    with self.subTest(mode=mode,args=args):
                        refused=self.engine.call('rdc_preview_desktop_open',args)
                        self.assertFalse(refused['ok'],refused)
                        self.assertEqual(refused['error']['code'],'capability_disabled')
                refused=self.engine.call('rdc_preview_desktop_close',{'open_id':PID})
                self.assertFalse(refused['ok'],refused)
            self.assertIsNone(self.engine._desktop_preview)
            self.assertEqual(self.engine.store.approvals_count(),0)
            self.assertTrue(self.settings.desktop_preview_enabled)
            self.assertFalse((self.settings.state_dir/'desktop-preview-helper').exists())

    def test_unsupported_macos_native_close_still_releases_existing_viewer(self):
        self.enable()
        with patch('sys.platform','darwin'), patch('platform.mac_ver', return_value=('12.7.6', ('','',''), 'x86_64')):
            closed=self.engine.call('rdc_preview_desktop_close',{'preview_id':PID})
        self.assertTrue(closed['ok'],closed)
        self.assertEqual(self.viewer.calls,[('close',PID)])

    def test_other_platform_does_not_advertise_or_launch_native_fallback(self):
        self.enable()
        with patch('sys.platform','linux'):
            opened=self.engine.call('rdc_preview_open',{'session_id':SID})
            r=self.engine.call('rdc_preview_desktop_open',{'session_id':SID})
        self.assertFalse(opened['viewer'].get('desktop_preview_available',False))
        self.assertFalse(r['ok'])
        self.assertEqual(self.viewer.calls,[])

if __name__=='__main__':unittest.main()
