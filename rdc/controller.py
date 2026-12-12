"""Fixed native-wheel delegates for the qualified controller payload."""
import hashlib
import json
import os
from pathlib import Path
import platform
import stat
import sys

_SCHEMA = 1
_MAX_FILE_BYTES = 256 * 1024 * 1024
_MAX_METADATA_BYTES = 1024 * 1024
_EXPECTED_MODES = {
    "rdc-core-route": 0o700,
    "rdc-device-check": 0o700,
    "rdc-storage": 0o700,
    "rdc-install-verify": 0o700,
    "device.py": 0o700,
    "device_results.py": 0o600,
    "installer.py": 0o700,
    "nearby.py": 0o600,
    "profiles.json": 0o600,
}
_METADATA_FIELDS = frozenset({"schema", "system", "machine", "inputs_sha256", "package_manifest_sha256", "files"})
_RECORD_FIELDS = frozenset({"sha256", "bytes", "mode"})
_NATIVE_FIELDS = frozenset({"system", "machine", "sha256", "inputs_sha256"})
_EXECUTABLES = frozenset({"rdc-core-route", "rdc-device-check", "rdc-storage", "rdc-install-verify"})
_NATIVE_DIR = Path(__file__).resolve().parent / "native"
_PAYLOAD_DIR = _NATIVE_DIR / "controller"
_METADATA_PATH = _NATIVE_DIR / "controller-build.json"


def _fail(message):
    raise SystemExit("rdc controller: " + message)


def _is_digest(value):
    return type(value) is str and len(value) == 64 and all(c in "0123456789abcdef" for c in value)


def _read_regular(path, limit, executable=False):
    flags = os.O_RDONLY | getattr(os, "O_NOFOLLOW", 0) | getattr(os, "O_NONBLOCK", 0)
    try:
        fd = os.open(path, flags)
    except OSError:
        _fail("missing or linked payload: %s" % path)
    try:
        info = os.fstat(fd)
        if not stat.S_ISREG(info.st_mode):
            _fail("payload is not a regular file: %s" % path)
        if stat.S_IMODE(info.st_mode) & 0o7022:
            _fail("unsafe installed payload mode: %s" % path)
        if executable and (not info.st_mode & 0o111 or not os.access(path, os.X_OK)):
            _fail("native helper is not executable: %s" % path)
        if info.st_size > limit:
            _fail("payload is too large: %s" % path)
        with os.fdopen(fd, "rb", closefd=False) as stream:
            data = stream.read(limit + 1)
    finally:
        os.close(fd)
    if len(data) != info.st_size:
        _fail("payload changed while read: %s" % path)
    return data


def _no_duplicates(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate JSON key")
        result[key] = value
    return result


def _load_json(path):
    raw = _read_regular(path, _MAX_METADATA_BYTES)
    try:
        return json.loads(raw.decode("utf-8"), object_pairs_hook=_no_duplicates)
    except (UnicodeDecodeError, ValueError):
        _fail("invalid metadata JSON: %s" % path)


def _checked_payload():
    if sys.platform != "darwin" or platform.machine() not in ("arm64", "x86_64"):
        _fail("unsupported platform")
    if _NATIVE_DIR.is_symlink() or not _NATIVE_DIR.is_dir():
        _fail("native metadata directory is missing or linked")
    if _PAYLOAD_DIR.is_symlink() or not _PAYLOAD_DIR.is_dir():
        _fail("controller payload directory is missing or linked")
    for directory in (_NATIVE_DIR, _PAYLOAD_DIR):
        if stat.S_IMODE(directory.stat().st_mode) & 0o7022:
            _fail("unsafe installed payload directory mode")
    try:
        names = set()
        with os.scandir(_PAYLOAD_DIR) as entries:
            for entry in entries:
                if entry.name not in _EXPECTED_MODES and entry.name != "__pycache__":
                    _fail("controller payload inventory is not the fixed nine files")
                names.add(entry.name)
    except OSError:
        _fail("unable to list controller payload")
    if not set(_EXPECTED_MODES) <= names:
        _fail("controller payload inventory is not the fixed nine files")
    extra = names - set(_EXPECTED_MODES)
    if extra - {"__pycache__"}:
        _fail("controller payload inventory is not the fixed nine files")
    if "__pycache__" in extra:
        cache = _PAYLOAD_DIR / "__pycache__"
        if cache.is_symlink() or not cache.is_dir():
            _fail("controller payload inventory is not the fixed nine files")
    meta = _load_json(_METADATA_PATH)
    if type(meta) is not dict or set(meta) != _METADATA_FIELDS:
        _fail("controller metadata is not closed")
    if type(meta["schema"]) is not int or meta["schema"] != _SCHEMA:
        _fail("unsupported controller metadata schema")
    if type(meta["system"]) is not str or meta["system"] != sys.platform:
        _fail("controller metadata platform mismatch")
    if type(meta["machine"]) is not str or meta["machine"] != platform.machine():
        _fail("controller metadata machine mismatch")
    if not _is_digest(meta["inputs_sha256"]):
        _fail("invalid controller inputs digest")
    native_meta = _load_json(_NATIVE_DIR / "connect-build.json")
    if type(native_meta) is not dict or set(native_meta) != _NATIVE_FIELDS:
        _fail("Connect metadata is not closed")
    if (type(native_meta["system"]) is not str or native_meta["system"] != sys.platform
            or type(native_meta["machine"]) is not str or native_meta["machine"] != platform.machine()):
        _fail("Connect metadata platform mismatch")
    if not _is_digest(native_meta["sha256"]) or not _is_digest(native_meta["inputs_sha256"]):
        _fail("invalid Connect metadata digest")
    if native_meta["inputs_sha256"] != meta["inputs_sha256"]:
        _fail("controller and Connect source bindings differ")
    if not _is_digest(meta["package_manifest_sha256"]):
        _fail("invalid controller manifest digest")
    files = meta["files"]
    if type(files) is not dict or set(files) != set(_EXPECTED_MODES):
        _fail("controller metadata inventory is not the fixed nine files")
    for name, expected_mode in _EXPECTED_MODES.items():
        record = files[name]
        if type(record) is not dict or set(record) != _RECORD_FIELDS:
            _fail("invalid controller metadata record: %s" % name)
        if not _is_digest(record["sha256"]):
            _fail("invalid controller payload digest: %s" % name)
        if type(record["bytes"]) is not int or not 0 <= record["bytes"] <= _MAX_FILE_BYTES:
            _fail("invalid controller payload size: %s" % name)
        if type(record["mode"]) is not int or record["mode"] != expected_mode:
            _fail("invalid controller payload mode: %s" % name)
    for name, record in files.items():
        data = _read_regular(_PAYLOAD_DIR / name, record["bytes"], executable=name in _EXECUTABLES)
        if len(data) != record["bytes"] or hashlib.sha256(data).hexdigest() != record["sha256"]:
            _fail("changed controller payload: %s" % name)
    return _PAYLOAD_DIR


def _delegate(script_name):
    if script_name not in ("installer.py", "device.py"):
        _fail("invalid delegate")
    payload = _checked_payload()
    env = os.environ.copy()
    env["RDC_BIN"] = str(payload)
    # Ignore unchecked sibling bytecode while preserving normal source imports.
    argv = [sys.executable, "-B", "-X", "pycache_prefix=" + os.devnull,
            str(payload / script_name)] + sys.argv[1:]
    os.execve(sys.executable, argv, env)


def install_main():
    _delegate("installer.py")


def device_main():
    _delegate("device.py")
