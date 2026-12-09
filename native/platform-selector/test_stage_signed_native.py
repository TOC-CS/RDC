"""Signed native admission contract, using only isolated development fixtures."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import stage_signed_native as signed


def digest(data):
    return hashlib.sha256(data).hexdigest()


class SignedStageTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory(prefix="rdc-signed-stage-")
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.fixture = self.root / "rdc-runtime-fixture-signed-stage"
        self.fixture.mkdir(mode=0o700)
        self.bundle = self.root / "bundle"
        self.bundle.mkdir()
        (self.bundle / "files").mkdir()
        self.dest = self.fixture / "native"
        self.exe = self.root / "verifier"
        self.exe.write_bytes(b"synthetic pinned executable")
        self.exe.chmod(0o700)
        self.sig = self.root / "manifest.sig"
        self.sig.write_bytes(b"s" * 64)
        self.key = self.root / "review-public.bin"
        self.key.write_bytes(b"k" * 32)
        self.host = {"os": "macos", "arch": "arm64", "version": [26, 6, 2],
                     "python": [3, 14, 7]}
        names = ("rdc_agent_workspace-1.0-py3-none-any.whl", "runtime.lock")
        self.files = []
        for name, data in zip(names, (b"synthetic wheel", b"synthetic lock")):
            (self.bundle / "files" / name).write_bytes(data)
            self.files.append({"name": name, "bytes": len(data), "sha256": digest(data)})
        self.release = {"id": "native", "revision": "a" * 40, "wheel": names[0],
                        "lock": names[1], "files": list(names)}
        self.manifest = {"schema": 1, "scope": "offline_runtime_development_candidate",
                         "host": self.host, "files": self.files, "releases": [self.release],
                         "publisher_identity_verified": False, "production_release_qualified": False}
        self.raw = json.dumps(self.manifest).encode()
        (self.bundle / "manifest.json").write_bytes(self.raw)
        self.pin = digest(self.raw)
        self.key_pin = digest(self.key.read_bytes())
        total = sum(row["bytes"] for row in self.files)
        self.review = {"scope": "signed_selected_manifest_native_development_review",
                       "host": self.host, "release": "native", "manifest_sha256": self.pin,
                       "trusted_key_sha256": self.key_pin, "signature_verified_under_pinned_key": True,
                       "native_os_cpu_verified": True, "python_requirement_observed": False,
                       "selected_payload_files": 2, "selected_payload_bytes": total,
                       "payload_inventory_verified": True, "verified_payload_files": 2,
                       "verified_payload_bytes": total, "publisher_identity_verified": False,
                       "production_release_qualified": False, "install_authorized": False}
        self.receipt = {"scope": "offline_runtime_development_candidate", "host": self.host,
                        "release": self.release, "manifest_sha256": self.pin, "exact_versions": True,
                        "pip_check": True, "native_default_disabled": True,
                        "publisher_identity_verified": False, "production_release_qualified": False,
                        "service_activated": False}
        self.events = []

    def invoke(self, **overrides):
        opts = dict(bundle=self.bundle, manifest_pin=self.pin, release_id="native",
                    destination=self.dest, verifier=self.exe,
                    verifier_pin=digest(self.exe.read_bytes()), signature=self.sig,
                    public_key=self.key, key_pin=self.key_pin)
        opts.update(overrides)
        return signed.stage_signed(**opts)

    def native(self, *args, **kwargs):
        self.events.append("verify")
        self.assertFalse(self.dest.exists())
        self.assertIn("--payload-directory", args[0])
        self.assertEqual(args[0][-1], str(self.bundle / "files"))
        return subprocess.CompletedProcess(args[0], 0, json.dumps(self.review).encode(), b"")

    def stage(self, bundle, pin, release_id, destination):
        self.events.append("stage")
        self.assertEqual(self.events, ["verify", "stage"])
        self.assertEqual((bundle, pin, release_id, destination),
                         (self.bundle, self.pin, "native", self.dest))
        destination.mkdir(mode=0o700)
        f = destination / "stage-receipt.json"
        f.write_text(json.dumps(self.receipt))
        f.chmod(0o600)
        return self.receipt

    def run_mocked(self, **overrides):
        with patch.object(signed, "actual_host", return_value=self.host), \
             patch.object(signed, "stage", side_effect=self.stage) as stager, \
             patch.object(signed.subprocess, "run", side_effect=self.native) as native:
            return self.invoke(**overrides), stager.call_count, native.call_count

    def test_success_binds_native_review_and_stage_receipt(self):
        result, stages, reviews = self.run_mocked()
        self.assertEqual((stages, reviews), (1, 1))
        self.assertTrue(result["native_payload_review_verified"])
        self.assertTrue(result["stage_completed"])
        self.assertFalse(result["install_authorized"])
        self.assertFalse(result["service_activated"])
        f = self.dest / "signed-native-stage-receipt.json"
        self.assertEqual(json.loads(f.read_bytes()), result)
        self.assertEqual(f.stat().st_mode & 0o777, 0o600)
        self.assertEqual(result["stage_receipt_sha256"],
                         digest((self.dest / "stage-receipt.json").read_bytes()))

    def test_wrong_executable_pin_refuses_before_verifier_or_stage(self):
        with patch.object(signed, "actual_host", return_value=self.host), \
             patch.object(signed, "stage") as stager, patch.object(signed.subprocess, "run") as native:
            with self.assertRaises(ValueError):
                self.invoke(verifier_pin="0"*64)
            native.assert_not_called()
            stager.assert_not_called()
        self.assertFalse(self.dest.exists())

    def test_wrong_key_pin_refuses_before_verifier_or_stage(self):
        with patch.object(signed, "actual_host", return_value=self.host), \
             patch.object(signed, "stage") as stager, patch.object(signed.subprocess, "run") as native:
            with self.assertRaises(ValueError):
                self.invoke(key_pin="0"*64)
            native.assert_not_called()
            stager.assert_not_called()
        self.assertFalse(self.dest.exists())

    def test_native_failure_prevents_stage(self):
        with patch.object(signed, "actual_host", return_value=self.host), \
             patch.object(signed, "stage") as stager, \
             patch.object(signed.subprocess, "run", return_value=subprocess.CompletedProcess([],2,b"",b"rejected")):
            with self.assertRaises(ValueError):
                self.invoke()
            stager.assert_not_called()
        self.assertFalse(self.dest.exists())

    def test_metadata_only_or_forged_authority_or_wrong_types_refused(self):
        original = dict(self.review)
        for field, bad in (("payload_inventory_verified", None), ("verified_payload_files", True),
                           ("verified_payload_bytes", 1), ("native_os_cpu_verified", False),
                           ("install_authorized", True), ("python_requirement_observed", True),
                           ("manifest_sha256", "0"*64), ("trusted_key_sha256", "0"*64)):
            with self.subTest(field=field):
                self.review = dict(original)
                if bad is None:
                    del self.review[field]
                else:
                    self.review[field] = bad
                with self.assertRaises(ValueError):
                    self.run_mocked()
                self.assertFalse(self.dest.exists())
                self.events.clear()

    def test_multi_release_refused_before_native_review(self):
        self.manifest["releases"].append(dict(self.release, id="other"))
        raw = json.dumps(self.manifest).encode()
        (self.bundle / "manifest.json").write_bytes(raw)
        with patch.object(signed, "actual_host", return_value=self.host), \
             patch.object(signed, "stage") as stager, patch.object(signed.subprocess, "run") as native:
            with self.assertRaises(ValueError):
                self.invoke(manifest_pin=digest(raw))
            native.assert_not_called()
            stager.assert_not_called()
        self.assertFalse(self.dest.exists())

    def test_existing_destination_preserved_without_execution(self):
        self.dest.mkdir(mode=0o700)
        sentinel = self.dest / "original"
        sentinel.write_bytes(b"original")
        with patch.object(signed, "actual_host", return_value=self.host), \
             patch.object(signed, "stage") as stager, patch.object(signed.subprocess, "run") as native:
            with self.assertRaises(ValueError):
                self.invoke()
            native.assert_not_called()
            stager.assert_not_called()
        self.assertEqual(sentinel.read_bytes(), b"original")

    def test_invalid_stage_receipt_never_publishes_combined_success(self):
        self.receipt["service_activated"] = True
        with self.assertRaises(ValueError):
            self.run_mocked()
        self.assertTrue((self.dest / "stage-receipt.json").exists())
        self.assertFalse((self.dest / "signed-native-stage-receipt.json").exists())


if __name__ == "__main__":
    unittest.main()
