"""Signed selected Windows archive intake and development-only staging.

Independently authenticate the initial verifier, launcher/helpers and interpreter
before executing them. No production trust, ACL, activation or release authority.
Static owner-controlled local inputs only; no hostile concurrent filesystem
replacement guarantee. The native path requires an already-reviewed interpreter.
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

def load_isolated_helpers():
    # -I deliberately excludes the script directory from sys.path. Load
    # only the two independently reviewed sibling modules from exact bytes,
    # without adding a directory to the interpreter's import search path.
    from types import ModuleType
    root = Path(__file__).absolute().parent
    for parent in (root, *root.parents):
        info = parent.lstat()
        if not stat.S_ISDIR(info.st_mode) or getattr(info, "st_file_attributes", 0) & 0x400:
            raise ValueError("nonordinary helper directory")
    pins = (
        ("windows_offline_qa", "d5c1f24fa0228dd2db43666e03510efe9003eae2ea0cc254c85aaa01ed0debcc"),
        ("project_windows_selected", "1a28738ca825ee15a6fbeff4061df7691cd8adbc54d5447c292acf2cf0515c9e"),
    )
    # Check both files before executing either module.
    reviewed = []
    for name, pin in pins:
        path = root/(name+".py")
        before = path.lstat()
        if (not stat.S_ISREG(before.st_mode) or getattr(before,"st_file_attributes",0)&0x400
                or not 0 < before.st_size <= 1024*1024 or name in sys.modules):
            raise ValueError("invalid isolated helper input")
        with path.open("rb") as stream:
            data = stream.read(1024*1024+1)
        after = path.lstat()
        identity = lambda m: (m.st_dev,m.st_ino,m.st_mode,m.st_size,m.st_mtime_ns,m.st_ctime_ns)
        if (identity(before) != identity(after) or len(data) != before.st_size
                or hashlib.sha256(data).hexdigest() != pin):
            raise ValueError("isolated helper digest mismatch")
        reviewed.append((name,path,data))
    for name,path,data in reviewed:
        module = ModuleType(name)
        module.__file__ = str(path)
        sys.modules[name] = module
        exec(compile(data,str(path),"exec"),module.__dict__)
    return sys.modules["project_windows_selected"], sys.modules["windows_offline_qa"]


if __name__ == "__main__" and sys.flags.isolated:
    try:
        project, qa = load_isolated_helpers()
    except (ValueError,OSError,ImportError) as exc:
        print("Signed Windows development intake rejected: "+str(exc),file=sys.stderr)
        raise SystemExit(2)
else:
    import project_windows_selected as project
    import windows_offline_qa as qa

HEX = re.compile(r"[0-9a-f]{64}")
MAX_VERIFIER = 8 * 1024 * 1024
MAX_DESCRIPTOR = 16384
RECEIPT = "signed-windows-stage-receipt.json"


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def require(ok, message):
    if not ok:
        raise ValueError(message)


def local_directory(path):
    require(path.is_absolute() and ".." not in path.parts, "absolute local path required")
    if sys.platform == "win32":
        qa.windows_local_directory(path)
    else:
        for part in (path, *path.parents):
            require(stat.S_ISDIR(part.lstat().st_mode), "nonordinary local directory")


def input_bytes(path, limit):
    local_directory(path.parent)
    return qa.read_regular(path, limit)


def review_signed(*, archive, descriptor, signature, public_key, verifier,
                  descriptor_pin, key_pin, verifier_pin):
    """Read-only signed archive and inner selected inventory review."""
    require(all(type(p) is str and HEX.fullmatch(p)
                for p in (descriptor_pin, key_pin, verifier_pin)), "independent lowercase digest pins required")
    raw = input_bytes(descriptor, MAX_DESCRIPTOR)
    key = input_bytes(public_key, 32)
    sig = input_bytes(signature, 64)
    executable = input_bytes(verifier, MAX_VERIFIER)
    require(sha(raw) == descriptor_pin, "independent descriptor pin differs")
    require(len(key) == 32 and sha(key) == key_pin and len(sig) == 64,
            "review key or signature input differs")
    require(0 < len(executable) <= MAX_VERIFIER and sha(executable) == verifier_pin
            and os.access(verifier, os.X_OK), "independent verifier pin or mode differs")
    d = qa.strict_json(raw)
    require(project.canonical(d) == raw, "noncanonical selected descriptor")
    # Only path admission precedes authentication; do not read or unpack
    # archive bytes before the pinned native verifier accepts its signature.
    local_directory(archive.parent)
    cmd = [str(verifier), "--descriptor", str(descriptor), "--descriptor-sha256", descriptor_pin,
           "--signature", str(signature), "--review-public-key", str(public_key),
           "--trusted-review-key-sha256", key_pin, "--archive", str(archive)]
    if sys.platform == "win32":
        systemroot = Path(os.environ["SystemRoot"])
        local_directory(systemroot / "System32")
        env = {"SystemRoot": str(systemroot), "WINDIR": str(systemroot),
               "PATH": str(systemroot / "System32")}
    else:
        env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "LANG": "C"}
    result = subprocess.run(cmd, cwd=verifier.parent, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, timeout=60, check=False)
    require(result.returncode == 0 and result.stderr == b"" and 0 < len(result.stdout) <= MAX_DESCRIPTOR,
            "signed archive verifier rejected")
    review = qa.strict_json(result.stdout)
    expected = {
        "scope": "windows_x64_signed_archive_development_review",
        "target_os": "windows", "target_arch": "x86_64", "intended_python": [3,14,10],
        "descriptor_sha256": descriptor_pin, "trusted_key_sha256": key_pin,
        "archive_sha256": d["archive_sha256"], "archive_bytes": d["archive_bytes"],
        "selected_manifest_sha256": d["manifest_sha256"],
        "runtime_source_revision": project.REVISION,
        "source_archive_sha256": qa.ARCHIVE_SHA, "source_manifest_sha256": qa.MANIFEST_SHA,
        "declared_archive_members": 37, "declared_locked_distributions": 32,
        "declared_runtime_members": 2208,
        "signature_verified_under_pinned_key": True, "archive_digest_verified": True,
        "native_windows_host_observed": False, "native_execution_verified": False,
        "python_requirement_observed": False, "inner_archive_inventory_verified": False,
        "publisher_identity_verified": False, "production_release_qualified": False,
        "install_authorized": False,
    }
    require(project.canonical(review) == project.canonical(expected),
            "verifier report differs from exact selected descriptor")
    archive_raw = input_bytes(archive, qa.MAX_ARCHIVE)
    entries, runtime, locked = project.review_projected(archive_raw, d)
    require(len(entries) == 37 and len(runtime) == 2208 and len(locked) == 32,
            "selected Windows runtime inventory differs")
    for path, original, limit in ((descriptor, raw, MAX_DESCRIPTOR), (public_key, key, 32),
                                  (signature, sig, 64), (verifier, executable, MAX_VERIFIER)):
        require(input_bytes(path, limit) == original, "signed review input changed")
    report = {
        "scope": "windows_x64_signed_selected_intake_development",
        "archive_sha256": d["archive_sha256"], "manifest_sha256": d["manifest_sha256"],
        "descriptor_sha256": descriptor_pin, "review_key_sha256": key_pin,
        "signature_sha256": sha(sig), "verifier_sha256": verifier_pin,
        "archive_bytes": len(archive_raw), "archive_members": len(entries),
        "runtime_members": len(runtime), "locked_distributions": len(locked),
        "signed_archive_verified": True, "inner_archive_inventory_verified": True,
        "archive_review": review, "full_catalog_included": False,
        "native_windows_execution_verified": False, "stage_completed": False,
        "publisher_identity_verified": False, "acl_verified": False,
        "production_release_qualified": False, "install_authorized": False,
        "service_activated": False, "durable_stage_receipt_qualified": False,
    }
    return report, entries, runtime, locked


def publish_receipt(destination, report):
    """Publish a complete new receipt; no replacement or power-loss claim."""
    fd, temp = tempfile.mkstemp(prefix=".signed-windows-stage-", dir=destination)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(project.canonical(report))
            stream.flush()
            os.fsync(stream.fileno())
        os.link(temp, destination / RECEIPT)
    finally:
        if os.path.lexists(temp):
            os.unlink(temp)


def native_stage(*, runtime_root, fixture_root, acknowledged=False, **inputs):
    require(sys.platform == "win32" and acknowledged is True,
            "native Windows and external executable, publisher and private ACL review required")
    qa.non_elevated_windows()
    runtime_root = qa.windows_local_directory(runtime_root)
    fixture_root = qa.windows_local_directory(fixture_root)
    qa.distinct_roots(runtime_root, fixture_root)
    require(re.fullmatch(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}", fixture_root.name),
            "dedicated private fixture required")
    require(sys.implementation.name == "cpython" and tuple(sys.version_info[:3]) == (3,14,10)
            and sys.flags.isolated and sys.dont_write_bytecode,
            "run independently reviewed CPython 3.14.10 with -I -B")
    require(Path(sys.executable).resolve() == (runtime_root/"python.exe").resolve()
            and sys.prefix == sys.base_prefix, "wrong interpreter")
    require(inputs["verifier"].suffix.lower() == ".exe", "native Windows verifier required")
    destination = fixture_root/"baseline"
    require(not os.path.lexists(destination), "new release directory required")
    report, entries, runtime, locked = review_signed(**inputs)
    # The caller has authenticated this interpreter before launch. Verify the
    # complete extracted runtime tree again before executing any child process.
    qa.verify_runtime_tree(runtime_root, runtime)
    observation = qa.load_pinned_probe(entries[project.PROBE]).observe_windows(fixture_root)
    host = observation["host"]
    require(host["arch"] == "x86_64" and host["bits"] == 64 and observation["python"] == [3,14,10]
            and host["version"][0] >= 10 and host["ram_mib"] >= 2048 and host["disk_mib"] >= 4096,
            "unsupported native Windows host or resources")
    systemroot = qa.windows_local_directory(Path(os.environ["SystemRoot"]))
    qa.windows_local_directory(systemroot/"System32")
    # Same private stage command sequence and exact resolver checks as the
    # historical QA driver; its pinned archive and implementation stay intact.
    destination.mkdir()
    files = destination/"verified-files"
    logs, temp, home = (destination/n for n in ("logs","temp","home"))
    for folder in (files, logs, temp, home):
        folder.mkdir()
    for name, data in entries.items():
        if name.startswith("payload/files/"):
            target = files/name.removeprefix("payload/files/")
            with target.open("xb") as stream:
                stream.write(data)
                stream.flush()
                os.fsync(stream.fileno())
            require(qa.read_regular(target, len(data)) == data, "staged bytes mismatch")
    env = {"SystemRoot":str(systemroot),"WINDIR":str(systemroot),"PATH":str(systemroot/"System32"),
           "HOME":str(home),"USERPROFILE":str(home),"APPDATA":str(home),"LOCALAPPDATA":str(home),
           "TEMP":str(temp),"TMP":str(temp),"PIP_CONFIG_FILE":os.devnull,"PIP_NO_INDEX":"1",
           "PIP_DISABLE_PIP_VERSION_CHECK":"1","PYTHONNOUSERSITE":"1","PYTHONDONTWRITEBYTECODE":"1"}
    for label, argv in qa.stage_commands(runtime_root/"python.exe", destination, files/"windows-x64-core-v2.lock"):
        result = subprocess.run(argv, cwd=destination, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, check=False, timeout=180)
        with (logs/(label+".log")).open("xb") as stream:
            stream.write(result.stdout+result.stderr)
        require(result.returncode == 0, "QA subprocess failed: "+label)
        if label == "venv":
            qa.windows_local_directory(destination/"venv")
            qa.windows_local_directory(destination/"venv"/"Scripts")
            require("include-system-site-packages = false" in (destination/"venv"/"pyvenv.cfg").read_text().lower(),
                    "venv not isolated")
        if label == "pip-version":
            require(result.stdout.strip() == b"26.2.2", "wrong bundled pip")
        if label == "resolve":
            qa.check_resolution(qa.strict_json(qa.read_regular(destination/"resolution.json", 2*1024*1024)), locked)
        if label == "imports":
            observed = qa.strict_json(result.stdout)
            versions = observed["versions"]
            actual = {qa.canonical(n):v for n,v in versions.items()}
            require(len(actual) == len(versions) and actual == {n:r["version"] for n,r in locked.items()},
                    "installed inventory mismatch")
            require(Path(observed["prefix"]).resolve() == (destination/"venv").resolve()
                    and Path(observed["site"]).resolve().is_relative_to((destination/"venv").resolve()),
                    "runtime path mismatch")
    report.update(scope="windows_x64_signed_selected_stage_development", host=observation,
                  stage_completed=True, native_windows_execution_verified=True,
                  offline_resolution_verified=True, native_imports_verified=True,
                  fresh_stdio_mcp_qualification=False)
    publish_receipt(destination, report)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("archive","descriptor","signature","public-key","verifier"):
        parser.add_argument("--"+name, type=Path, required=True)
    for name in ("descriptor-sha256","trusted-review-key-sha256","verifier-sha256"):
        parser.add_argument("--"+name, required=True)
    parser.add_argument("--stage", action="store_true")
    parser.add_argument("--runtime-root", type=Path)
    parser.add_argument("--fixture-root", type=Path)
    parser.add_argument("--acknowledge-reviewed-private-fixture", action="store_true")
    a = parser.parse_args()
    inputs = dict(archive=a.archive,descriptor=a.descriptor,signature=a.signature,
                  public_key=a.public_key,verifier=a.verifier,descriptor_pin=a.descriptor_sha256,
                  key_pin=a.trusted_review_key_sha256,verifier_pin=a.verifier_sha256)
    try:
        if a.stage:
            require(a.runtime_root is not None and a.fixture_root is not None,
                    "missing native stage inputs")
            report = native_stage(**inputs, runtime_root=a.runtime_root, fixture_root=a.fixture_root,
                                  acknowledged=a.acknowledge_reviewed_private_fixture)
        else:
            require(a.runtime_root is None and a.fixture_root is None and
                    not a.acknowledge_reviewed_private_fixture, "stage options require --stage")
            report, _, _, _ = review_signed(**inputs)
    except (ValueError,OSError,KeyError,TypeError,AttributeError,RecursionError,subprocess.SubprocessError) as exc:
        print("Signed Windows development intake rejected: "+str(exc), file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2))
    return 0


if __name__=="__main__":
    raise SystemExit(main())
