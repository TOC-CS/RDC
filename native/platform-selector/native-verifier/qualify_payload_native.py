#!/usr/bin/env python3
"""Run local native selected-payload CLI QA using a fixed, pinned test fixture.

Inputs are stable, owner-controlled paths. Evidence retains exact output bytes in
the *_base64 fields; readable text replaces any invalid UTF-8 bytes.
"""

import argparse
import base64
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import sys
import time


WHEEL = "rdc-1.0-py3-none-any.whl"
LOCK = "runtime.lock"
PAYLOADS = {WHEEL: b"hello\n", LOCK: b"lock\n"}
DIGESTS = {
    WHEEL: "5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03",
    LOCK: "d8c9f2728aa278ebcd33ccedf3ad309a866870ad5fb93a03526b4b7655c9e911",
}
INPUT_LIMITS = {
    "manifest.json": 524288,
    "manifest.sig": 64,
    "review-public.bin": 32,
    "pins.json": 4096,
    "payload/" + WHEEL: 6,
    "payload/" + LOCK: 5,
}
PREFIX = "Native selected manifest review rejected: "
ADDED_FIELDS = {"payload_inventory_verified", "verified_payload_files", "verified_payload_bytes"}
TIMEOUT_SECONDS = 20


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def checked_directory(value):
    path = Path(value)
    require(path.is_absolute() and ".." not in path.parts, f"absolute non-traversing directory required: {path}")
    for ancestor in (path, *path.parents):
        require(stat.S_ISDIR(ancestor.lstat().st_mode), f"real directory without symlink ancestors required: {ancestor}")
    require(path == path.resolve(strict=True), f"canonical directory required: {path}")
    return path


def read_regular(path, limit):
    checked_directory(path.parent)
    before = path.lstat()
    require(stat.S_ISREG(before.st_mode) and 0 < before.st_size <= limit, f"invalid regular input file: {path}")
    with path.open("rb") as stream:
        data = stream.read(limit + 1)
    after = path.lstat()
    identity = lambda s: (s.st_dev, s.st_ino, s.st_mode, s.st_size, s.st_mtime_ns, s.st_ctime_ns)
    require(len(data) == before.st_size and identity(before) == identity(after), f"input changed during read: {path}")
    return data


def write_new(path, data):
    descriptor = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(descriptor, "wb") as stream:
        stream.write(data)


