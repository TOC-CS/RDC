#!/usr/bin/env python3
"""Development-only, local QA of the pinned RDC Intel macOS verifier.

Session 3's resource and authorization gate is external and mandatory. This
runner neither evaluates nor changes that gate. It installs nothing, performs
no network access, and executes only the pinned verifier with a 20 second limit.
Python is used by this development QA runner, not by the verifier being tested.
Every input snapshot, extracted file, and command result is retained.
"""

from __future__ import annotations

import argparse
import datetime
import hashlib
import io
import json
import os
from pathlib import Path
import re
import signal
import stat
import subprocess
import sys
import time
import zipfile


KIT_NAME = "RDC-macOS-Intel-Native-Manifest-Verifier-Development-20261206.zip"
BINARY_NAME = "rdc-selected-manifest-review"
BINARY_SHA256 = "64016b0d4169dd887dcbcd0b6dfcedb06c9fb21a95e57be90df59a357f35659b"
BINARY_BYTES = 650660
MANIFEST_SHA256 = "ab1f3b8dbacaef4a8d1aeff83ee118fb6d011be561795e406fc8800f7af0dd11"
RELEASE_REVISION = "23a8783a6a3a4ffb8d76c7b0a07b4e85ff419833"
EXPECTED_HOST = {
    "os": "macos",
    "arch": "x86_64",
    "version": [12, 7, 6],
    "python": [3, 14, 10],
}
PAYLOAD_FILES = 30
PAYLOAD_BYTES = 14467003
MAX_KIT_BYTES = 2 * 1024 * 1024
MAX_MANIFEST_BYTES = 512 * 1024
MAX_LOG_BYTES = 64 * 1024
TIMEOUT_SECONDS = 20
ZIP_NAMES = frozenset((BINARY_NAME, "README.txt", "SHA256SUMS"))
INPUT_LIMITS = {
    KIT_NAME: MAX_KIT_BYTES,
    "manifest.json": MAX_MANIFEST_BYTES,
    "manifest.sig": 64,
    "review-public.bin": 32,
    "wrong-host.json": MAX_MANIFEST_BYTES,
    "wrong-host.sig": 64,
}
REJECTION_PREFIX = "Native selected manifest review rejected: "
TRANSLATION_REASONS = frozenset(
    (
        "translated process rejected",
        "architecture observation differs",
        "native CPU capabilities differ",
    )
)
HEX64 = re.compile(r"[0-9a-fA-F]{64}\Z")


class QualificationError(Exception):
    """A failed local precondition or an unexpected verifier result."""


def require(condition: bool, message: str) -> None:
    if not condition:
        raise QualificationError(message)


def utc_now() -> str:
    return datetime.datetime.now(datetime.timezone.utc).isoformat()


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def hex_pin(value: str) -> str:
    if not HEX64.fullmatch(value):
        raise argparse.ArgumentTypeError("expected exactly 64 hexadecimal characters")
    return value.lower()


def checked_directory(value: str | Path) -> Path:
    path = Path(value)
    require(path.is_absolute(), f"absolute directory required: {path}")
    require(".." not in path.parts, f"parent traversal rejected: {path}")
    require(path == path.resolve(strict=True), f"resolved directory required: {path}")
    for entry in reversed((path, *path.parents)):
        mode = entry.lstat().st_mode
        require(stat.S_ISDIR(mode), f"directory or parent is a symlink/non-directory: {entry}")
    return path


def create_output(value: str, packet: Path) -> Path:
    path = Path(value)
    require(path.is_absolute(), "--output must be an absolute new directory")
    require(".." not in path.parts, "--output cannot contain parent traversal")
    checked_directory(path.parent)
    require(path == path.resolve(strict=False), "--output must be a resolved path")
    require(path != packet and packet not in path.parents, "--output must be outside --packet")
    # mkdir is exclusive: existing directories, files, and dangling links fail.
    path.mkdir(mode=0o700)
    return checked_directory(path)


def file_identity(value: os.stat_result) -> tuple[int, ...]:
    return (
        value.st_dev,
        value.st_ino,
        value.st_mode,
        value.st_size,
        value.st_mtime_ns,
        value.st_ctime_ns,
    )


