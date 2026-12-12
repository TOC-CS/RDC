"""Compiled Connect entry point. Export requires explicit local selection on both peers."""
import hashlib
import json
import os
import platform
import re
import subprocess
import sys
from pathlib import Path


def executable():
    base = Path(__file__).resolve().parent / "native"
    binary = base / "rdc-connect-native"
    manifest = base / "connect-build.json"
    if base.is_symlink() or binary.is_symlink() or manifest.is_symlink():
        raise RuntimeError("Unexpected native package link")
    if not binary.is_file() or not manifest.is_file():
        raise RuntimeError("This installation lacks the platform-specific Connect package")
    try:
        meta = json.loads(manifest.read_text(encoding="utf-8"))
        if (type(meta) is not dict or set(meta) != {"system","machine","sha256","inputs_sha256"}
                or any(type(v) is not str for v in meta.values())
                or any(not re.fullmatch("[0-9a-f]{64}",meta[k]) for k in ("sha256","inputs_sha256"))):
            raise RuntimeError("Invalid native package metadata")
    except (ValueError, OSError) as exc:
        raise RuntimeError("Invalid native package metadata") from exc
    if (meta["system"], meta["machine"]) != (sys.platform, platform.machine()):
        raise RuntimeError("Connect package is for a different platform")
    if not os.access(binary, os.X_OK) or hashlib.sha256(binary.read_bytes()).hexdigest() != meta["sha256"]:
        raise RuntimeError("Connect executable failed package integrity verification")
    return binary


def profile(system, version, machine, family):
    result = subprocess.run([executable(), "profile", system, version, machine, family],
                            capture_output=True, text=True, timeout=5)
    if result.returncode == 2 and result.stderr.strip() == "metadata":
        raise ValueError("Invalid device metadata")
    result.check_returncode()
    try:
        reply = json.loads(result.stdout)
    except ValueError as exc:
        raise RuntimeError("Malformed native response") from exc
    if (type(reply) is not dict or set(reply) != {"protocol","profile_schema","metadata_valid"}
            or type(reply["protocol"]) is not int or reply["protocol"] != 1
            or type(reply["profile_schema"]) is not int or reply["profile_schema"] != 1
            or reply["metadata_valid"] is not True):
        raise RuntimeError("Invalid native response")
    return reply


def main():
    if sys.argv[1:2] in (["export-init"], ["export"], ["hub-recover"]):
        binary = executable()
        os.execv(binary, [str(binary), *sys.argv[1:]])
    if len(sys.argv) != 1:
        raise SystemExit("Expected no arguments, export-init, export or hub-recover")
    print(json.dumps(profile(platform.system(), platform.release(), platform.machine(), "desktop")))


if __name__ == "__main__":
    main()
