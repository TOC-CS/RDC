"""Owner-only configuration and byte-exact rollback for the desktop viewer."""
import hashlib
import io
import json
import os
from unittest.mock import patch
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
import tempfile
import unittest

from rdc.cli import main


@unittest.skipUnless(os.name == 'posix', 'requires POSIX owner file modes')
class DesktopPreviewSetupTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        host=patch("platform.mac_ver",return_value=("14.0",("","",""),"arm64"))
        host.start();self.addCleanup(host.stop)
        arch=patch("platform.machine",return_value="arm64")
        arch.start();self.addCleanup(arch.stop)
        self.addCleanup(self.temp.cleanup)
        self.state = Path(self.temp.name).resolve()
        self.path = self.state / "config.json"
        data = {"state_dir": str(self.state), "roots": [str(self.state)], "webdriver_capabilities": {"testValue": "sensitive-fixture"}}
        self.original = json.dumps(data).encode()
        self.path.write_bytes(self.original)
        self.path.chmod(0o600)
        self.before = hashlib.sha256(self.original).hexdigest()

    def command(self, *args):
        output = io.StringIO()
        with patch("sys.platform", "darwin"), redirect_stdout(output), redirect_stderr(output):
            result = main(["desktop-preview-config", "--state-dir", str(self.state), *args])
        self.assertNotIn("sensitive-fixture", output.getvalue())
        return result, output.getvalue()

    def test_preview_enable_and_rollback_preserve_exact_private_configuration(self):
        code, message = self.command("status")
        self.assertEqual(code, 0, message)
        self.assertEqual(json.loads(message), {"enabled": False, "sha256": self.before})
        code, message = self.command("enable", "--expected-sha256", self.before)
        self.assertEqual(code, 0, message)
        after = json.loads(message)["sha256"]
        enabled = json.loads(self.path.read_bytes())
        self.assertIs(enabled.pop("desktop_preview_enabled"), True)
        self.assertEqual(enabled, json.loads(self.original))
        self.assertEqual(self.command("restore", "--expected-sha256", after, "--backup-sha256", self.before)[0], 0)
        self.assertEqual(self.path.read_bytes(), self.original)

    def test_plan_predicts_exact_after_hash_without_writes(self):
        before_files = set(self.state.iterdir())
        code, message = self.command("plan-enable", "--expected-sha256", self.before)
        self.assertEqual(code, 0, message)
        planned = json.loads(message)
        self.assertTrue(planned["enabled"])
        self.assertEqual(self.path.read_bytes(), self.original)
        self.assertEqual(set(self.state.iterdir()), before_files)
        code, message = self.command("enable", "--expected-sha256", self.before)
        self.assertEqual(code, 0, message)
        self.assertEqual(json.loads(message), planned)

    def test_enable_requires_matching_hash_and_will_not_overwrite_concurrent_edits(self):
        self.assertNotEqual(self.command("enable", "--expected-sha256", "f"*64)[0], 0)
        self.assertEqual(self.path.read_bytes(), self.original)
        code, message = self.command("enable", "--expected-sha256", self.before)
        self.assertEqual(code, 0, message)
        after = json.loads(message)["sha256"]
        modified = self.path.read_bytes() + b"\n"
        self.path.write_bytes(modified)
        self.assertNotEqual(self.command("restore", "--expected-sha256", after, "--backup-sha256", self.before)[0], 0)
        self.assertEqual(self.path.read_bytes(), modified)

    def test_legacy_macos_rejects_new_preview_opt_in_without_writes(self):
        from rdc.desktop_preview_setup import desktop_preview_config
        before_files=set(self.state.iterdir())
        with patch('sys.platform','darwin'), patch('platform.mac_ver',return_value=('12.7.6',('','',''),'x86_64')), patch('platform.machine',return_value='x86_64'):
            self.assertFalse(desktop_preview_config(self.state,'status')['enabled'])
            for action in ('plan-enable','enable'):
                with self.subTest(action=action), self.assertRaisesRegex(ValueError,'macOS 14'):
                    desktop_preview_config(self.state,action,self.before)
        self.assertEqual(self.path.read_bytes(),self.original)
        self.assertEqual(set(self.state.iterdir()),before_files)

    def test_legacy_macos_preserves_status_and_exact_restore(self):
        from rdc.desktop_preview_setup import desktop_preview_config
        with patch('sys.platform','darwin'), patch('platform.mac_ver',return_value=('14.0',('','',''),'x86_64')), patch('platform.machine',return_value='x86_64'):
            enabled=desktop_preview_config(self.state,'enable',self.before)
        with patch('sys.platform','darwin'), patch('platform.mac_ver',return_value=('12.7.6',('','',''),'x86_64')), patch('platform.machine',return_value='x86_64'):
            self.assertTrue(desktop_preview_config(self.state,'status')['enabled'])
            restored=desktop_preview_config(self.state,'restore',enabled['sha256'],self.before)
        self.assertFalse(restored['enabled'])
        self.assertEqual(self.path.read_bytes(),self.original)

    def test_config_symlink_and_foreign_transaction_are_refused(self):
        real = self.state / "other.json"
        self.path.rename(real)
        self.path.symlink_to(real)
        self.assertNotEqual(self.command("status")[0], 0)
        self.path.unlink()
        real.rename(self.path)
        self.assertNotEqual(self.command("restore", "--expected-sha256", self.before, "--backup-sha256", "e"*64)[0], 0)
        self.assertEqual(self.path.read_bytes(), self.original)