def read_regular(path: Path, limit: int, *, allow_empty: bool = False) -> bytes:
    checked_directory(path.parent)
    before = path.lstat()
    minimum = 0 if allow_empty else 1
    require(stat.S_ISREG(before.st_mode), f"regular input file required: {path}")
    require(minimum <= before.st_size <= limit, f"input size outside bound: {path}")
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(path, flags)
    with os.fdopen(descriptor, "rb") as stream:
        opened = os.fstat(stream.fileno())
        require(file_identity(before) == file_identity(opened), f"input changed before read: {path}")
        data = stream.read(limit + 1)
        after = os.fstat(stream.fileno())
    require(
        len(data) == before.st_size
        and len(data) <= limit
        and file_identity(before) == file_identity(after)
        and file_identity(before) == file_identity(path.lstat()),
        f"input changed during read: {path}",
    )
    return data


def exclusive_write(path: Path, data: bytes, mode: int = 0o600) -> None:
    checked_directory(path.parent)
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    descriptor = os.open(path, flags, 0o600)
    with os.fdopen(descriptor, "wb") as stream:
        stream.write(data)
        stream.flush()
        os.fchmod(stream.fileno(), mode)
        os.fsync(stream.fileno())


def write_json(path: Path, value: object) -> None:
    data = (json.dumps(value, indent=2, sort_keys=True, allow_nan=False) + "\n").encode("utf-8")
    exclusive_write(path, data)


def strict_object(pairs: list[tuple[str, object]]) -> dict[str, object]:
    result: dict[str, object] = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def reject_constant(value: str) -> None:
    raise QualificationError(f"non-finite JSON constant rejected: {value}")


def parse_json(data: bytes, label: str) -> object:
    try:
        return json.loads(
            data.decode("utf-8"),
            object_pairs_hook=strict_object,
            parse_constant=reject_constant,
        )
    except (UnicodeDecodeError, json.JSONDecodeError, RecursionError) as error:
        raise QualificationError(f"invalid JSON in {label}: {error}") from error


def exactly_equal(actual: object, expected: object) -> bool:
    """JSON equality with exact types, so true can never satisfy an integer."""
    if type(actual) is not type(expected):
        return False
    if isinstance(expected, dict):
        return actual.keys() == expected.keys() and all(
            exactly_equal(actual[key], value) for key, value in expected.items()
        )
    if isinstance(expected, list):
        return len(actual) == len(expected) and all(
            exactly_equal(left, right) for left, right in zip(actual, expected)
        )
    return actual == expected


def validate_fixtures(data: dict[str, bytes]) -> None:
    require(sha256(data["manifest.json"]) == MANIFEST_SHA256, "fixed selected-manifest pin mismatch")
    require(len(data["review-public.bin"]) == 32, "review public key must be 32 bytes")
    require(len(data["manifest.sig"]) == 64, "manifest signature must be 64 bytes")
    require(len(data["wrong-host.sig"]) == 64, "wrong-host signature must be 64 bytes")
    manifest = parse_json(data["manifest.json"], "manifest.json")
    require(type(manifest) is dict, "manifest must be a JSON object")
    require(exactly_equal(manifest.get("schema"), 1), "unexpected selected-manifest schema")
    require(
        manifest.get("scope") == "offline_runtime_development_candidate",
        "unexpected selected-manifest scope",
    )
    require(exactly_equal(manifest.get("host"), EXPECTED_HOST), "unexpected pinned manifest host")
    require(manifest.get("publisher_identity_verified") is False, "publisher claim must remain false")
    require(manifest.get("production_release_qualified") is False, "production claim must remain false")
    files = manifest.get("files")
    releases = manifest.get("releases")
    require(type(files) is list and len(files) == PAYLOAD_FILES, "unexpected selected payload count")
    require(
        all(type(item) is dict and type(item.get("bytes")) is int and item["bytes"] > 0 for item in files),
        "invalid selected payload sizes",
    )
    require(sum(item["bytes"] for item in files) == PAYLOAD_BYTES, "unexpected selected payload bytes")
    require(type(releases) is list and len(releases) == 1 and type(releases[0]) is dict, "one release required")
    require(releases[0].get("id") == "native", "unexpected selected release")
    require(releases[0].get("revision") == RELEASE_REVISION, "unexpected selected release revision")
    wrong = parse_json(data["wrong-host.json"], "wrong-host.json")
    expected_wrong = dict(manifest)
    expected_wrong["host"] = dict(EXPECTED_HOST, version=[12, 7, 5])
    require(exactly_equal(wrong, expected_wrong), "wrong-host fixture must change only macOS 12.7.6 to 12.7.5")


