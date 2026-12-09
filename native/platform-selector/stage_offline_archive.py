"""Verify pinned offline archives and explicitly stage private development fixtures.

Use with the reviewed sibling validator and stager, not as a production
installer. Archive bytes are never extracted using tarfile.extract/extractall.
All admission checks precede filesystem changes. Failed fixture intake is
retained for diagnosis and cannot be automatically reentered.
"""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys
import tarfile

from offline_bundle import validate_bundle
from stage_offline_runtime import actual_host, directory, read_regular

MAX_ARCHIVE = 64 * 1024 * 1024
MAX_EXPANDED = 128 * 1024 * 1024
MAX_MEMBERS = 132
HEX64 = re.compile(r"[0-9a-f]{64}")
FIXTURE = re.compile(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}")
PAYLOAD_NAME = re.compile(r"bundle/files/[A-Za-z0-9][A-Za-z0-9_.-]{0,159}")
WRAPPERS = {
    "bundle/offline_bundle.py": "7ff0142a192c9754aa9730209a3b8bdddadcceb205952c9cc471db4226c95718",
    "bundle/stage_offline_runtime.py": "061c87055a7070a5a684931a22d20517b72144449083973f7606891aec3112ec",
}
ROOT_FILES = {"bundle/manifest.json", "bundle/README.txt", *WRAPPERS}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def verify_archive_bytes(raw, archive_pin, manifest_pin, release_id, host=None):
    """Return exact verified member bytes and the existing validator's selection.

    Without a supplied host this is a declared-host inspection only. The native
    staging entry point supplies an independently observed host instead.
    """
    require(type(raw) is bytes and 0 < len(raw) <= MAX_ARCHIVE, "archive outside intake bounds")
    require(type(archive_pin) is str and HEX64.fullmatch(archive_pin) and sha(raw) == archive_pin,
            "independent archive digest mismatch")
    require(type(manifest_pin) is str and HEX64.fullmatch(manifest_pin), "invalid manifest digest")
    entries = {}
    folded = set()
    try:
        with gzip.GzipFile(fileobj=io.BytesIO(raw), mode="rb") as compressed:
            expanded = compressed.read(MAX_EXPANDED + 1)
        require(len(expanded) <= MAX_EXPANDED, "expanded archive outside intake bounds")
        with tarfile.open(fileobj=io.BytesIO(expanded), mode="r:") as archive:
            for member in archive:
                name = member.name
                require(len(entries) < MAX_MEMBERS, "too many archive members")
                # The previously qualified Linux archive needs PAX path
                # metadata for a wheel name longer than the tar name field.
                # Permit only that exact long effective name; no ownership,
                # size, sparse-file or other metadata overrides are accepted.
                pax = member.pax_headers
                long_path_only = (len(name.encode("ascii", errors="replace")) > 100
                                  and pax == {"path": name})
                require(member.type in (tarfile.REGTYPE, tarfile.AREGTYPE)
                        and (not pax or long_path_only) and member.sparse is None,
                        "only ordinary tar files with reviewed path metadata are accepted")
                require(name in ROOT_FILES or PAYLOAD_NAME.fullmatch(name),
                        "unapproved archive member path")
                require(name.casefold() not in folded and 0 < member.size <= MAX_EXPANDED,
                        "duplicate or invalid archive member")
                stream = archive.extractfile(member)
                require(stream is not None, "missing archive member bytes")
                with stream:
                    data = stream.read(member.size + 1)
                require(len(data) == member.size, "truncated archive member")
                entries[name] = data
                folded.add(name.casefold())
    except (OSError, EOFError, tarfile.TarError, UnicodeError) as exc:
        raise ValueError("invalid offline tar.gz") from exc
    require(ROOT_FILES <= set(entries), "missing bundle metadata")
    manifest_bytes = entries["bundle/manifest.json"]
    require(len(manifest_bytes) <= 524288 and sha(manifest_bytes) == manifest_pin,
            "independent manifest digest mismatch")
    for name, digest in WRAPPERS.items():
        require(sha(entries[name]) == digest, "unreviewed archive wrapper")
    try:
        manifest = json.loads(manifest_bytes)
        require(type(manifest) is dict, "invalid manifest object")
        selected = validate_bundle(manifest_bytes, manifest_pin, release_id,
                                   manifest.get("host") if host is None else host)
    except (ValueError, UnicodeError, RecursionError) as exc:
        raise ValueError("invalid archive manifest or selected host") from exc
    specs = {row["name"]: row for row in manifest["files"]}
    require(set(entries) == ROOT_FILES | {"bundle/files/"+name for name in specs},
            "archive inventory differs from manifest")
    for name, spec in specs.items():
        data = entries["bundle/files/"+name]
        require(len(data) == spec["bytes"] and sha(data) == spec["sha256"],
                "archive payload digest mismatch: "+name)
    return entries, selected


