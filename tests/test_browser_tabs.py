import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from urllib.parse import quote

from rdc.adapters import _Browsers
from rdc.config import Settings
from rdc.errors import RDCError


class BrowserTabs(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.b = _Browsers(Settings(Path(tmp.name), [Path(tmp.name)]))
        self.addCleanup(self.b.close)

    def page(self, html):
        return self.b.call('start_navigate_observe', {'url': 'data:text/html,' + quote(html)})

    def request(self, observation, **kw):
        return dict(session_id=observation['session_id'], observation_id=observation['observation_id'], **kw)

    def test_real_tab_and_parent_lifetime(self):
        a = self.page('<title>Parent</title>First')
        new = self.b.call('keys', self.request(a, keys='Meta+t'))
        self.assertNotEqual(a['session_id'], new['session_id'])
        self.assertEqual(new['parent_session_id'], a['session_id'])
        self.assertEqual(len(self.b.call('list', {})['sessions']), 2)
        self.b.call('close', {'session_id': a['session_id']})
        self.assertEqual(self.b.call('observe', {'session_id': new['session_id']})['url'], 'about:blank')
        self.b.call('close', {'session_id': new['session_id']})
        self.assertEqual(self.b.call('list', {})['sessions'], [])

    def test_popup_tracked_separately(self):
        a = self.page('<a href="about:blank" target="_blank">More</a>')
        self.b.call('click_observe', self.request(a, handle=a['controls'][0]['handle']))
        sessions = self.b.call('list', {})['sessions']
        self.assertEqual(len(sessions), 2)
        child = next(x for x in sessions if x['session_id'] != a['session_id'])
        self.assertEqual(child['parent_session_id'], a['session_id'])
        self.b.call('close', {'session_id': child['session_id']})
        self.assertIn('More', self.b.call('observe', {'session_id': a['session_id']})['text'])

    def test_long_feed_and_plaintext_editor(self):
        a = self.page('<button>Earlier</button>' * 320 + '<div></div>' * 5200 +
                      '<article aria-label="Parent 418"><div role="textbox" contenteditable="plaintext-only" aria-label="Reply"></div>'
                      '<div role="menuitem">Newest</div></article><script>scrollTo(0,document.body.scrollHeight)</script>')
        self.assertTrue(a['controls_truncated'])
        self.assertLessEqual(len(a['controls']), 150)
        items = {c['name']: c for c in a['controls']}
        self.assertIn('Newest', items)
        self.assertEqual(items['Reply']['context'], 'Parent 418')
        filled = self.b.call('fill_observe', self.request(a, handle=items['Reply']['handle'], text='Draft only'))
        self.assertIn('Draft only', filled['text'])
        with self.assertRaises(RDCError):
            self.b.call('fill', self.request(a, handle=items['Reply']['handle'], text='Again'))

    def test_readback_failure_keeps_receipt(self):
        a = self.page('<button onclick="document.title=String(+document.title+1)">Send</button>')
        with patch.object(self.b, 'observe', side_effect=RDCError('observation_failed', 'read failed')):
            result = self.b.call('click_observe', self.request(a, handle=a['controls'][0]['handle']))
        self.assertFalse(result['ok'])
        self.assertTrue(result['action_dispatched'])
        self.assertFalse(result['retry_safe'])
        self.assertEqual(self.b.call('observe', {'session_id': a['session_id']})['title'], '1')

    def test_owner_required_before_existing_browser(self):
        with self.assertRaises(RDCError) as ctx:
            self.b.call('start_navigate_observe', {'browser':'chrome-existing','url':'https://example.org/path'})
        self.assertEqual(ctx.exception.code, 'owner_authorization_required')
        self.assertFalse(self.b.sessions)
