"""Require native signed selected-payload verification before private offline staging.

Development only. Independently authenticate the verifier, this launcher and
its existing sibling stager/validator, manifest pin and review key pin before
use. All inputs must be stable owner-controlled local files. No unsigned
fallback, installation authority, service activation or production trust.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import sys
import tempfile

from offline_bundle import validate_bundle
from stage_offline_runtime import actual_host, directory, read_regular, require, stage

HEX64 = re.compile(r"[0-9a-f]{64}")
FIXTURE = re.compile(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}")
MAX_VERIFIER = 8 * 1024 * 1024
MAX_JSON = 524288
RECEIPT_NAME = "signed-native-stage-receipt.json"


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def pin_ok(value):
    return type(value) is str and HEX64.fullmatch(value) is not None


def strict_json(raw):
    require(type(raw) is bytes and 0 < len(raw) <= MAX_JSON, "JSON size outside bounds")

    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, "duplicate JSON field")
            result[key] = value
        return result

    return json.loads(raw.decode("utf-8"), object_pairs_hook=unique,
                      parse_constant=lambda _: require(False, "invalid JSON constant"))


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def publish_receipt(destination, result):
    """Publish a complete owner-private receipt without replacing an original."""
    fd, temporary = tempfile.mkstemp(prefix=".signed-stage-", suffix=".tmp", dir=destination)
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "wb") as stream:
            fd = -1
            stream.write((json.dumps(result, indent=2, sort_keys=True) + "\n").encode())
            stream.flush()
            os.fsync(stream.fileno())
        os.link(temporary, destination / RECEIPT_NAME)
        os.unlink(temporary)
        dfd = os.open(destination, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
        try:
            os.fsync(dfd)
        finally:
            os.close(dfd)
    finally:
        if fd >= 0:
            os.close(fd)
        if os.path.lexists(temporary):
            os.unlink(temporary)


def stage_signed(*, bundle, manifest_pin, release_id, destination, verifier,
                 verifier_pin, signature, public_key, key_pin):
    require(sys.platform in ("darwin", "linux") and os.getuid() != 0,
            "unprivileged native macOS or Linux fixture required")
    directory(bundle)
    directory(bundle / "files")
    directory(destination.parent)
    root = destination.parent.lstat()
    require(destination.is_absolute() and ".." not in destination.parts
            and FIXTURE.fullmatch(destination.parent.name)
            and root.st_uid == os.getuid() and not root.st_mode & 0o077
            and destination.name == release_id and not os.path.lexists(destination),
            "new private fixture release required")
    require(all(pin_ok(pin) for pin in (manifest_pin, verifier_pin, key_pin)),
            "independent lowercase digest pins required")
    raw = read_regular(bundle / "manifest.json", MAX_JSON)
    host = actual_host()
    selected = validate_bundle(raw, manifest_pin, release_id, host)
    document = strict_json(raw)
    require(len(document["releases"]) == 1 and len(document["files"]) == len(selected["files"]),
            "one exact selected release required")
    count = len(selected["files"])
    total = sum(spec["bytes"] for spec in selected["files"])
    executable = read_regular(verifier, MAX_VERIFIER)
    sig = read_regular(signature, 64)
    key = read_regular(public_key, 32)
    require(0 < len(executable) <= MAX_VERIFIER and digest(executable) == verifier_pin
            and os.access(verifier, os.X_OK), "independent executable pin or mode mismatch")
    require(len(sig) == 64 and len(key) == 32 and digest(key) == key_pin,
            "independent review key or signature input mismatch")

    command = [str(verifier), "--manifest", str(bundle / "manifest.json"),
               "--manifest-sha256", manifest_pin, "--release", release_id,
               "--signature", str(signature), "--review-public-key", str(public_key),
               "--trusted-review-key-sha256", key_pin, "--expected-python",
               ".".join(str(n) for n in host["python"]),
               "--payload-directory", str(bundle / "files")]
    env = {"HOME": str(destination.parent), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
           "LC_ALL": "C", "LANG": "C"}
    review_run = subprocess.run(command, env=env, cwd=destination.parent,
                                stdin=subprocess.DEVNULL, capture_output=True,
                                check=False, timeout=30)
    require(review_run.returncode == 0 and review_run.stderr == b"",
            "native signed payload review rejected; staging not started")
    review = strict_json(review_run.stdout)
    expected = {"scope": "signed_selected_manifest_native_development_review",
                "host": host, "release": release_id, "manifest_sha256": manifest_pin,
                "trusted_key_sha256": key_pin, "signature_verified_under_pinned_key": True,
                "native_os_cpu_verified": True, "python_requirement_observed": False,
                "selected_payload_files": count, "selected_payload_bytes": total,
                "payload_inventory_verified": True, "verified_payload_files": count,
                "verified_payload_bytes": total, "publisher_identity_verified": False,
                "production_release_qualified": False, "install_authorized": False}
    require(canonical(review) == canonical(expected),
            "native signed payload report differs from exact selection")
    for path, original, limit in ((verifier, executable, MAX_VERIFIER),
                                  (bundle / "manifest.json", raw, MAX_JSON),
                                  (signature, sig, 64), (public_key, key, 32)):
        require(read_regular(path, limit) == original, "verified input changed")
    # The existing stager independently checks the actual Python host, exact
    # manifest, and every copied payload digest before offline pip invocation.
    receipt = stage(bundle, manifest_pin, release_id, destination)
    path = destination / "stage-receipt.json"
    receipt_raw = read_regular(path, MAX_JSON)
    require(stat.S_IMODE(path.lstat().st_mode) == 0o600
            and canonical(strict_json(receipt_raw)) == canonical(receipt)
            and receipt.get("scope") == "offline_runtime_development_candidate"
            and receipt.get("manifest_sha256") == manifest_pin
            and canonical(receipt.get("host")) == canonical(host)
            and canonical(receipt.get("release")) == canonical(selected["release"])
            and all(receipt.get(k) is True for k in ("exact_versions", "pip_check", "native_default_disabled"))
            and all(receipt.get(k) is False for k in ("publisher_identity_verified", "production_release_qualified", "service_activated")),
            "stage receipt differs from verified selection; preserve fixture for review")
    result = {"scope": "native_signed_offline_development_stage",
              "manifest_sha256": manifest_pin, "verifier_sha256": verifier_pin,
              "review_key_sha256": key_pin, "signature_sha256": digest(sig),
              "host": host, "release": selected["release"],
              "native_payload_review_verified": True, "verified_payload_files": count,
              "verified_payload_bytes": total, "native_review": review,
              "stage_receipt_sha256": digest(receipt_raw), "stage_completed": True,
              "publisher_identity_verified": False, "production_release_qualified": False,
              "install_authorized": False, "service_activated": False}
    publish_receipt(destination, result)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for field in ("bundle", "destination", "verifier", "signature", "public-key"):
        parser.add_argument("--" + field, type=Path, required=True)
    for field in ("manifest-sha256", "release", "verifier-sha256", "trusted-review-key-sha256"):
        parser.add_argument("--" + field, required=True)
    args = parser.parse_args()
    try:
        result = stage_signed(bundle=args.bundle, manifest_pin=args.manifest_sha256,
                              release_id=args.release, destination=args.destination,
                              verifier=args.verifier, verifier_pin=args.verifier_sha256,
                              signature=args.signature, public_key=args.public_key,
                              key_pin=args.trusted_review_key_sha256)
    except (ValueError, OSError, subprocess.SubprocessError, UnicodeError, RecursionError) as exc:
        print("Signed native development staging rejected: " + str(exc), file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