def write_json(path, value):
    write_new(path, (json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n").encode("utf-8"))


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def invalid_constant(value):
    raise ValueError(f"invalid JSON constant: {value}")


def parse_json(data):
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique_object, parse_constant=invalid_constant)


def equal_json(left, right):
    # Canonical JSON comparison also distinguishes booleans from integer counts.
    return json.dumps(left, sort_keys=True, allow_nan=False) == json.dumps(right, sort_keys=True, allow_nan=False)


def read_fixture(fixture):
    require({p.name for p in checked_directory(fixture / "payload").iterdir()} == set(PAYLOADS), "fixture payload must contain exactly the wheel and lock")
    return {name: read_regular(fixture / name, limit) for name, limit in INPUT_LIMITS.items()}


def validate_fixture(data):
    pins = parse_json(data["pins.json"])
    require(type(pins) is dict and set(pins) == {"manifest", "public_key"}, "unexpected pins.json shape")
    require(all(type(pin) is str and re.fullmatch(r"[0-9a-f]{64}", pin) for pin in pins.values()), "invalid SHA-256 pin")
    require(sha256(data["manifest.json"]) == pins["manifest"], "manifest pin mismatch")
    require(sha256(data["review-public.bin"]) == pins["public_key"], "review public key pin mismatch")
    require(len(data["manifest.sig"]) == 64 and len(data["review-public.bin"]) == 32, "signature or public key length differs")
    manifest = parse_json(data["manifest.json"])
    require(type(manifest) is dict and set(manifest) == {"schema", "scope", "host", "files", "releases", "publisher_identity_verified", "production_release_qualified"}, "unexpected manifest shape")
    require(type(manifest["schema"]) is int and manifest["schema"] == 1, "unexpected manifest schema")
    require(manifest["scope"] == "offline_runtime_development_candidate", "unexpected manifest scope")
    require(manifest["publisher_identity_verified"] is False and manifest["production_release_qualified"] is False, "fixture authority claims must remain false")
    host = manifest["host"]
    require(type(host) is dict and host.get("os") in ("macos", "linux"), "macOS or Linux fixture required")
    host_fields = {"os", "arch", "version", "python"}
    if host["os"] == "linux":
        host_fields |= {"kernel_release", "libc", "libc_version", "distribution_id", "distribution_version"}
    require(set(host) == host_fields, "unexpected host shape")
    require(host["arch"] in (("arm64", "x86_64") if host["os"] == "macos" else ("aarch64", "x86_64")), "unsupported declared architecture")
    for field in ("version", "python"):
        require(type(host[field]) is list and len(host[field]) == 3 and all(type(n) is int and 0 <= n <= 0xffffffff for n in host[field]), f"invalid intended {field} version")
    if host["os"] == "linux":
        require(host["libc"] == "glibc" and type(host["libc_version"]) is list and len(host["libc_version"]) == 2 and all(type(n) is int and 0 <= n <= 0xffffffff for n in host["libc_version"]), "invalid declared glibc version")
        require(all(type(host[field]) is str and host[field] for field in ("kernel_release", "distribution_id", "distribution_version")), "invalid declared Linux host strings")
    expected_files = {name: {"name": name, "bytes": len(payload), "sha256": DIGESTS[name]} for name, payload in PAYLOADS.items()}
    files = manifest["files"]
    require(type(files) is list and len(files) == 2 and all(type(item) is dict and type(item.get("name")) is str for item in files), "unexpected selected files")
    require(equal_json({item["name"]: item for item in files}, expected_files), "manifest must bind the exact simple payloads")
    for name, payload in PAYLOADS.items():
        actual = data["payload/" + name]
        require(actual == payload and sha256(actual) == DIGESTS[name], f"fixture payload differs: {name}")
    releases = manifest["releases"]
    require(type(releases) is list and len(releases) == 1 and type(releases[0]) is dict, "exactly one selected release required")
    release = releases[0]
    require(set(release) == {"id", "revision", "wheel", "lock", "files"}, "unexpected release shape")
    require(type(release["id"]) is str and re.fullmatch(r"[A-Za-z0-9._-]{1,128}", release["id"]), "invalid selected release ID")
    require(type(release["revision"]) is str and re.fullmatch(r"[0-9a-f]{40}", release["revision"]), "invalid selected revision")
    require(release["wheel"] == WHEEL and release["lock"] == LOCK and type(release["files"]) is list and len(release["files"]) == 2 and all(type(name) is str for name in release["files"]) and set(release["files"]) == set(PAYLOADS), "release payload selection differs")
    return pins, manifest, release["id"], ".".join(map(str, host["python"]))


def probe(command, directory, environment):
    record = {"argv": command, "cwd": str(directory), "environment": environment, "timeout_seconds": TIMEOUT_SECONDS, "timed_out": False, "passed": False}
    stdout = stderr = b""
    started = time.monotonic()
    try:
        process = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=directory, env=environment, shell=False, close_fds=True, start_new_session=True)
        try:
            stdout, stderr = process.communicate(timeout=TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            record["timed_out"] = True
            try:
                os.killpg(process.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            stdout, stderr = process.communicate(timeout=5)
        record["returncode"] = process.returncode
    except OSError as error:
        record["launch_error"] = str(error)
        record["returncode"] = None
    record.update(elapsed_seconds=round(time.monotonic() - started, 6), stdout=stdout.decode("utf-8", errors="replace"), stderr=stderr.decode("utf-8", errors="replace"), stdout_base64=base64.b64encode(stdout).decode("ascii"), stderr_base64=base64.b64encode(stderr).decode("ascii"))
    return record, stdout, stderr


def qualify(binary, fixture, output, report):
    source = read_fixture(fixture)
    pins, manifest, release, python = validate_fixture(source)
    require(sys.platform == {"macos": "darwin", "linux": "linux"}[manifest["host"]["os"]], "native platform differs from the declared fixture OS")
    binary_data = read_regular(binary, 64 * 1024 * 1024)
    require(os.access(binary, os.X_OK), "binary must be executable")
    report.update(fixture_pins_and_payloads_checked=True, binary_sha256=sha256(binary_data), binary_bytes=len(binary_data), manifest_sha256=pins["manifest"], review_public_key_sha256=pins["public_key"], expected_host=manifest["host"], qa_host={"platform": sys.platform, "machine": os.uname().machine}, selected_release=release, intended_python=python, inputs={name: {"bytes": len(data), "sha256": sha256(data)} for name, data in source.items()})
    inputs = output / "inputs"
    inputs.mkdir(mode=0o700)
    for name in ("manifest.json", "manifest.sig", "review-public.bin", "pins.json"):
        write_new(inputs / name, source[name])
    home = output / "home"
    home.mkdir(mode=0o700)
    cases = output / "cases"
    cases.mkdir(mode=0o700)
    environment = {"HOME": str(home), "PATH": "/usr/bin:/bin", "LC_ALL": "C"}
    base = [str(binary), "--manifest", str(inputs / "manifest.json"), "--manifest-sha256", pins["manifest"], "--release", release, "--signature", str(inputs / "manifest.sig"), "--review-public-key", str(inputs / "review-public.bin"), "--trusted-review-key-sha256", pins["public_key"], "--expected-python", python]
    expected = {"scope": "signed_selected_manifest_native_development_review", "host": manifest["host"], "release": release, "manifest_sha256": pins["manifest"], "trusted_key_sha256": pins["public_key"], "signature_verified_under_pinned_key": True, "selected_payload_files": 2, "selected_payload_bytes": 11, "python_requirement_observed": False, "publisher_identity_verified": False, "production_release_qualified": False, "install_authorized": False, "native_os_cpu_verified": True}
    plans = [
        ("exact", None),
        ("legacy_metadata_only", None),
        ("catalogue_extra", "payload directory inventory has an invalid filename"),
        ("valid_wheel_extra", "payload directory inventory contains an unexpected file"),
        ("missing", "payload directory inventory is missing a file"),
        ("same_size_tamper", "payload directory SHA-256 digest mismatch"),
        ("truncated", "payload directory inventory file size mismatch"),
        ("oversized", "payload directory inventory file size mismatch"),
        ("nested_directory", "payload directory inventory requires regular files without symlinks"),
        ("symlink_file", "payload directory inventory requires regular files without symlinks"),
        ("symlink_root", "payload directory and all ancestors must be real directories"),
        ("symlink_parent", "payload directory and all ancestors must be real directories"),
        ("traversal", "payload directory must be absolute without parent components"),
        ("corrupt_signature_before_missing_payload", "selected manifest signature rejected"),
        ("unknown_payload_flag", "unknown or duplicate option"),
        ("duplicate_payload_flag", "unknown or duplicate option"),
    ]
    positive_reports = {}
    try:
        for name, reason in plans:
            directory = cases / name
            directory.mkdir(mode=0o700)
            payload = directory / "payload"
            payload.mkdir(mode=0o700)
            for filename, data in PAYLOADS.items():
                write_new(payload / filename, data)
            command = base.copy()
            chosen = payload
            if name == "catalogue_extra":
                write_new(payload / "catalogue.json", b"{}\n")
            elif name == "valid_wheel_extra":
                write_new(payload / "extra-1.0-py3-none-any.whl", b"extra\n")
            elif name in ("missing", "same_size_tamper", "truncated", "oversized", "nested_directory", "symlink_file"):
                wheel = payload / WHEEL
                wheel.unlink()
                if name in ("same_size_tamper", "truncated", "oversized"):
                    write_new(wheel, {"same_size_tamper": b"HELLO\n", "truncated": b"hello", "oversized": b"hello\n!"}[name])
                elif name == "nested_directory":
                    wheel.mkdir(mode=0o700)
                    write_new(wheel / "nested.bin", PAYLOADS[WHEEL])
                elif name == "symlink_file":
                    target = directory / "outside-payload"
                    write_new(target, PAYLOADS[WHEEL])
                    wheel.symlink_to(target)
            elif name in ("symlink_root", "symlink_parent"):
                link = directory / "link"
                link.symlink_to(payload if name == "symlink_root" else directory, target_is_directory=True)
                chosen = link if name == "symlink_root" else link / "payload"
            elif name == "traversal":
                chosen = payload / ".." / "payload"
            elif name == "corrupt_signature_before_missing_payload":
                altered = bytes([source["manifest.sig"][0] ^ 1]) + source["manifest.sig"][1:]
                write_new(directory / "corrupt.sig", altered)
                command[command.index("--signature") + 1] = str(directory / "corrupt.sig")
                chosen = directory / "nonexistent-payload"
                require(not chosen.exists(), "signature precedence probe requires a nonexistent payload")
            if name != "legacy_metadata_only":
                flag = "--payload-dir" if name == "unknown_payload_flag" else "--payload-directory"
                if name == "duplicate_payload_flag":
                    # Keep 16 option arguments so duplicate parsing is reached.
                    command = base[:-2] + ["--payload-directory", str(payload)]
                command += [flag, str(chosen)]
            record, stdout, stderr = probe(command, directory, environment)
            record["name"] = name
            record["expected_returncode"] = 2 if reason else 0
            record["expected_rejection_reason"] = reason
            try:
                require(not record["timed_out"] and "launch_error" not in record, "probe failed to complete")
                if reason:
                    require(record["returncode"] == 2 and stdout == b"", "negative case must exit 2 with empty stdout")
                    require(stderr == (PREFIX + reason + "\n").encode("utf-8"), "rejection reason differs from the intended check")
                else:
                    require(record["returncode"] == 0 and stderr == b"", "positive case must exit 0 with empty stderr")
                    actual = parse_json(stdout)
                    desired = dict(expected)
                    if name == "exact":
                        desired.update(payload_inventory_verified=True, verified_payload_files=2, verified_payload_bytes=11)
                    require(equal_json(actual, desired), "positive report fields, types, pins, host, counts, or authority claims differ")
                    positive_reports[name] = actual
                record["passed"] = True
            except (ValueError, UnicodeError) as error:
                record["error"] = str(error)
            report["cases"].append(record)
            write_json(directory / "evidence.json", record)
        stripped = {key: value for key, value in positive_reports.get("exact", {}).items() if key not in ADDED_FIELDS}
        report["legacy_base_report_matches"] = len(positive_reports) == 2 and equal_json(stripped, positive_reports["legacy_metadata_only"])
    finally:
        report["original_fixture_unchanged"] = read_fixture(fixture) == source
        report["binary_unchanged"] = sha256(read_regular(binary, 64 * 1024 * 1024)) == report["binary_sha256"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, metavar="ABS")
    parser.add_argument("--fixture", required=True, metavar="ABS")
    parser.add_argument("--output", required=True, metavar="ABS_NEW_DIR")
    args = parser.parse_args()
    report = {"schema": 1, "scope": "native_selected_payload_development_qa", "success": False, "expected_case_count": 16, "started_at": datetime.now(timezone.utc).isoformat(), "cases": []}
    output = None
    try:
        fixture = checked_directory(args.fixture)
        binary = Path(args.binary)
        require(binary.is_absolute() and ".." not in binary.parts, "--binary must be an absolute non-traversing path")
        destination = Path(args.output)
        require(destination.is_absolute() and ".." not in destination.parts, "--output must be an absolute non-traversing path")
        checked_directory(destination.parent)
        require(destination != fixture and fixture not in destination.parents, "--output must be outside the original fixture")
        destination.mkdir(mode=0o700)  # Exclusive: never reuse or overwrite an existing output.
        output = checked_directory(destination)
        report.update(binary=str(binary), fixture=str(fixture), output=str(output))
        qualify(binary, fixture, output, report)
        report["success"] = len(report["cases"]) == report["expected_case_count"] and all(case["passed"] for case in report["cases"]) and report.get("legacy_base_report_matches") is True and report.get("original_fixture_unchanged") is True and report.get("binary_unchanged") is True
    except (OSError, ValueError, UnicodeError, RecursionError, subprocess.SubprocessError) as error:
        report["error"] = f"{type(error).__name__}: {error}"
    report.update(case_count=len(report["cases"]), passed_case_count=sum(case["passed"] for case in report["cases"]), finished_at=datetime.now(timezone.utc).isoformat())
    evidence = output / "qualification.json" if output else None
    if evidence:
        try:
            write_json(evidence, report)
        except (OSError, ValueError) as error:
            report["success"] = False
            report["error"] = f"cannot write final evidence: {error}"
            evidence = None
    summary = {key: report[key] for key in ("success", "case_count", "passed_case_count", "expected_case_count")}
    summary["evidence"] = str(evidence) if evidence else None
    if "error" in report:
        summary["error"] = report["error"]
    print(json.dumps(summary, sort_keys=True, allow_nan=False))
    return 0 if report["success"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
