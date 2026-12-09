import unittest

import android_build5


PACKAGE = "org.tocministries.rdc.mobile"
LAB_PACKAGE = "org.tocministries.rdc.mobilelab"
VERSION_NAME = "0.1.4"
SIGNER_SHA256 = (
    "8dcb7e45c95e20b2f124e31fdb0188de48bee6b18dd8905ac24d9c54b339682e"
)
DEFAULT_VARIANTS = {
    "arm64-v8a": "build5_rust",
    "x86_64": "build5_rust",
    "armeabi-v7a": "build5_java",
    "x86": "build5_java",
}


def selection(arch, variant):
    return {
        "kind": "mobile_tv",
        "profile": "mobile-existing-companion",
        "platform": "android",
        "arch": arch,
        "variant": variant,
    }


class RequestTests(unittest.TestCase):
    def test_defaults_and_api_boundaries(self):
        for arch, variant in DEFAULT_VARIANTS.items():
            for api in (26, 999):
                with self.subTest(arch=arch, api=api):
                    expected = selection(arch, variant)
                    self.assertEqual(android_build5.request(arch, api), expected)
                    self.assertEqual(
                        android_build5.request(arch, api, None), expected
                    )

    def test_explicit_variants(self):
        for arch in DEFAULT_VARIANTS:
            with self.subTest(arch=arch, variant="java"):
                self.assertEqual(
                    android_build5.request(arch, 26, "java"),
                    selection(arch, "build5_java"),
                )

        for arch in ("arm64-v8a", "x86_64"):
            with self.subTest(arch=arch, variant="rust"):
                self.assertEqual(
                    android_build5.request(arch, 999, "rust"),
                    selection(arch, "build5_rust"),
                )

    def test_invalid_requests_raise_value_error(self):
        calls = (
            ("arm64-v8a", 25),
            ("arm64-v8a", 1000),
            ("arm64-v8a", True),
            ("arm64-v8a", 26.0),
            ("arm64-v8a", "26"),
            ("arm64-v8a", None),
            ("riscv64", 26),
            ("arm64-v8a", 26, "kotlin"),
            ("arm64-v8a", 26, "Rust"),
            ("armeabi-v7a", 26, "rust"),
            ("x86", 26, "rust"),
        )
        for args in calls:
            with self.subTest(args=args), self.assertRaises(ValueError):
                android_build5.request(*args)


class ManifestTests(unittest.TestCase):
    def test_arbitrary_json_is_rejected(self):
        manifests = (
            b"null",
            b"[]",
            b"{}",
            b'{"version_code": 5}',
        )
        for raw in manifests:
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                android_build5.entries(raw)


class ReleaseMatchTests(unittest.TestCase):
    def test_exact_readback_matches(self):
        self.assertIs(
            android_build5.matches_release(
                PACKAGE, 5, VERSION_NAME, SIGNER_SHA256
            ),
            True,
        )

    def test_mismatched_readback_returns_false(self):
        cases = {
            "lab app": (LAB_PACKAGE, 5, VERSION_NAME, SIGNER_SHA256),
            "float version code": (PACKAGE, 5.0, VERSION_NAME, SIGNER_SHA256),
            "stale version code": (PACKAGE, 4, VERSION_NAME, SIGNER_SHA256),
            "stale version name": (PACKAGE, 5, "0.1.3", SIGNER_SHA256),
            "different signer": (PACKAGE, 5, VERSION_NAME, "00" * 32),
        }
        for name, args in cases.items():
            with self.subTest(name=name):
                self.assertIs(android_build5.matches_release(*args), False)


if __name__ == "__main__":
    unittest.main()
