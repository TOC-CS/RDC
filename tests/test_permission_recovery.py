import json
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from rdc.macos_setup import setup_status, print_walkthrough
from rdc.windows import MacWindowBackend
from rdc.cli import parser

class PermissionRecoveryTests(unittest.TestCase):
    def run_setup(self, status, **kwargs):
        events=[]
        def backend(action, **arguments):
            events.append((action, arguments))
            return dict(status)
        with patch('rdc.macos_setup.sys.platform','darwin'), patch('rdc.macos_setup.MacWindowBackend',return_value=backend):
            report=setup_status('/tmp/rdc permission fixture',**kwargs)
        return report, events

    def test_capture_ready_without_resizing_permission(self):
        report,events=self.run_setup({'ok':True,'screen_recording':True,'accessibility':False},capability='capture')
        self.assertTrue(report['ready'])
        self.assertFalse(report['owner_action_required'])
        self.assertTrue(report['capabilities']['capture'])
        self.assertFalse(report['capabilities']['resize'])
        self.assertEqual(report['next_steps'],[])
        self.assertEqual(events,[('permissions',{})])

    def test_resize_requires_both_permissions(self):
        report,_=self.run_setup({'ok':True,'screen_recording':False,'accessibility':True},capability='resize')
        self.assertFalse(report['ready'])
        self.assertEqual([r['permission'] for r in report['next_steps']],['screen-recording'])
        self.assertTrue(report['owner_action_required'])

    def test_already_granted_permission_does_not_prompt_again(self):
        report,events=self.run_setup({'ok':True,'screen_recording':True,'accessibility':True},request='accessibility')
        self.assertEqual(events,[('permissions',{})])
        self.assertFalse(report['request_dispatched'])

    def test_prompt_is_followed_by_real_grant_check(self):
        report,events=self.run_setup({'ok':True,'screen_recording':False,'accessibility':False},request='screen-recording',capability='capture')
        self.assertEqual(events,[('permissions',{}),('request_permission',{'permission':'screen-recording'}),('permissions',{})])
        self.assertTrue(report['request_dispatched'])
        self.assertFalse(report['ready'])
        self.assertTrue(report['owner_action_required'])

    def test_recovery_uses_exact_state_and_helper(self):
        report,_=self.run_setup({'ok':True,'screen_recording':False,'accessibility':False},capability='capture')
        recovery=report['next_steps'][0]
        self.assertEqual(recovery['request_argv'],['rdc','setup-macos','--state-dir','/tmp/rdc permission fixture','--capability','capture','--request','screen-recording','--json'])
        self.assertEqual(recovery['verify_argv'],['rdc','setup-macos','--state-dir','/tmp/rdc permission fixture','--capability','capture','--json'])
        self.assertEqual(recovery['helper_path'],str(Path('/tmp/rdc permission fixture') / 'native-window-helper' / 'RDC Window Preview.app'))
        self.assertFalse(recovery['automatic_grant'])
        self.assertFalse(recovery['automatic_retry'])
        self.assertTrue(recovery['steps'])

    def test_walkthrough_prints_executable_request_and_verify_commands(self):
        import io
        from contextlib import redirect_stdout
        report,_=self.run_setup({'ok':True,'screen_recording':False,'accessibility':False},capability='capture')
        output=io.StringIO()
        with redirect_stdout(output):
            print_walkthrough(report)
        self.assertIn("rdc setup-macos --state-dir '/tmp/rdc permission fixture' --capability capture --request screen-recording --json",output.getvalue())
        self.assertIn("rdc setup-macos --state-dir '/tmp/rdc permission fixture' --capability capture --json",output.getvalue())

    def test_cli_accepts_capability(self):
        args=parser().parse_args(['setup-macos','--capability','capture','--json'])
        self.assertEqual(args.capability,'capture')

    def test_native_permission_error_includes_guidance_without_requesting_permission(self):
        backend=MacWindowBackend('/tmp/rdc permission fixture')
        for code,permission in [('screen_permission_required','screen-recording'),('accessibility_permission_required','accessibility')]:
            response=subprocess.CompletedProcess([],0,json.dumps({'ok':False,'code':code}).encode(),b'')
            with self.subTest(code=code), patch.object(backend,'prepare',return_value=Path('/tmp/helper')),patch('rdc.windows.subprocess.run',return_value=response) as run:
                with self.assertRaises(Exception) as raised:
                    backend('resize',width=400,height=300)
                error=raised.exception.result()['error']
                self.assertEqual(error['code'],code)
                self.assertEqual(error['details']['recovery']['permission'],permission)
                self.assertEqual(run.call_count,1)
                self.assertEqual(json.loads(run.call_args.kwargs['input'])['action'],'resize')

    def test_unknown_failure_never_recommends_permission_grant(self):
        backend=MacWindowBackend('/tmp/fixture')
        response=subprocess.CompletedProcess([],0,b'{"ok":false,"code":"unexpected"}',b'')
        with patch.object(backend,'prepare',return_value=Path('/tmp/helper')),patch('rdc.windows.subprocess.run',return_value=response):
            with self.assertRaises(Exception) as raised:
                backend('capture')
            self.assertNotIn('details',raised.exception.result()['error'])

if __name__=='__main__':
    unittest.main()
