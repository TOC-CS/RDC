"""Opt-in signed lean staging for a NEW native POSIX development fixture.

Preserves the exact selected dependency lock and payloads, but avoids generated
bytecode. The separately pinned host Python and bootstrap pip wheel are explicit
inputs. Legacy staging, archive wrappers and receipts remain unchanged.
Use -I -B to retain the initial low-write footprint; ordinary launches may
regenerate bytecode. This is not installation or service activation authority.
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
from stage_offline_runtime import (
    _FIXTURE, _LOCK_LINE, actual_host, copy_pinned, directory, locked_versions,
    publish_stage_receipt, read_regular, require,
)
from stage_signed_native import (
    MAX_JSON, MAX_VERIFIER, canonical, digest, pin_ok, publish_receipt, strict_json,
)

PIP_NAME = re.compile(r"pip-[0-9A-Za-z.+!_-]+-py3-none-any\.whl")
BOOTSTRAP_LIMIT = 16 * 1024 * 1024
BASE_LIMIT = 128 * 1024 * 1024
PIP_RUNNER = (
    "import runpy,sys;sys.path.insert(0,sys.argv.pop(1));"
    "runpy.run_module('pip',run_name='__main__',alter_sys=True)"
)


def verify_bootstrap(path, pin):
    require(PIP_NAME.fullmatch(path.name) is not None and pin_ok(pin),
            "invalid independent bootstrap identity")
    raw = read_regular(path, BOOTSTRAP_LIMIT)
    require(len(raw) > 0 and digest(raw) == pin, "bootstrap wheel pin mismatch")
    return raw


def bootstrap_requirement(wheel, pin):
    require(PIP_NAME.fullmatch(wheel.name) is not None and pin_ok(pin),
            "invalid independent bootstrap identity")
    version = wheel.name[len("pip-"):-len("-py3-none-any.whl")]
    line = "pip==" + version + " --hash=sha256:" + pin
    require(_LOCK_LINE.fullmatch(line) is not None, "invalid bootstrap requirement")
    return line


def bootstrap_command(py, wheel, lock):
    # The wheel on sys.path supplies the installer. The installation requirement
    # is resolved by name and hash, never a direct file URL (PEP 610 metadata).
    return [str(py), "-I", "-B", "-c", PIP_RUNNER, str(wheel), "--isolated",
            "--disable-pip-version-check", "install", "--no-index", "--no-deps",
            "--no-cache-dir", "--no-compile", "--only-binary=:all:", "--require-hashes",
            "--find-links", str(wheel.parent), "-r", str(lock)]


def install_command(py, files, lock):
    return [str(py), "-I", "-B", "-m", "pip", "--isolated",
            "--disable-pip-version-check", "install", "--no-index",
            "--only-binary=:all:", "--require-hashes", "--no-cache-dir",
            "--no-compile", "--find-links", str(files), "-r", str(lock)]


def bytecode_inventory(site):
    count = total = 0
    for root, dirs, files in os.walk(site, followlinks=False):
        for name in files:
            p = Path(root) / name
            info = p.lstat()
            if stat.S_ISREG(info.st_mode) and name.endswith(".pyc"):
                count += 1
                total += info.st_size
    return {"files": count, "bytes": total}


def stage_lean(*, bundle, manifest_pin, release_id, destination, verifier,
               verifier_pin, signature, public_key, key_pin, bootstrap_wheel,
               bootstrap_pin, base_python_pin):
    require(sys.platform in ("darwin", "linux") and os.getuid() != 0,
            "unprivileged native POSIX fixture required")
    directory(bundle)
    directory(bundle / "files")
    directory(destination.parent)
    root = destination.parent.lstat()
    require(destination.is_absolute() and ".." not in destination.parts
            and _FIXTURE.fullmatch(destination.parent.name)
            and root.st_uid == os.getuid() and stat.S_IMODE(root.st_mode) == 0o700
            and destination.name == release_id and not os.path.lexists(destination),
            "new private fixture release required")
    require(all(pin_ok(p) for p in (manifest_pin, verifier_pin, key_pin,
                                   bootstrap_pin, base_python_pin)),
            "independent lowercase digest pins required")
    raw = read_regular(bundle / "manifest.json", MAX_JSON)
    host = actual_host()
    selected = validate_bundle(raw, manifest_pin, release_id, host)
    doc = strict_json(raw)
    require(len(doc["releases"]) == 1 and len(doc["files"]) == len(selected["files"]),
            "one exact selected release required")
    require({p.name for p in (bundle / "files").iterdir()} ==
            {s["name"] for s in selected["files"]}, "bundle inventory mismatch")
    count = len(selected["files"])
    total = sum(s["bytes"] for s in selected["files"])
    require(count <= 128 and total <= 128 * 1024 * 1024, "selected payload bound")
    executable = read_regular(verifier, MAX_VERIFIER)
    sig = read_regular(signature, 64)
    key = read_regular(public_key, 32)
    require(digest(executable) == verifier_pin and os.access(verifier, os.X_OK)
            and len(sig) == 64 and len(key) == 32 and digest(key) == key_pin,
            "native review input pin differs")
    base = Path(sys._base_executable).resolve(strict=True)
    base_bytes = read_regular(base, BASE_LIMIT)
    require(digest(base_bytes) == base_python_pin, "base interpreter pin differs")
    bootstrap = verify_bootstrap(bootstrap_wheel, bootstrap_pin)

    command = [str(verifier), "--manifest", str(bundle / "manifest.json"),
               "--manifest-sha256", manifest_pin, "--release", release_id,
               "--signature", str(signature), "--review-public-key", str(public_key),
               "--trusted-review-key-sha256", key_pin, "--expected-python",
               ".".join(str(n) for n in host["python"]),
               "--payload-directory", str(bundle / "files")]
    review_run = subprocess.run(command, cwd=destination.parent,
        env={"HOME": str(destination.parent), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
             "LC_ALL": "C", "LANG": "C"}, stdin=subprocess.DEVNULL,
        capture_output=True, check=False, timeout=30)
    require(review_run.returncode == 0 and not review_run.stderr,
            "native signed payload review rejected")
    review = strict_json(review_run.stdout)
    expected = {"scope": "signed_selected_manifest_native_development_review",
                "host": host, "release": release_id, "manifest_sha256": manifest_pin,
                "trusted_key_sha256": key_pin, "signature_verified_under_pinned_key": True,
                "native_os_cpu_verified": True, "python_requirement_observed": False,
                "selected_payload_files": count, "selected_payload_bytes": total,
                "payload_inventory_verified": True, "verified_payload_files": count,
                "verified_payload_bytes": total, "publisher_identity_verified": False,
                "production_release_qualified": False, "install_authorized": False}
    require(canonical(review) == canonical(expected), "native review scope differs")
    inputs = ((bundle / "manifest.json", raw, MAX_JSON), (verifier, executable, MAX_VERIFIER),
              (signature, sig, 64), (public_key, key, 32),
              (base, base_bytes, BASE_LIMIT), (bootstrap_wheel, bootstrap, BOOTSTRAP_LIMIT))
    require(all(read_regular(p, cap) == data for p, data, cap in inputs),
            "verified inputs changed before staging")
    destination.mkdir(mode=0o700)
    files = destination / "verified-files"
    files.mkdir(mode=0o700)
    for spec in selected["files"]:
        copy_pinned(bundle / "files" / spec["name"], files / spec["name"], spec)
    versions, feature = locked_versions(files, selected)
    private_home = destination / "home"
    private_home.mkdir(mode=0o700)
    logs = destination / "logs"
    logs.mkdir(mode=0o700)
    env = {"HOME": str(private_home), "PATH": "/usr/bin:/bin:/usr/sbin:/sbin",
           "LC_ALL": "C", "LANG": "C", "PIP_CONFIG_FILE": os.devnull,
           "PIP_NO_INDEX": "1", "PIP_DISABLE_PIP_VERSION_CHECK": "1",
           "PYTHONNOUSERSITE": "1", "PYTHONDONTWRITEBYTECODE": "1"}

    def run(args, label):
        result = subprocess.run([str(x) for x in args], env=env, cwd=destination,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.STDOUT, check=False)
        with (logs / (label + ".log")).open("xb") as f:
            f.write(result.stdout)
        require(result.returncode == 0, "lean staging command failed: " + label)
        return result.stdout

    venv = destination / "venv"
    run([base, "-I", "-B", "-m", "venv", "--without-pip", venv], "venv")
    py = venv / "bin/python"
    require(py.resolve(strict=True) == base and
            "include-system-site-packages = false" in (venv / "pyvenv.cfg").read_text().lower(),
            "venv isolation or interpreter differs")
    bootstrap_line = bootstrap_requirement(bootstrap_wheel, bootstrap_pin)
    # Execute only the captured, independently verified wheel bytes. This
    # short-lived private input also isolates the pip candidate search.
    with tempfile.TemporaryDirectory(prefix=".bootstrap-", dir=destination) as temporary:
        private_bootstrap = Path(temporary) / bootstrap_wheel.name
        with private_bootstrap.open("xb") as stream:
            stream.write(bootstrap)
            stream.flush()
            os.fsync(stream.fileno())
        require(verify_bootstrap(private_bootstrap, bootstrap_pin) == bootstrap,
                "private bootstrap copy differs")
        bootstrap_lock = Path(temporary) / "bootstrap.lock"
        with bootstrap_lock.open("x", encoding="ascii") as stream:
            stream.write(bootstrap_line + "\n")
        run(bootstrap_command(py, private_bootstrap, bootstrap_lock), "bootstrap")
    if "pip" in versions:
        lines = [line for line in (files / selected["release"]["lock"]).read_text(encoding="ascii").splitlines()
                 if line.startswith("pip==")]
        require(len(lines) == 1 and _LOCK_LINE.fullmatch(lines[0]) is not None,
                "invalid pinned pip bootstrap")
        lock = destination / "pip-bootstrap.lock"
        with lock.open("x", encoding="ascii") as f:
            f.write(lines[0] + "\n")
        # A same-version but differently pinned wheel must be replaced, not
        # accepted merely because pip considers its version satisfied.
        args = install_command(py, files, lock) + ["--no-deps"]
        if lines[0] != bootstrap_line:
            args.append("--force-reinstall")
        run(args, "pinned-bootstrap")
    run(install_command(py, files, files / selected["release"]["lock"]), "offline-install")
    run([py, "-I", "-B", "-m", "pip", "check"], "pip-check")
    actual = json.loads(run([py, "-I", "-B", "-c",
        "import json,site,sys,importlib.metadata as m;"
        "assert sys.prefix!=sys.base_prefix and not site.ENABLE_USER_SITE;"
        "print(json.dumps({d.metadata['Name']:d.version for d in m.distributions()}))"],
        "installed-versions"))
    actual = {re.sub(r"[-_.]+", "-", n).lower(): v for n, v in actual.items()}
    observed_pip = actual.get("pip")
    require(isinstance(observed_pip, str) and observed_pip, "bootstrap pip absent")
    if "pip" not in versions:
        require(bootstrap_wheel.name == "pip-" + observed_pip + "-py3-none-any.whl",
                "host bootstrap pip version differs")
        del actual["pip"]
    require(actual == versions, "installed versions differ from lock")
    run([py, "-I", "-B", "-m", "rdc", "--help"], "rdc-help")
    if feature == "core+v2":
        run([py, "-I", "-B", "-c",
             "import websockets.asyncio.server,rdc.gateway_standalone,rdc.relay_v2"], "v2-imports")
    info = json.loads(run([py, "-I", "-B", "-c",
        "import json,sysconfig,pathlib,rdc.native_terminal as n;"
        "print(json.dumps({'site':sysconfig.get_paths()['purelib'],"
        "'module':str(pathlib.Path(n.__file__).resolve()),"
        "'native_default_disabled':n.validated_helper() is None}))"], "runtime"))
    site = Path(info["site"])
    require(site.resolve().is_relative_to(venv.resolve())
            and Path(info["module"]) == site / "rdc/native_terminal.py"
            and info["native_default_disabled"], "wrong runtime import")
    bytecode = bytecode_inventory(site)
    require(bytecode == {"files": 0, "bytes": 0}, "generated bytecode remains")
    require(all(read_regular(p, cap) == data for p, data, cap in inputs),
            "verified inputs changed during staging")
    receipt = {"scope": "offline_runtime_development_candidate", "manifest_sha256": manifest_pin,
               "release": selected["release"], "host": host, "python": str(py),
               "site": str(site), "dependency_count": len(versions), "exact_versions": True,
               "pip_check": True, "native_default_disabled": True, "feature_scope": feature,
               "v2_imports_verified": feature == "core+v2",
               "runtime_package_count": len(versions)-int("pip" in versions),
               "pinned_bootstrap_pip": versions.get("pip"),
               "publisher_identity_verified": False, "production_release_qualified": False,
               "service_activated": False}
    publish_stage_receipt(destination, receipt)
    stage_raw = read_regular(destination / "stage-receipt.json", MAX_JSON)
    require(canonical(strict_json(stage_raw)) == canonical(receipt), "stage receipt differs")
    result = {"scope": "native_signed_offline_development_stage",
              "manifest_sha256": manifest_pin, "verifier_sha256": verifier_pin,
              "review_key_sha256": key_pin, "signature_sha256": digest(sig),
              "host": host, "release": selected["release"],
              "native_payload_review_verified": True, "verified_payload_files": count,
              "verified_payload_bytes": total, "native_review": review,
              "stage_receipt_sha256": digest(stage_raw), "stage_completed": True,
              "publisher_identity_verified": False, "production_release_qualified": False,
              "install_authorized": False, "service_activated": False}
    publish_receipt(destination, result)
    # Independently audit all directly installed pinned wheel bytes before
    # returning a lean-profile acceptance report.
    from audit_staged_wheels import audit_stage
    audit = audit_stage(destination, bundle / "manifest.json", manifest_pin,
                        digest(read_regular(destination / "signed-native-stage-receipt.json", MAX_JSON)))
    require(audit["wheel_member_audit_state"] == "wheel_members_match",
            "lean installed wheel audit differs")
    return {"scope": "signed_lean_runtime_development_profile", "stage": result,
            "bootstrap_wheel_sha256": bootstrap_pin, "base_python_sha256": base_python_pin,
            "observed_pip": observed_pip, "generated_bytecode": bytecode,
            "launch_flags": ["-I", "-B"], "wheel_audit": audit,
            "install_authorized": False, "production_release_qualified": False}


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("bundle", "destination", "verifier", "signature", "public-key", "bootstrap-wheel"):
        p.add_argument("--" + name, type=Path, required=True)
    for name in ("manifest-sha256", "release", "verifier-sha256", "trusted-review-key-sha256",
                 "bootstrap-sha256", "base-python-sha256"):
        p.add_argument("--" + name, required=True)
    a = p.parse_args()
    try:
        result = stage_lean(bundle=a.bundle, manifest_pin=a.manifest_sha256,
            release_id=a.release, destination=a.destination, verifier=a.verifier,
            verifier_pin=a.verifier_sha256, signature=a.signature, public_key=a.public_key,
            key_pin=a.trusted_review_key_sha256, bootstrap_wheel=a.bootstrap_wheel,
            bootstrap_pin=a.bootstrap_sha256, base_python_pin=a.base_python_sha256)
    except (ValueError, OSError, subprocess.SubprocessError, UnicodeError, RecursionError) as exc:
        print("Lean signed development staging rejected: " + str(exc), file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
