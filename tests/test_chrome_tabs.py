import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from rdc import chrome_tabs as chrome
from rdc.adapters import _Browsers, OBSERVE_BODY
from rdc.config import Settings
from rdc.errors import RDCError

URL = 'https://example.org/thread/418/'


class ChromeGrant(unittest.TestCase):
    def test_independent_grants_pause_and_revoke(self):
        from rdc.engine import Engine
        with tempfile.TemporaryDirectory() as folder:
            settings = Settings(Path(folder), [Path(folder)], access_mode='full-host',
                                approval_mode='trusted', desktop_mode='shared', background_only=False)
            Path(folder, 'workspace').mkdir()
            engine = Engine(settings)
            try:
                with patch('rdc.engine.sys.platform','darwin'), patch('rdc.native_control.authenticate_owner',return_value=True) as accept:
                    self.assertIsNone(engine._browser_owner_epoch())
                    engine.authorize_chrome(15)
                    accept.assert_called_with(15,chrome=True)
                    grant = engine._browser_owner_epoch()
                    self.assertIsNotNone(grant)
                    self.assertFalse(engine.native_control_status()['active'])
                    engine.revoke_chrome()
                    self.assertIsNone(engine._browser_owner_epoch())
                    engine.authorize_chrome(15)
                    self.assertNotEqual(engine._browser_owner_epoch(),grant)
                    engine.pause()
                    self.assertIsNone(engine._browser_owner_epoch())
            finally:
                engine.close()

    @unittest.skipUnless(os.environ.get('RDC_TEST_TABMATCH'), 'build the Rust selector first')
    def test_native_matcher_and_stale_grant(self):
        with patch.object(chrome,'MATCHER',Path(os.environ['RDC_TEST_TABMATCH'])):
            self.assertIsNone(chrome._select(URL))
            self.assertEqual(chrome._select(URL,'5\t2\t'+URL),('5','2'))
            with self.assertRaises(RDCError) as e:
                chrome._select(URL, '5\t2\t'+URL+'\n6\t3\t'+URL)
            self.assertEqual(e.exception.code,'ambiguous_tab')
            b=_Browsers(None,lambda:7)
            s={'epoch':7,'url':URL,'binding':('5','2')}
            def revoke(_):
                b.owner_epoch=lambda:None
                return '{"text":"example"}'
            with patch.object(chrome,'_run',side_effect=revoke), self.assertRaises(RDCError):
                chrome._evaluate(b,s,'{}')

    def test_tab_controls_against_synthetic_document(self):
        from playwright.sync_api import sync_playwright
        with sync_playwright() as manager:
            browser=manager.chromium.launch()
            page=browser.new_page()
            page.route('**/*',lambda route:route.fulfill(content_type='text/html',body=
              '<article aria-label="Thread A"><button onclick="document.title=String(+document.title+1)">Send</button>'
              '<div role="textbox" contenteditable="true"></div></article>'
              '<section data-rdc-private-field><div role="button">hidden-text</div></section>'))
            page.goto(URL)
            s={'url':URL,'observation_id':'token'}
            def observe():
                return page.evaluate(chrome.observation_script(s,'token',OBSERVE_BODY))
            def dispatch(op,handle,**kw):
                return page.evaluate(chrome.action_script(s,op,dict(handle=handle,**kw)))
            import json
            observed=observe()
            self.assertNotIn('hidden-text',observed)
            items=json.loads(observed)['controls']
            send=str(1+next(i for i,x in enumerate(items) if x['name']=='Send'))
            editor=str(1+next(i for i,x in enumerate(items) if x['role']=='textbox'))
            page.locator('article').evaluate("a=>a.setAttribute('aria-label','Thread B')")
            self.assertIn('stale',dispatch('click',send))
            observe()
            self.assertIn('dispatched',dispatch('fill',editor,text='Draft only'))
            self.assertEqual(page.locator('[role=textbox]').inner_text(),'Draft only')
            observe()
            self.assertIn('stale',dispatch('fill',editor,text='Do not overwrite'))
            observe()
            self.assertIn('dispatched',dispatch('click',send))
            self.assertIn('stale',dispatch('click',send))
            self.assertEqual(page.title(),'1')
            browser.close()


    @unittest.skipUnless(os.environ.get('RDC_TEST_TABMATCH'), 'build Rust selector first')
    def test_open_once_and_detach(self):
        b=_Browsers(None,lambda:3)
        result='{"controls":[],"title":"Example","text":"Thread","width":600,"height":400,"controls_truncated":false,"text_truncated":false,"control_scan_truncated":false}'
        with patch.object(chrome,'MATCHER',Path(os.environ['RDC_TEST_TABMATCH'])), \
             patch.object(chrome,'_run',side_effect=['', '3\t5',result]) as run:
            data=b.call('start_navigate_observe',dict(browser='chrome-new',url=URL))
            self.assertEqual(data['text'],'Thread')
            self.assertEqual(sum('make new tab' in c.args[0] for c in run.call_args_list),1)
            sid=data['session_id']
            with self.assertRaises(RDCError):
                b.call('navigate',dict(session_id=sid,url='https://example.org/elsewhere'))
            self.assertFalse(b.call('close',dict(session_id=sid))['tab_closed'])
            self.assertEqual(run.call_count,3)

    @unittest.skipUnless(os.environ.get('RDC_TEST_TABMATCH'), 'build Rust selector first')
    def test_no_mutation_on_existing_target_or_uncertain_create(self):
        b=_Browsers(None,lambda:3)
        args=dict(browser='chrome-new',url=URL)
        with patch.object(chrome,'MATCHER',Path(os.environ['RDC_TEST_TABMATCH'])), \
             patch.object(chrome,'_run',side_effect=['3\t5\t'+URL,'','']) as run:
            with self.assertRaises(RDCError) as e:
                b.call('start_navigate_observe',args)
            self.assertEqual(e.exception.code,'tab_already_open')
            with self.assertRaises(RDCError) as e:
                b.call('start_navigate_observe',args)
            self.assertEqual(e.exception.code,'chrome_outcome_unknown')
            self.assertEqual(run.call_count,3)