def extract_kit(data: bytes, expected_pin: str, destination: Path) -> Path:
    require(sha256(data) == expected_pin, "independent verifier archive pin mismatch")
    extracted: dict[str, bytes] = {}
    with zipfile.ZipFile(io.BytesIO(data), "r") as archive:
        members = archive.infolist()
        names = [entry.filename for entry in members]
        require(len(members) == 3 and len(set(names)) == 3 and set(names) == ZIP_NAMES, "unexpected ZIP member set")
        require(sum(entry.file_size for entry in members) <= MAX_KIT_BYTES, "ZIP expanded size exceeds 2 MiB")
        for entry in members:
            require(entry.orig_filename == entry.filename, "ZIP filename contains an embedded NUL")
            require(not entry.is_dir() and stat.S_ISREG(entry.external_attr >> 16), "ZIP member must be a regular file")
            require(not (entry.flag_bits & 1), "encrypted ZIP entries are unsupported")
            require(0 < entry.file_size <= MAX_KIT_BYTES, "ZIP member size outside bound")
            require(entry.compress_type in (zipfile.ZIP_STORED, zipfile.ZIP_DEFLATED), "unsupported ZIP compression")
            with archive.open(entry, "r") as stream:
                member_data = stream.read(entry.file_size + 1)
            require(len(member_data) == entry.file_size, "ZIP member length mismatch")
            extracted[entry.filename] = member_data
    executable = extracted[BINARY_NAME]
    require(len(executable) == BINARY_BYTES, "fixed verifier binary size mismatch")
    require(sha256(executable) == BINARY_SHA256, "fixed verifier binary SHA-256 mismatch")
    destination.mkdir(mode=0o700)
    # Every member and both pins have passed before any executable is written.
    for name, member_data in extracted.items():
        exclusive_write(destination / name, member_data, 0o700 if name == BINARY_NAME else 0o600)
    return destination / BINARY_NAME


def command_for(binary: Path, inputs: Path, key_pin: str, **changes: str) -> list[str]:
    values = {
        "--manifest": str(inputs / "manifest.json"),
        "--manifest-sha256": MANIFEST_SHA256,
        "--release": "native",
        "--signature": str(inputs / "manifest.sig"),
        "--review-public-key": str(inputs / "review-public.bin"),
        "--trusted-review-key-sha256": key_pin,
        "--expected-python": "3.14.10",
    }
    require(set(changes).issubset(values), "internal error: unknown verifier flag override")
    values.update(changes)
    result = [str(binary)]
    for flag, value in values.items():
        result.extend((flag, value))
    return result


