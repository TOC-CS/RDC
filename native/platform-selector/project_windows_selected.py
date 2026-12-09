"""Central selected-only Windows development projection. Never executes payloads."""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
import zipfile

import windows_offline_qa as qa

SCOPE = "windows_x64_selected_runtime_development_candidate"
DESCRIPTOR_SCOPE = "windows_x64_selected_archive_development_review"
DOMAIN = b"RDC-WINDOWS-SELECTED-ARCHIVE-V1\x00"
REVISION = "e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3"
PROBE = "payload/windows_host_probe.py"
README = (
    "RDC Windows x64 selected offline runtime development package.\n"
    "Standard CPython 3.14.10 and exact core+v2 dependency lock only.\n"
    "Native Windows execution, publisher trust and installation remain unqualified.\n"
    "Independently authenticate the signed delivery descriptor and complete archive\n"
    "before any interpreter execution. Use a reviewed native staging procedure.\n"
    "No catalog, alternate release, engineering evidence or other platform.\n"
).encode()
HEX = re.compile(r"[0-9a-f]{64}")
WHEEL = re.compile(r"payload/files/[A-Za-z0-9][A-Za-z0-9_.-]{0,154}\.whl")


def sha(data):
    return hashlib.sha256(data).hexdigest()


def canonical(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False) + "\n").encode()


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_inventory(entries):
    names = set(entries)
    wheels = {n for n in names if WHEEL.fullmatch(n)}
    required = {qa.RUNTIME_NAME, qa.LOCK_NAME, PROBE, "README.txt"}
    require(len(wheels) == 32 and names == required | wheels,
            "exact selected Windows payload inventory required")
    require(all(qa.safe_member(n) and 0 < len(d) <= qa.MAX_ARCHIVE for n, d in entries.items()),
            "invalid selected payload")
    require(sum(map(len, entries.values())) <= qa.MAX_ARCHIVE, "selected payload exceeds bound")


def manifest_for(entries):
    check_inventory(entries)
    return {"schema": 1, "scope": SCOPE, "os": "windows", "arch": "x86_64",
            "python": [3, 14, 10], "feature_scope": "core+v2", "bootstrap_pip": "26.2.2",
            "runtime_source_revision": REVISION, "source_archive_sha256": qa.ARCHIVE_SHA,
            "source_manifest_sha256": qa.MANIFEST_SHA,
            "exact_observed_windows_host": None, "native_execution_verified": False,
            "publisher_identity_verified": False, "production_release_qualified": False,
            "install_authorized": False,
            "members": {n: {"bytes": len(d), "sha256": sha(d)} for n, d in sorted(entries.items())}}


def descriptor_for(raw, manifest):
    return {"schema": 1, "scope": DESCRIPTOR_SCOPE, "os": "windows", "arch": "x86_64",
            "python": [3, 14, 10], "runtime_source_revision": REVISION,
            "archive_sha256": sha(raw), "archive_bytes": len(raw),
            "manifest_sha256": sha(manifest), "source_archive_sha256": qa.ARCHIVE_SHA,
            "source_manifest_sha256": qa.MANIFEST_SHA, "archive_members": 37,
            "locked_distributions": 32, "runtime_members": 2208,
            "native_execution_verified": False, "publisher_identity_verified": False,
            "production_release_qualified": False, "install_authorized": False}


def encode_zip(entries):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
        for name, data in sorted(entries.items()):
            qa.safe_member(name)
            info = zipfile.ZipInfo(name, date_time=(2026, 12, 7, 0, 0, 0))
            info.create_system = 3
            info.external_attr = (stat.S_IFREG | 0o600) << 16
            info.compress_type = zipfile.ZIP_DEFLATED
            archive.writestr(info, data, compresslevel=6)
    raw = out.getvalue()
    require(len(raw) <= qa.MAX_ARCHIVE, "selected archive exceeds bound")
    return raw


