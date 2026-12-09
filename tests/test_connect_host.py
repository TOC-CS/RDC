import platform
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

from rdc.config import Settings
from rdc.engine import Engine

GOOD = dict(protocol=1, profile_schema=1, metadata_valid=True)


class ConnectHost(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.engine = Engine(Settings(root / "state", [root], browser_backend="disabled"))
        self.addCleanup(self.engine.close)
        self.profile = Mock(return_value=GOOD.copy())
        modules = patch.dict(sys.modules, {"rdc.connect_native": SimpleNamespace(profile=self.profile)})
        modules.start()
        self.addCleanup(modules.stop)

    def call(self, **args):
        return self.engine.call("rdc_system_status", args)

    def test_default_and_false_skip_native(self):
        for args in ({}, {"include_connect_profile": False}):
            result = self.call(**args)
            self.assertTrue(result["ok"])
            self.assertNotIn("connect_profile", result)
        self.profile.assert_not_called()

    def test_explicit_local_metadata(self):
        result = self.call(include_connect_profile=True)
        self.assertEqual(result["connect_profile"], dict(GOOD, scope="local_metadata_only"))
        self.profile.assert_called_once_with(platform.system(), platform.release(), platform.machine(), "desktop")

    def test_invalid_requests_never_invoke(self):
        for args in ({"include_connect_profile": 1}, {"include_connect_profile": True, "path": "other"}):
            self.assertEqual(self.call(**args)["error"]["code"], "invalid_arguments")
        self.profile.assert_not_called()

    def test_invalid_or_extended_reply_fails_closed(self):
        for value in (None, [], {}, dict(GOOD, protocol=True), dict(GOOD, protocol=2),
                      dict(GOOD, metadata_valid=1), dict(GOOD, profile_schema=1.0),
                      dict(GOOD, authorized=True)):
            self.profile.return_value = value
            self.assertEqual(self.call(include_connect_profile=True)["error"]["code"], "connect_profile_invalid")

    def test_unavailable_is_bounded_and_recovers(self):
        for error in (RuntimeError("private detail"), subprocess.TimeoutExpired("private detail", 5),
                      ValueError("private detail"), OSError("private detail"), KeyError("private detail")):
            self.profile.side_effect = error
            result = self.call(include_connect_profile=True)
            self.assertEqual(result["error"]["code"], "connect_profile_unavailable")
            self.assertNotIn("private detail", str(result))
        self.profile.side_effect = None
        self.assertTrue(self.call(include_connect_profile=True)["ok"])

    def test_overlap_refused_without_second_launch(self):
        def nested(*args):
            self.assertEqual(self.call(include_connect_profile=True)["error"]["code"], "connect_profile_busy")
            return GOOD
        self.profile.side_effect = nested
        self.assertTrue(self.call(include_connect_profile=True)["ok"])
        self.assertEqual(self.profile.call_count, 1)
