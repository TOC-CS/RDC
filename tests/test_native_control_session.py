"""Owner-local native control authorization regression contracts."""
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from rdc.config import Settings
from rdc.engine import Engine
from rdc.errors import RDCError
from rdc.server import create_app
from starlette.testclient import TestClient


@unittest.skipUnless(sys.platform == 'darwin', 'Native owner authentication is macOS-specific')
class NativeControlSessionTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory()
        root = Path(self.directory.name)
        self.engine = Engine(Settings(state_dir=root/'state', roots=[root],
                                      desktop_mode='shared', approval_mode='trusted',
                                      background_only=False))
        self.addCleanup(self.directory.cleanup)
        self.addCleanup(self.engine.close)
        self.action = ('rdc_desktop_pointer', {'x': 12, 'y': 34, 'action': 'move'})

    def test_default_deny_no_invisible_request(self):
        with patch.object(self.engine.adapters, 'call') as perform:
            result = self.engine.call(*self.action)
            self.assertFalse(result['ok'])
            self.assertEqual(result['error']['code'], 'owner_authorization_required')
            self.assertEqual(self.engine.store.approvals_count(), 0)
            perform.assert_not_called()

    def test_one_system_authentication_then_multiple_inputs_and_revoke(self):
        with patch('rdc.native_control.authenticate_owner', return_value=True) as auth, patch.object(
                self.engine.adapters, 'call', return_value={'performed': True}) as perform:
            result = self.engine.authorize_native_control(60)
            self.assertTrue(result['native_control_session']['active'])
            self.assertTrue(self.engine.authorize_native_control(60)['native_control_session']['active'])
            auth.assert_called_once_with(60)
            for name, args in (self.action, ('rdc_desktop_keys', {'keys': 'ENTER'}),
                               ('rdc_desktop_type', {'text': 'synthetic'})):
                self.assertTrue(self.engine.call(name, args)['performed'])
            self.assertEqual(perform.call_count, 3)
            self.assertFalse(self.engine.status(summary=True)['adapters']['desktop']['owner_input_approval_required'])
            self.engine.revoke_native_control()
            self.assertEqual(self.engine.call(*self.action)['error']['code'], 'owner_authorization_required')
            self.assertEqual(perform.call_count, 3)

    def test_cancelled_authentication_never_dispatches(self):
        with patch('rdc.native_control.authenticate_owner', return_value=False) as auth, patch.object(
                self.engine.adapters, 'call') as perform:
            with self.assertRaises(RDCError):
                self.engine.authorize_native_control(60)
            auth.assert_called_once()
            self.assertFalse(self.engine.native_control_status()['active'])
            self.assertFalse(self.engine.call(*self.action)['ok'])
            perform.assert_not_called()

    def test_pause_expiration_and_restart_do_not_regrant(self):
        with patch('rdc.native_control.authenticate_owner', return_value=True):
            with patch('rdc.engine.time.monotonic', return_value=100.0):
                self.engine.authorize_native_control(15)
                self.assertTrue(self.engine.native_control_status()['active'])
            with patch('rdc.engine.time.monotonic', return_value=1001.0):
                self.assertFalse(self.engine.native_control_status()['active'])
            self.engine.authorize_native_control(60)
            self.engine.pause(True)
            self.engine.pause(False)
            self.assertFalse(self.engine.native_control_status()['active'])
            other = Engine(self.engine.settings)
            try:
                self.assertFalse(other.native_control_status()['active'])
            finally:
                other.close()

    def test_policy_changes_and_invalid_duration_fail_closed(self):
        with patch('rdc.native_control.authenticate_owner', return_value=True) as auth:
            for invalid in (True, 1, 481, -1, '60'):
                with self.assertRaises(RDCError):
                    self.engine.authorize_native_control(invalid)
            for key, value in (('approval_mode', 'review'), ('background_only', True),
                               ('desktop_mode', 'disabled')):
                before = getattr(self.engine.settings, key)
                try:
                    setattr(self.engine.settings, key, value)
                    with self.assertRaises(RDCError):
                        self.engine.authorize_native_control(60)
                finally:
                    setattr(self.engine.settings, key, before)
            self.engine.pause(True)
            with self.assertRaises(RDCError):
                self.engine.authorize_native_control(60)
            auth.assert_not_called()

    def test_revoke_during_authentication_cannot_create_session(self):
        def revoke_then_return(_minutes):
            self.engine.revoke_native_control()
            return True
        with patch('rdc.native_control.authenticate_owner', side_effect=revoke_then_return):
            with self.assertRaises(RDCError):
                self.engine.authorize_native_control(60)
        self.assertFalse(self.engine.native_control_status()['active'])

    def test_existing_exact_review_is_not_automatically_executed(self):
        self.engine.settings.approval_mode = 'review'
        with patch.object(self.engine.adapters, 'call', return_value={'performed': True}) as perform:
            pending = self.engine.call(*self.action)
            self.assertEqual(pending['status'], 'pending_approval')
            self.engine.settings.approval_mode = 'trusted'
            with patch('rdc.native_control.authenticate_owner', return_value=True):
                self.engine.authorize_native_control(60)
            prior = self.engine.call('rdc_request_status', {'request_id': pending['request_id']})
            self.assertEqual(prior['request']['status'], 'pending')
            perform.assert_not_called()

    def test_remote_peer_and_browser_origin_cannot_authorize(self):
        with patch('rdc.native_control.authenticate_owner', return_value=True) as auth:
            app = create_app(self.engine, 'fixture-agent-token', 'fixture-owner-token')
            owner = {'Authorization': 'Bearer fixture-owner-token'}
            with TestClient(app, base_url='http://127.0.0.1', client=('192.0.2.4', 12345)) as client:
                self.assertEqual(client.post('/api/native-control/authorize', headers=owner,
                                             json={'duration_minutes': 60}).status_code, 403)
                auth.assert_not_called()

    def test_owner_endpoint_is_local_and_outside_mcp(self):
        names = {tool['name'] for tool in self.engine.catalog()}
        self.assertNotIn('rdc_native_control_authorize', names)
        with patch('rdc.native_control.authenticate_owner', return_value=True) as auth:
            app = create_app(self.engine, 'fixture-agent-token', 'fixture-owner-token')
            owner = {'Authorization': 'Bearer fixture-owner-token'}
            agent = {'Authorization': 'Bearer fixture-agent-token'}
            endpoint = '/api/native-control/authorize'
            with TestClient(app, base_url='http://127.0.0.1', client=('127.0.0.1', 12345)) as client:
                self.assertEqual(client.get('/').status_code, 410)
                self.assertEqual(client.get('/app.js').status_code, 404)
                self.assertEqual(client.post(endpoint, json={'duration_minutes': 60}).status_code, 401)
                self.assertEqual(client.post(endpoint, headers=agent, json={'duration_minutes': 60}).status_code, 403)
                self.assertEqual(client.post(endpoint, headers={**owner, 'Origin': 'https://untrusted.example'},
                                             json={'duration_minutes': 60}).status_code, 403)
                self.assertEqual(client.post(endpoint, headers=owner, json={'duration_minutes': 60, 'confirmed': True}).status_code, 400)
                auth.assert_not_called()
                granted = client.post(endpoint, headers=owner, json={'duration_minutes': 60})
                self.assertEqual(granted.status_code, 200, granted.text)
                self.assertTrue(granted.json()['native_control_session']['active'])
                auth.assert_called_once_with(60)
                self.assertEqual(client.post('/api/native-control/revoke', headers=owner, json={}).status_code, 200)
                self.assertFalse(client.get('/api/native-control', headers=owner).json()['native_control_session']['active'])

if __name__ == '__main__':
    unittest.main()