def run_case(name: str, command: list[str], output: Path, report: dict) -> tuple[dict, bytes, bytes]:
    directory = output / "cases" / name
    directory.mkdir(mode=0o700)
    environment = {"HOME": str(output), "PATH": "/usr/bin:/bin", "LC_ALL": "C", "LANG": "C"}
    write_json(directory / "command.json", {
        "argv": command,
        "cwd": str(output),
        "environment": environment,
        "timeout_seconds": TIMEOUT_SECONDS,
    })
    record = {"name": name, "passed": False, "stdout": str(directory / "stdout.bin"), "stderr": str(directory / "stderr.bin")}
    report["cases"].append(record)
    started = time.monotonic()
    stdout_flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    with os.fdopen(os.open(directory / "stdout.bin", stdout_flags, 0o600), "wb") as stdout:
        with os.fdopen(os.open(directory / "stderr.bin", stdout_flags, 0o600), "wb") as stderr:
            try:
                process = subprocess.Popen(
                    command,
                    stdin=subprocess.DEVNULL,
                    stdout=stdout,
                    stderr=stderr,
                    cwd=output,
                    env=environment,
                    shell=False,
                    close_fds=True,
                    start_new_session=True,
                )
            except OSError as error:
                record["launch_error"] = str(error)
                raise QualificationError(f"{name}: verifier launch failed: {error}") from error
            try:
                record["returncode"] = process.wait(timeout=TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired as error:
                record["timed_out"] = True
                # The new session contains only this verifier and its OS probes.
                try:
                    os.killpg(process.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                process.wait(timeout=5)
                raise QualificationError(f"{name}: verifier exceeded {TIMEOUT_SECONDS} seconds") from error
            finally:
                record["elapsed_seconds"] = round(time.monotonic() - started, 6)
    stdout_data = read_regular(directory / "stdout.bin", MAX_LOG_BYTES, allow_empty=True)
    stderr_data = read_regular(directory / "stderr.bin", MAX_LOG_BYTES, allow_empty=True)
    record["stdout_sha256"] = sha256(stdout_data)
    record["stderr_sha256"] = sha256(stderr_data)
    return record, stdout_data, stderr_data


def expect_rejection(record: dict, stdout: bytes, stderr: bytes, reasons: set[str] | frozenset[str]) -> None:
    name = record["name"]
    require(record.get("returncode") == 2, f"{name}: expected exit 2")
    require(stdout == b"", f"{name}: rejection emitted stdout")
    matches = [reason for reason in reasons if stderr == (REJECTION_PREFIX + reason + "\n").encode("utf-8")]
    require(len(matches) == 1, f"{name}: rejection reason differs from the intended check")
    record["rejection_reason"] = matches[0]
    record["passed"] = True


def expected_result(key_pin: str) -> dict:
    return {
        "scope": "signed_selected_manifest_native_development_review",
        "host": EXPECTED_HOST,
        "release": "native",
        "manifest_sha256": MANIFEST_SHA256,
        "trusted_key_sha256": key_pin,
        "signature_verified_under_pinned_key": True,
        "selected_payload_files": PAYLOAD_FILES,
        "selected_payload_bytes": PAYLOAD_BYTES,
        "python_requirement_observed": False,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
        "native_os_cpu_verified": True,
    }


def different_pin(pin: str) -> str:
    return ("1" if pin[0] == "0" else "0") + pin[1:]


def qualify(args: argparse.Namespace, output: Path, packet: Path, report: dict) -> None:
    inputs = output / "inputs"
    inputs.mkdir(mode=0o700)
    data: dict[str, bytes] = {}
    for name, limit in INPUT_LIMITS.items():
        contents = read_regular(packet / name, limit)
        exclusive_write(inputs / name, contents)
        data[name] = contents
        report["inputs"][name] = {"sha256": sha256(contents), "bytes": len(contents)}
    require(sha256(data[KIT_NAME]) == args.kit_sha256, "independent verifier archive pin mismatch")
    require(sha256(data["review-public.bin"]) == args.review_key_sha256, "independent review public key pin mismatch")
    validate_fixtures(data)
    binary = extract_kit(data[KIT_NAME], args.kit_sha256, output / "verifier")
    report["packet_checks_passed"] = True
    (output / "cases").mkdir(mode=0o700)
    valid_command = command_for(binary, inputs, args.review_key_sha256)
    if args.translation_negative:
        record, stdout, stderr = run_case("translation_rejected", valid_command, output, report)
        expect_rejection(record, stdout, stderr, TRANSLATION_REASONS)
        report["translation_rejection_verified"] = True
        report["signature_authenticated_in_this_run"] = False
        return

    record, stdout, stderr = run_case("valid_selected_manifest", valid_command, output, report)
    require(record.get("returncode") == 0, "valid_selected_manifest: expected exit 0")
    require(stderr == b"", "valid_selected_manifest: unexpected stderr")
    actual = parse_json(stdout, "verifier stdout")
    require(exactly_equal(actual, expected_result(args.review_key_sha256)), "positive verifier output keys, types, identities, counts, pins, or authority flags differ")
    write_json(output / "positive-verifier-result.json", actual)
    record["passed"] = True

    altered = bytes((data["manifest.sig"][0] ^ 1,)) + data["manifest.sig"][1:]
    exclusive_write(inputs / "altered-manifest.sig", altered)
    negative_cases = (
        (
            "altered_signature",
            command_for(binary, inputs, args.review_key_sha256, **{"--signature": str(inputs / "altered-manifest.sig")}),
            "selected manifest signature rejected",
        ),
        (
            "wrong_manifest_pin",
            command_for(binary, inputs, args.review_key_sha256, **{"--manifest-sha256": different_pin(MANIFEST_SHA256)}),
            "independent manifest pin mismatch",
        ),
        (
            "wrong_key_pin",
            command_for(binary, inputs, args.review_key_sha256, **{"--trusted-review-key-sha256": different_pin(args.review_key_sha256)}),
            "independent review key or signature input mismatch",
        ),
        (
            "signed_wrong_host",
            command_for(binary, inputs, args.review_key_sha256, **{
                "--manifest": str(inputs / "wrong-host.json"),
                "--manifest-sha256": sha256(data["wrong-host.json"]),
                "--signature": str(inputs / "wrong-host.sig"),
            }),
            "invalid selected manifest scope or host",
        ),
        (
            "partial_flags",
            valid_command[:-2],
            "expected exact seven named inputs",
        ),
    )
    for name, command, reason in negative_cases:
        record, stdout, stderr = run_case(name, command, output, report)
        expect_rejection(record, stdout, stderr, {reason})
    report["native_execution_verified"] = True
    report["signature_authenticated_in_this_run"] = True


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--packet", required=True, metavar="ABS_DIR")
    parser.add_argument("--output", required=True, metavar="ABS_NEW_DIR")
    parser.add_argument("--kit-sha256", required=True, type=hex_pin, metavar="HEX64")
    parser.add_argument("--review-key-sha256", required=True, type=hex_pin, metavar="HEX64")
    parser.add_argument("--translation-negative", action="store_true")
    args = parser.parse_args()
    report = {
        "schema": 1,
        "scope": "rdc_selected_manifest_development_qa",
        "development_only": True,
        "mode": "translation_negative" if args.translation_negative else "native_intel",
        "started_at": utc_now(),
        "status": "failed",
        "resource_gate": "external and mandatory; neither evaluated nor changed by this runner",
        "native_execution_verified": False,
        "translation_rejection_verified": False,
        "signature_authenticated_in_this_run": False,
        "python_requirement_observed": False,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
        "packet_checks_passed": False,
        "expected_host": EXPECTED_HOST,
        "selected_release": "native",
        "selected_payload_files": PAYLOAD_FILES,
        "selected_payload_bytes": PAYLOAD_BYTES,
        "verifier_sha256": BINARY_SHA256,
        "verifier_bytes": BINARY_BYTES,
        "manifest_sha256": MANIFEST_SHA256,
        "kit_sha256": args.kit_sha256,
        "review_key_sha256": args.review_key_sha256,
        "inputs": {},
        "cases": [],
    }
    output: Path | None = None
    try:
        require(sys.platform == "darwin", "this development QA runner requires macOS")
        observed = os.uname()
        report["qa_host"] = {"system": observed.sysname, "machine": observed.machine}
        expected_machine = "arm64" if args.translation_negative else "x86_64"
        require(observed.machine == expected_machine, "QA host differs from selected execution mode")
        packet = checked_directory(args.packet)
        output = create_output(args.output, packet)
        report["packet_directory"] = str(packet)
        report["output_directory"] = str(output)
        qualify(args, output, packet, report)
        report["status"] = "passed"
    except (QualificationError, OSError, ValueError, RuntimeError, zipfile.BadZipFile, subprocess.SubprocessError) as error:
        report["error"] = f"{type(error).__name__}: {error}"
        report["native_execution_verified"] = False
        report["translation_rejection_verified"] = False
        report["signature_authenticated_in_this_run"] = False
    report["finished_at"] = utc_now()
    if output is not None:
        try:
            write_json(output / "qualification.json", report)
        except (QualificationError, OSError, ValueError) as error:
            print(f"QA evidence report could not be written: {error}", file=sys.stderr)
            return 1
    if report["status"] != "passed":
        print(f"Development QA failed: {report.get('error', 'unknown failure')}", file=sys.stderr)
        return 1
    print(f"Development QA passed ({report['mode']}): {output / 'qualification.json'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
