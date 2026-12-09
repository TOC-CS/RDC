"""Synthetic engine-boundary corruption; no device or physical evidence."""
import json
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch
from rdc.config import Settings
from rdc.engine import Engine
from tests.test_mobile_local_preview_feed import LocalPreviewTests
from tests.test_mobile_integration import CombinedAdapters

class MetadataTests(unittest.TestCase):
    def check(self, mode, mutate, valid, expected_source=None, *, rejected=False, delivery_clock=None):
        fixture = LocalPreviewTests()
        fixture.setUp()
        self.addCleanup(fixture.doCleanups)
        calls = []
        armed = [False]
        real_time = time.time
        def clock():
            return delivery_clock if armed[0] else real_time()
        class Adapter(CombinedAdapters):
            def snapshot(self, session_id=None):
                calls.append(session_id)
                result = mutate(fixture.adapters.snapshot(session_id))
                armed[0] = True
                return result
        with tempfile.TemporaryDirectory() as temp:
            base = Path(temp)
            with patch('rdc.adapters.Adapters', Adapter):
                engine = Engine(Settings(state_dir=base/'state', roots=[base]))
            try:
                results = []
                def read():
                    try:
                        if delivery_clock is None:
                            results.append(engine.call('rdc_preview_frame', {'session_id':fixture.sid}))
                        else:
                            with patch('rdc.engine.time.time', side_effect=clock):
                                results.append(engine.call('rdc_preview_frame', {'session_id':fixture.sid}))
                    finally:
                        armed[0] = False
                if mode == 'owned':
                    def decide(frame):
                        read()
                        return None
                    fixture.run_preview_contract(decide)
                else:
                    read()
                result = results[0]
                self.assertEqual(1, fixture.capture_count())
                self.assertEqual([fixture.sid], calls)
                json.dumps(result, allow_nan=False)
                if rejected:
                    self.assertFalse(result['ok'], result)
                    self.assertNotIn('data', result)
                    return
                self.assertTrue(result['ok'], result)
                self.assertIsNone(result['observation_id'])
                self.assertIs(result['visual_gesture_available'], False)
                self.assertTrue(result['data'])
                if valid:
                    self.assertEqual(expected_source, result['preview_frame_source'])
                    self.assertEqual(result['captured_at_ms']/1000, result['captured_at'])
                else:
                    self.assertIsNone(result['captured_at'])
                    self.assertIsNone(result['captured_at_ms'])
                    self.assertEqual('unknown', result['capture_time_source'])
                    self.assertEqual('unknown', result['preview_frame_source'])
                    self.assertIs(result['preview_only'], True)
                self.assertIs(result['action_correlated_feedback'], False)
            finally:
                engine.close()

    def test_valid_idle(self):
        self.check('idle', lambda x:x, True, 'idle_display_only')

    def test_valid_owned(self):
        self.check('owned', lambda x:x, True, 'local_control_verified')

    def test_invalid_source(self):
        for mode in ('idle','owned'):
            for value in (None,'unknown',True):
                with self.subTest(mode=mode,value=value):
                    self.check(mode, lambda x:x|{'preview_frame_source':value}, False)

    def test_invalid_owned_flag(self):
        for value in (None,False,1):
            with self.subTest(value=value):
                self.check('owned', lambda x:x|{'preview_only':value}, False)

    def test_invalid_idle_flag(self):
        self.check('idle', lambda x:x|{'preview_only':True}, False)

    def test_invalid_receipt(self):
        for mode in ('idle','owned'):
            for value in (None,True,0,-1,10**16+1,123.0,'123'):
                with self.subTest(mode=mode,value=value):
                    self.check(mode, lambda x:x|{'captured_at_ms':value}, False)

    def test_missing_receipt(self):
        for mode in ('idle','owned'):
            with self.subTest(mode=mode):
                self.check(mode, lambda x:{k:v for k,v in x.items() if k!='captured_at_ms'}, False)

    def test_invalid_time_source(self):
        for mode in ('idle','owned'):
            with self.subTest(mode=mode):
                self.check(mode, lambda x:x|{'capture_time_source':'device'}, False)

    def test_idle_false_correlation(self):
        self.check('idle', lambda x:x|{'action_correlated_feedback':True}, True, 'idle_display_only')

    def test_reject_foreign_or_missing_session(self):
        for mode in ('idle','owned'):
            for value in (None,'mobile-foreign'):
                with self.subTest(mode=mode,value=value):
                    self.check(mode, lambda x:x|{'session_id':value}, False, rejected=True)

    def test_future_host_receipt_is_unknown(self):
        for mode in ('idle','owned'):
            with self.subTest(mode=mode):
                self.check(mode, lambda x:x|{'captured_at_ms':10**15}, False)

    def test_preview_strips_injected_authority(self):
        for mode, source in (('idle','idle_display_only'),('owned','local_control_verified')):
            with self.subTest(mode=mode):
                self.check(mode, lambda x:x|{'observation_id':'injected','visual_gesture_available':True}, True, source)

    def test_nonfinite_delivery_clock_refuses_without_recapture(self):
        for mode in ('idle','owned'):
            for value in (float('nan'),float('inf'),float('-inf')):
                with self.subTest(mode=mode,value=value):
                    self.check(mode, lambda x:x, False, rejected=True, delivery_clock=value)

    def test_delivery_clock_rollback_preserves_unknown_provenance(self):
        for mode in ('idle','owned'):
            with self.subTest(mode=mode):
                self.check(mode, lambda x:x, False, delivery_clock=1.0)
