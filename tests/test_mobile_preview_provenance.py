"""Host-only synthetic timestamp provenance, not physical feedback."""
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from rdc.config import Settings
from rdc.engine import Engine
from tests.test_mobile_local_preview_feed import LocalPreviewTests
from tests.test_mobile_integration import CombinedAdapters

class ProvenanceTests(unittest.TestCase):
    def setUp(self):
        self.f = LocalPreviewTests()
        self.f.setUp()
        self.addCleanup(self.f.doCleanups)
        self.m = self.f.mobile
        self.sid = self.f.sid
        self.clock = 1796040000.0

    def delayed(self, obj, name, delay):
        original = getattr(obj, name)
        def wrapped(*args, **kwargs):
            frame = original(*args, **kwargs)
            self.clock += delay
            return frame
        return patch.object(obj, name, side_effect=wrapped)

    def check_display(self, frame):
        self.assertEqual('host_receive', frame['capture_time_source'])
        self.assertEqual(1796040000000, frame['captured_at_ms'])
        self.assertEqual('idle_display_only', frame['preview_frame_source'])
        self.assertIs(frame['action_correlated_feedback'], False)
        self.assertEqual(1, self.f.capture_count())

    def test_mobile_delayed_display(self):
        with patch('rdc.mobile.time.time', side_effect=lambda: self.clock):
            with self.delayed(self.m, 'snapshot', .301):
                frame = self.m.preview_snapshot(self.sid)
        self.check_display(frame)

    def test_adapter_delayed_display(self):
        with patch('rdc.mobile.time.time', side_effect=lambda: self.clock):
            with self.delayed(self.m, 'preview_snapshot', 1):
                frame = self.f.adapters.snapshot(self.sid)
        self.check_display(frame)

    def test_engine_preserves_capture_not_delivery(self):
        fixture = self.f
        class Adapter(CombinedAdapters):
            def snapshot(self, session_id=None):
                return fixture.adapters.snapshot(session_id)
        with tempfile.TemporaryDirectory() as tmp:
            base=Path(tmp)
            with patch('rdc.adapters.Adapters', Adapter):
                engine=Engine(Settings(state_dir=base/'state',roots=[base]))
            try:
                with patch('rdc.mobile.time.time', side_effect=lambda: self.clock):
                    with self.delayed(engine.adapters, 'snapshot', 1):
                        frame=engine.call('rdc_preview_frame',{'session_id':self.sid})
                self.assertTrue(frame['ok'], frame.get('error'))
                self.check_display(frame)
                self.assertEqual(1796040000.0, frame['captured_at'])
                self.assertEqual(1796040001.0, frame['delivered_at'])
            finally:
                engine.close()
