"""Verify one acknowledged native input and its optional structured readback."""
import json
import unittest

import test_mobile as fixture
from rdc.errors import RDCError


class MobilePostObservationTests(unittest.TestCase):
    setUp = fixture.MobileTests.setUp
    tearDown = fixture.MobileTests.tearDown
    start = fixture.MobileTests.start
    observe = fixture.MobileTests.observe

    def test_swipe_returns_fresh_redacted_controls_without_capture(self):
        sid = self.start()
        prior = self.observe(sid)
        self.driver.requests.clear()
        self.driver.sources = [fixture.ANDROID_XML, fixture.ANDROID_XML.replace('text="Save"', 'text="Saved"')]
        r = self.mobile.call('rdc_mobile_swipe', {
            'session_id': sid, 'observation_id': prior['observation_id'], 'post_observation': True,
            'start_x': 30, 'start_y': 170, 'end_x': 60, 'end_y': 170})
        self.assertEqual('swipe', r['performed'])
        self.assertEqual('observed', r['observation_status'])
        self.assertNotEqual(prior['observation_id'], r['observation_id'])
        self.assertIn('Saved', [c['name'] for c in r['controls']])
        self.assertNotIn('PRIVATE_INPUT_VALUE', json.dumps(r))
        self.assertGreaterEqual(r['timings_ms']['action_to_observation'], r['timings_ms']['input_acknowledgement'])
        self.assertEqual(['/source', '/actions', '/source'], self.semantic_requests())

    def test_fill_and_tap_can_use_latest_returned_handles(self):
        sid = self.start()
        observed = self.observe(sid)
        editable = next(c['handle'] for c in observed['controls'] if c['can_fill'])
        self.driver.requests.clear()
        filled = self.mobile.call('rdc_mobile_fill', {
            'session_id': sid, 'observation_id': observed['observation_id'], 'handle': editable,
            'text': 'fixture', 'post_observation': True})
        self.assertEqual('fill', filled['performed'])
        save = next(c['handle'] for c in filled['controls'] if c['name'] == 'Save')
        tapped = self.mobile.call('rdc_mobile_tap', {
            'session_id': sid, 'observation_id': filled['observation_id'], 'handle': save,
            'post_observation': True})
        self.assertEqual('tap', tapped['performed'])
        self.assertNotEqual(filled['observation_id'], tapped['observation_id'])
        self.assertEqual(['/source', '/clear', '/value', '/source', '/source', '/click', '/source'],
                         self.semantic_requests())

    def test_failed_readback_preserves_acknowledgement_and_consumes_controls(self):
        sid = self.start()
        prior = self.observe(sid)
        args = {'session_id': sid, 'observation_id': prior['observation_id'],
                'handle': next(c['handle'] for c in prior['controls'] if c['name'] == 'Save'),
                'post_observation': True}
        self.driver.requests.clear()
        self.driver.sources = [fixture.ANDROID_XML, '<broken']
        r = self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual('tap', r['performed'])
        self.assertEqual('unavailable', r['observation_status'])
        self.assertEqual('observation_failed', r['observation_error'])
        self.assertIsNone(r['observation_id'])
        self.assertNotIn('controls', r)
        with self.assertRaises(RDCError) as refused:
            self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual('stale_observation', refused.exception.code)
        self.assertEqual(['/source', '/click', '/source'], self.semantic_requests())

    def test_uncertain_input_is_never_replayed_or_followed_by_readback(self):
        sid = self.start()
        prior = self.observe(sid)
        args = {'session_id': sid, 'observation_id': prior['observation_id'],
                'handle': next(c['handle'] for c in prior['controls'] if c['name'] == 'Save'),
                'post_observation': True}
        self.driver.requests.clear()
        self.driver.fail_path = '/click'
        with self.assertRaises(RDCError) as uncertain:
            self.mobile.call('rdc_mobile_tap', args)
        self.assertEqual('mobile_driver_error', uncertain.exception.code)
        self.assertEqual(['/source', '/click'], self.semantic_requests())
        self.assertIsNone(self.mobile.status()['sessions'][0]['observation_id'])

    def test_false_uses_original_acknowledgement_and_request_count(self):
        sid = self.start()
        for option in ({}, {'post_observation': False}):
            prior = self.observe(sid)
            self.driver.requests.clear()
            r = self.mobile.call('rdc_mobile_tap', {
                'session_id': sid, 'observation_id': prior['observation_id'],
                'handle': next(c['handle'] for c in prior['controls'] if c['name'] == 'Save'), **option})
            self.assertIsNone(r['observation_id'])
            self.assertNotIn('observation_status', r)
            self.assertNotIn('timings_ms', r)
            self.assertEqual(['/source', '/click'], self.semantic_requests())

    def semantic_requests(self):
        suffixes = ('/source', '/click', '/clear', '/value', '/actions', '/screenshot')
        return [suffix for _, path, _ in self.driver.requests
                for suffix in suffixes if path.endswith(suffix)]