def project(source):
    # The original reviewed source archive and inner runtime/lock pins are
    # enforced by the unchanged historical QA reader.
    entries, runtime, locked = qa.review_payload(source)
    require(len(runtime) == 2208 and len(locked) == 32, "source runtime closure differs")
    chosen = {n: d for n, d in entries.items()
              if n.startswith("payload/files/") or n in (qa.RUNTIME_NAME, PROBE)}
    chosen["README.txt"] = README
    manifest = canonical(manifest_for(chosen))
    raw = encode_zip({**chosen, "manifest.json": manifest})
    return raw, descriptor_for(raw, manifest)


def review_projected(raw, descriptor):
    """Portable container/inner-lock review, not signature or Windows execution."""
    require(type(descriptor) is dict and type(raw) is bytes and 0 < len(raw) <= qa.MAX_ARCHIVE,
            "invalid selected archive input")
    require(type(descriptor.get("archive_bytes")) is int
            and descriptor["archive_bytes"] == len(raw)
            and type(descriptor.get("archive_sha256")) is str
            and descriptor["archive_sha256"] == sha(raw), "selected archive pin mismatch")
    entries = qa.zip_inventory(raw, max_entries=37, max_total=qa.MAX_ARCHIVE)
    require(len(entries) == 37 and "manifest.json" in entries, "selected archive member count")
    manifest = entries["manifest.json"]
    require(canonical(descriptor) == canonical(descriptor_for(raw, manifest)),
            "selected descriptor differs")
    chosen = {n: d for n, d in entries.items() if n != "manifest.json"}
    require(manifest == canonical(manifest_for(chosen)), "exact selected manifest differs")
    require(chosen["README.txt"] == README and sha(chosen[PROBE]) == qa.PROBE_SHA
            and sha(chosen[qa.RUNTIME_NAME]) == qa.RUNTIME_SHA, "reviewed helper/runtime differs")
    runtime = qa.zip_inventory(chosen[qa.RUNTIME_NAME])
    require(len(runtime) == 2208 and {"python.exe", "python314.dll", "LICENSE.txt",
            "Lib/ensurepip/_bundled/pip-26.2.2-py3-none-any.whl"} <= set(runtime), "runtime inventory")
    wheels = {n.removeprefix("payload/files/"): d for n, d in chosen.items() if WHEEL.fullmatch(n)}
    locked = qa.parse_lock(chosen[qa.LOCK_NAME], wheels)
    require(len(locked) == 32 and
            sha(runtime["Lib/ensurepip/_bundled/pip-26.2.2-py3-none-any.whl"]) == locked["pip"]["sha256"],
            "selected lock/bootstrap mismatch")
    return entries, runtime, locked


def publish_new(destination, data):
    """Exclusive complete publication on a stable owner-controlled filesystem."""
    require(destination.is_absolute() and ".." not in destination.parts, "absolute local output required")
    for parent in destination.parents:
        require(stat.S_ISDIR(parent.lstat().st_mode), "nonlocal or symlink parent")
    require(type(data) is bytes and 0 < len(data) <= qa.MAX_ARCHIVE, "output bound")
    fd, temp = tempfile.mkstemp(prefix=".windows-projection-", dir=destination.parent)
    try:
        with os.fdopen(fd, "wb") as out:
            out.write(data)
            out.flush()
            os.fsync(out.fileno())
        os.link(temp, destination)
        os.unlink(temp)
        fd = os.open(destination.parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
        try:
            os.fsync(fd)
        finally:
            os.close(fd)
    finally:
        if os.path.lexists(temp):
            os.unlink(temp)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--descriptor", type=Path, required=True)
    args = parser.parse_args()
    try:
        require(args.output != args.descriptor and not os.path.lexists(args.output)
                and not os.path.lexists(args.descriptor), "new separate outputs required")
        raw, descriptor = project(args.source)
        review_projected(raw, descriptor)
        publish_new(args.output, raw)
        publish_new(args.descriptor, canonical(descriptor))
    except (ValueError, OSError, KeyError, TypeError, RecursionError) as exc:
        print("Windows projection rejected: " + str(exc), file=sys.stderr)
        return 2
    print(json.dumps(descriptor, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
