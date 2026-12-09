"""Verify the two shipped Android build 5 candidates without installing either."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shlex
import subprocess
import zipfile

RELEASE = Path(__file__).resolve().parents[1] / "native-mobile/installers/android-build-5"
CERT = "TOC-Ministries-Android.der"
SIGNER = "8dcb7e45c95e20b2f124e31fdb0188de48bee6b18dd8905ac24d9c54b339682e"
VARIANTS = {
    "rust": ("RDC-Mobile-Android-5.apk", ["arm64-v8a", "x86_64"]),
    "java": ("RDC-Mobile-Android-5-java.apk", []),
}
BUILD = {
    "schema_version": 1, "package": "org.tocministries.rdc.mobile",
    "version_code": 5, "version_name": "0.1.4", "min_api": 26, "target_api": 36,
    "signing_certificate_sha256": SIGNER,
}


class VerificationError(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise VerificationError(message)


def tool_output(tools, name, *args):
    try:
        return subprocess.run(
            [tools / name, *args], check=True, capture_output=True,
            text=True, encoding="utf-8", timeout=60,
        ).stdout
    except (OSError, subprocess.SubprocessError) as exc:
        raise VerificationError(f"{name} failed for {args[-1]} ({exc})") from exc


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def check_apk(tools, apk, abis):
    report = tool_output(tools, "apksigner", "verify", "--print-certs", apk)
    signers = re.findall(r"^Signer #\d+ certificate SHA-256 digest: (\S+)$", report, re.M)
    require([s.lower() for s in signers] == [SIGNER], f"{apk.name} signer mismatch")
    tool_output(tools, "zipalign", "-c", "-P", "16", "4", apk)
    info = tool_output(tools, "aapt", "dump", "badging", apk)
    packages = re.findall(r"^package: (.+)$", info, re.M)
    require(len(packages) == 1, f"{apk.name} missing or ambiguous package")
    fields = dict(re.findall(r"(\w+)='([^']*)'", packages[0]))
    for field, key in (("name", "package"), ("versionCode", "version_code"),
                       ("versionName", "version_name")):
        require(fields.get(field) == str(BUILD[key]), f"{apk.name} wrong {field}")
    for field, key in (("sdkVersion", "min_api"), ("targetSdkVersion", "target_api")):
        require(info.splitlines().count(f"{field}:'{BUILD[key]}'") == 1,
                f"{apk.name} wrong {field}")
    require("application-debuggable" not in info.splitlines(), f"{apk.name} debuggable")
    native = re.findall(r"^native-code:(.*)$", info, re.M)
    require(sorted(shlex.split(" ".join(native))) == sorted(abis), f"{apk.name} wrong ABI")
    with zipfile.ZipFile(apk) as archive:
        libs = sorted(n for n in archive.namelist() if n.startswith("lib/") and n.endswith(".so"))
    require(libs == sorted(f"lib/{abi}/librdc_mobile_status_jni.so" for abi in abis),
            f"{apk.name} wrong native libraries")


def unique_fields(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "Duplicate JSON field")
    return result


def verify(directory, tools):
    try:
        manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"),
                              object_pairs_hook=unique_fields)
        require(all(manifest[k] == v and type(manifest[k]) is type(v)
                    for k, v in BUILD.items()), "Unexpected build metadata")
        packages = manifest["packages"]
        require(isinstance(packages, list) and len(packages) == len(VARIANTS)
                and {p["variant"] for p in packages} == set(VARIANTS), "Expected both variants")
        require({p.name for p in directory.glob("*.apk")} == {v[0] for v in VARIANTS.values()},
                "Unexpected APK set")
        require(digest(directory / CERT) == SIGNER, "Wrong public certificate")
        sums = [f"{SIGNER}  {CERT}"]
        for entry in packages:
            name, abis = VARIANTS[entry["variant"]]
            apk = directory / name
            require(entry["file"] == name and entry["abis"] == abis, f"Wrong variant for {name}")
            sha = digest(apk)
            require(entry["bytes"] == apk.stat().st_size and entry["sha256"] == sha,
                    f"Length or digest mismatch for {name}")
            sums.append(f"{sha}  {name}")
        actual = (directory / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
        require(sorted(actual) == sorted(sums), "SHA256SUMS mismatch")
        for name, abis in VARIANTS.values():
            check_apk(tools, directory / name, abis)
    except VerificationError:
        raise
    except (OSError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as exc:
        raise VerificationError(f"Invalid release inputs ({exc})") from exc


def verify_staged(directory, staged):
    """Compare only the Android portion of a mixed release to verified source files."""
    apks = {name for name, _ in VARIANTS.values()}
    expected = apks | {CERT, "manifest.json"}
    try:
        require({p.name for p in staged.glob("*.apk")} == apks, "Unexpected staged APK set")
        rows = (staged / "SHA256SUMS").read_text(encoding="utf-8").splitlines()
        seen = set()
        for row in rows:
            match = re.fullmatch(r"([0-9a-f]{64})  ([^/]+)", row)
            require(match is not None, "Malformed staged checksum row")
            sha, name = match.groups()
            if name not in expected:
                require(not name.endswith(".apk"), "Unexpected staged APK checksum")
                continue
            require(name not in seen, f"Duplicate staged checksum for {name}")
            seen.add(name)
            require(digest(directory / name) == sha == digest(staged / name),
                    f"Staged file or checksum differs for {name}")
        require(seen == expected, "Missing staged Android checksum")
    except (OSError, UnicodeError) as exc:
        raise VerificationError(f"Cannot read staged Android files ({exc})") from exc


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tools", type=Path, help="Android SDK Build Tools 36.0.0 directory")
    parser.add_argument("--directory", type=Path, default=RELEASE)
    parser.add_argument("--release-assets", type=Path,
                        help="also compare the Android files and checksums in a mixed release")
    args = parser.parse_args()
    try:
        verify(args.directory.resolve(), args.tools.resolve())
        if args.release_assets:
            verify_staged(args.directory.resolve(), args.release_assets.resolve())
            print("Staged Android downloads match the verified files and release checksums.")
    except VerificationError as error:
        parser.exit(1, f"Android verification failed: {error}\n")
    print("Verified both TOC Android build 5 packages, signatures, metadata, libraries and alignment.")