def review_result(entries, selected, archive_pin, native_host_verified):
    return {
        "scope": "offline_archive_intake_development_only",
        "archive_sha256": archive_pin,
        "manifest_sha256": selected["manifest_sha256"],
        "archive_members_verified": len(entries),
        "payload_files_verified": len(entries)-len(ROOT_FILES),
        "host": selected["host"],
        "release": selected["release"],
        "native_host_verified": native_host_verified,
        "stage_completed": False,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
        "service_activated": False,
    }


def stage_archive(archive, archive_pin, manifest_pin, release_id, fixture_root):
    require(sys.platform in ("darwin", "linux") and os.getuid() != 0,
            "unprivileged macOS or Linux fixture required")
    directory(fixture_root)
    root_info = fixture_root.lstat()
    require(FIXTURE.fullmatch(fixture_root.name) and root_info.st_uid == os.getuid()
            and not root_info.st_mode & 0o077, "owner-private fixture root required")
    raw = read_regular(archive, MAX_ARCHIVE)
    entries, selected = verify_archive_bytes(raw, archive_pin, manifest_pin, release_id, actual_host())
    release = selected["release"]["id"]
    destination = fixture_root/release
    intake = fixture_root/("archive-input-"+release)
    require(not os.path.lexists(destination) and not os.path.lexists(intake),
            "new fixture release and intake directory required; preserve original state")
    require(shutil.disk_usage(fixture_root).free >= 1024**3, "insufficient private fixture disk space")

    # Write only previously verified bytes at known relative names. No archive
    # path or archive permissions are applied through generic extraction.
    intake.mkdir(mode=0o700)
    bundle = intake/"bundle"
    bundle.mkdir(mode=0o700)
    (bundle/"files").mkdir(mode=0o700)
    home = intake/"home"
    home.mkdir(mode=0o700)
    for name, data in entries.items():
        target = intake/name
        with target.open("xb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        require(read_regular(target, len(data)) == data, "intake copy differs from verified bytes")

    env = {"HOME": str(home), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
           "LC_ALL": "C", "LANG": "C", "PYTHONNOUSERSITE": "1",
           "PYTHONDONTWRITEBYTECODE": "1", "PIP_CONFIG_FILE": os.devnull,
           "PIP_NO_INDEX": "1", "PIP_DISABLE_PIP_VERSION_CHECK": "1"}
    command = [sys.executable, "-E", "-s", "-B", str(bundle/"stage_offline_runtime.py"),
               "--bundle", str(bundle), "--manifest-sha256", manifest_pin,
               "--release", release, "--destination", str(destination)]
    with (intake/"stage.log").open("xb") as log:
        result = subprocess.run(command, env=env, cwd=bundle, stdout=log,
                                stderr=subprocess.STDOUT, check=False, timeout=300)
    require(result.returncode == 0, "staging failed; preserve original intake and private log")
    receipt_path = destination/"stage-receipt.json"
    receipt_raw = read_regular(receipt_path, 524288)
    receipt = json.loads(receipt_raw)
    require(type(receipt) is dict and receipt.get("manifest_sha256") == manifest_pin
            and receipt.get("host") == selected["host"] and receipt.get("release") == selected["release"]
            and stat.S_IMODE(receipt_path.lstat().st_mode) == 0o600
            and receipt.get("exact_versions") is True and receipt.get("pip_check") is True
            and receipt.get("native_default_disabled") is True
            and receipt.get("service_activated") is False
            and receipt.get("publisher_identity_verified") is False
            and receipt.get("production_release_qualified") is False,
            "stage receipt does not match selected development release")
    outcome = review_result(entries, selected, archive_pin, True)
    outcome.update(stage_completed=True, stage_receipt_sha256=sha(receipt_raw),
                   runtime_package_count=receipt["runtime_package_count"],
                   feature_scope=receipt["feature_scope"])
    return outcome


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", required=True, type=Path)
    parser.add_argument("--archive-sha256", required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--release", required=True)
    parser.add_argument("--stage", action="store_true")
    parser.add_argument("--fixture-root", type=Path)
    args = parser.parse_args()
    try:
        require(args.stage == (args.fixture_root is not None),
                "--stage and --fixture-root must be supplied together")
        if args.stage:
            result = stage_archive(args.archive, args.archive_sha256, args.manifest_sha256,
                                   args.release, args.fixture_root)
        else:
            entries, selected = verify_archive_bytes(read_regular(args.archive, MAX_ARCHIVE),
                args.archive_sha256, args.manifest_sha256, args.release)
            result = review_result(entries, selected, args.archive_sha256, False)
    except (ValueError, OSError, subprocess.SubprocessError, UnicodeError, RecursionError) as exc:
        print("Offline archive intake rejected: "+str(exc), file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
