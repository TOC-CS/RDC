import hashlib
import json
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from scripts.verify_android_release import verify, VerificationError


FIXTURE_DIR = Path(__file__).resolve().parents[1] / "native-mobile/installers/android-build-5"


class VerifyAndroidReleaseTests(unittest.TestCase):
    def setUp(self):
        self._temporary_directory = tempfile.TemporaryDirectory()
        self.addCleanup(self._temporary_directory.cleanup)
        temp = Path(self._temporary_directory.name)
        self.release = temp / "android-build-5"
        self.tools = temp / "tools"
        self.tools.mkdir()
        self._restore_release()

        self.manifest = json.loads(
            (self.release / "manifest.json").read_text(encoding="utf-8")
        )
        self.signers = [self.manifest["signing_certificate_sha256"]]
        self.package = self.manifest["package"]
        self.version_code = str(self.manifest["version_code"])
        self.version_name = self.manifest["version_name"]
        self.min_api = str(self.manifest["min_api"])
        self.target_api = str(self.manifest["target_api"])
        self.rust_abis = list(
            next(
                package["abis"]
                for package in self.manifest["packages"]
                if package["variant"] == "rust"
            )
        )

    def _restore_release(self):
        if self.release.exists():
            shutil.rmtree(self.release)
        shutil.copytree(FIXTURE_DIR, self.release)

    def _fake_tool_output(self, tools, name, *args):
        if name == "zipalign":
            return ""
        if name == "apksigner":
            return "".join(
                f"Signer #{index} certificate SHA-256 digest: {digest}\n"
                for index, digest in enumerate(self.signers, start=1)
            )
        if name == "aapt":
            apk = Path(args[-1])
            lines = [
                f"package: name='{self.package}' versionCode='{self.version_code}' "
                f"versionName='{self.version_name}'",
                f"sdkVersion:'{self.min_api}'",
                f"targetSdkVersion:'{self.target_api}'",
            ]
            if not apk.stem.endswith("-java"):
                native_code = " ".join(f"'{abi}'" for abi in self.rust_abis)
                lines.append(f"native-code: {native_code}")
            return "\n".join(lines) + "\n"
        raise AssertionError(f"unexpected tool: {name}")

    def _verify(self):
        with mock.patch(
            "scripts.verify_android_release.tool_output",
            side_effect=self._fake_tool_output,
        ):
            return verify(self.release, self.tools)

    def test_real_build_5_fixture_passes(self):
        self.assertIsNone(self._verify())

    def test_wrong_or_multiple_signers_are_rejected(self):
        certificate = self.manifest["signing_certificate_sha256"]
        cases = (
            ("wrong", ["00" * 32]),
            ("multiple", [certificate, "11" * 32]),
        )
        for label, signers in cases:
            with self.subTest(signers=label):
                self.signers = signers
                with self.assertRaises(VerificationError):
                    self._verify()

    def test_package_and_version_mismatches_are_rejected(self):
        baseline = (self.package, self.version_code, self.version_name)
        cases = (
            ("package", "com.example.invalid"),
            ("version_code", "6"),
            ("version_name", "0.1.5"),
        )
        for field, value in cases:
            with self.subTest(field=field):
                self.package, self.version_code, self.version_name = baseline
                setattr(self, field, value)
                with self.assertRaises(VerificationError):
                    self._verify()

    def test_wrong_abis_are_rejected(self):
        cases = (
            ["arm64-v8a"],
            ["arm64-v8a", "x86_64", "armeabi-v7a"],
        )
        for abis in cases:
            with self.subTest(abis=abis):
                self.rust_abis = abis
                with self.assertRaises(VerificationError):
                    self._verify()

    def test_altered_archive_is_rejected(self):
        archive = self.release / self.manifest["packages"][0]["file"]
        with archive.open("ab") as stream:
            stream.write(b"tampered")
        with self.assertRaises(VerificationError):
            self._verify()

    def test_bad_checksum_file_is_rejected(self):
        checksum_file = self.release / "SHA256SUMS"
        original = checksum_file.read_text(encoding="utf-8")
        digest = self.manifest["packages"][0]["sha256"]
        self.assertIn(digest, original)
        checksum_file.write_text(
            original.replace(digest, "0" * 64, 1), encoding="utf-8"
        )
        with self.assertRaises(VerificationError):
            self._verify()

    def test_missing_variant_is_rejected(self):
        for variant in ("rust", "java"):
            with self.subTest(variant=variant):
                self._restore_release()
                manifest = json.loads(json.dumps(self.manifest))
                manifest["packages"] = [
                    p for p in manifest["packages"] if p["variant"] != variant
                ]
                (self.release / "manifest.json").write_text(json.dumps(manifest), encoding="utf-8")
                with self.assertRaises(VerificationError):
                    self._verify()

    def test_sdk_tool_failure_is_rejected(self):
        with mock.patch("scripts.verify_android_release.subprocess.run",
                        side_effect=OSError("SDK unavailable")):
            with self.assertRaisesRegex(VerificationError, "apksigner"):
                verify(self.release, self.tools)

    def test_extra_apk_is_rejected(self):
        (self.release / "unexpected.apk").touch()
        with self.assertRaises(VerificationError):
            self._verify()

    def test_wrong_public_certificate_is_rejected(self):
        (self.release / "TOC-Ministries-Android.der").write_bytes(b"wrong certificate")
        with self.assertRaises(VerificationError):
            self._verify()

    def test_staged_android_files_in_mixed_release(self):
        from scripts.verify_android_release import verify_staged

        staged = self.release.parent / "assets"
        shutil.copytree(self.release, staged)
        checksums = staged / "SHA256SUMS"
        manifest = staged / "manifest.json"
        sha = hashlib.sha256(manifest.read_bytes()).hexdigest()
        mixed = checksums.read_text() + f"{sha}  manifest.json\n" + "0" * 64 + "  other.whl\n"
        checksums.write_text(mixed)
        verify_staged(self.release, staged)
        checksums.write_text(mixed.replace(sha, "0" * 64))
        with self.assertRaises(VerificationError):
            verify_staged(self.release, staged)
        checksums.write_text(mixed + f"{sha}  manifest.json\n")
        with self.assertRaises(VerificationError):
            verify_staged(self.release, staged)
        checksums.write_text(mixed)
        manifest.write_bytes(b"{}")
        with self.assertRaises(VerificationError):
            verify_staged(self.release, staged)

    def test_sdk_mismatches_are_rejected(self):
        baseline = (self.min_api, self.target_api)
        cases = (("min_api", "25"), ("target_api", "35"))
        for field, value in cases:
            with self.subTest(field=field):
                self.min_api, self.target_api = baseline
                setattr(self, field, value)
                with self.assertRaises(VerificationError):
                    self._verify()


if __name__ == "__main__":
    unittest.main()
