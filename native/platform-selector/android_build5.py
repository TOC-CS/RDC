"""Offline selection for the reviewed RDC Mobile 0.1.4 release candidates.

The two APKs share the same Android package, version and signing certificate.
Readback can match the release but only an archive digest distinguishes variants.
"""
from mobile_package_transport import ABIS, require, sha

MANIFEST = "fa7fc604d43786f4491277d8f8554c2370672f91d24f9c7622101ea2b434cf99"
CERTIFICATE = "8dcb7e45c95e20b2f124e31fdb0188de48bee6b18dd8905ac24d9c54b339682e"
NATIVE = ("arm64-v8a", "x86_64")
# Review these values together with the exact manifest when adding a new build.
PACKAGES = {
    "rust": ("RDC-Mobile-Android-5.apk", 2040335,
             "0523ac9845ba7fb8dbfbbe8429daa6a99dcf32ed5fe7c305edf45cbe960ad619"),
    "java": ("RDC-Mobile-Android-5-java.apk", 53556,
             "e8d048d71d8230736fd16cd7ffbe59805fe687a781a8e6647f7efce7ffa9aab4"),
}


def matches_release(package, version_code, version_name, signer_sha256):
    """Compare independently observed metadata. This does not query a device."""
    return (package == "org.tocministries.rdc.mobile"
            and type(version_code) is int and version_code == 5
            and version_name == "0.1.4" and signer_sha256 == CERTIFICATE)


def _variants(arch):
    require(type(arch) is str and arch in ABIS.values(), "unsupported Android ABI")
    return ("rust", "java") if arch in NATIVE else ("java",)


def _target(arch, variant):
    return {"profile": "mobile-existing-companion", "platform": "android",
            "arch": arch, "variant": "build5_" + variant}


def request(arch, api, variant=None):
    """Build the existing unified request from a known device ABI and API level."""
    require(type(api) is int and 26 <= api <= 999, "Android API 26 or later required")
    choices = _variants(arch)
    if variant is None:
        variant = choices[0]
    require(variant in choices, "unsupported build 5 variant for this ABI")
    return {"kind": "mobile_tv", **_target(arch, variant)}


def _rows():
    for arch in ABIS.values():
        for variant in _variants(arch):
            name, size, digest = PACKAGES[variant]
            yield {**_target(arch, variant), "format": "apk", "name": name,
                   "bytes": size, "sha256": digest, "receipt_sha256": MANIFEST}


def entries(raw_manifest_bytes):
    """Admit only the reviewed release manifest, including its original formatting."""
    require(type(raw_manifest_bytes) is bytes and len(raw_manifest_bytes) <= 65536
            and sha(raw_manifest_bytes) == MANIFEST, "build 5 manifest differs")
    return list(_rows())


def reviewed_entry(row):
    """The generic selector must also reject relabelled files and changed pins."""
    return row in _rows()
