import hashlib
import json
import re

_SCOPE = "offline_runtime_development_candidate"
_U32 = 4_294_967_295
_HEX40 = re.compile(r"[0-9a-f]{40}")
_HEX64 = re.compile(r"[0-9a-f]{64}")
_ID = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,62}[a-z0-9])?")
_NAME = re.compile(r"[^\W_](?:[\w.-]{0,158}[^\W_])?", re.ASCII)
_RESERVED = {"CON", "PRN", "AUX", "NUL"} | {
    f"{p}{i}" for p in ("COM", "LPT") for i in range(1, 10)}
_FIELDS = {
    "schema", "scope", "host", "files", "releases",
    "publisher_identity_verified", "production_release_qualified"}


def _require(condition):
    if not condition:
        raise ValueError


def _matches(value, pattern):
    return type(value) is str and pattern.fullmatch(value) is not None


def _object(value, fields):
    return type(value) is dict and set(value) == set(fields)


def _integer(value, low, high):
    return type(value) is int and low <= value <= high


def _valid_name(value):
    if type(value) is not str or not 1 <= len(value) <= 160:
        return False
    if (_NAME.fullmatch(value) is None or ".." in value
            or value.split(".", 1)[0].upper() in _RESERVED):
        return False
    return value.endswith((".whl", ".lock"))


def _valid_host(value):
    if type(value) is not dict:
        return False
    common = {"os", "arch", "version", "python"}
    if not all(
        type(value.get(key)) is list and len(value[key]) == 3
        and all(_integer(n, 0, _U32) for n in value[key])
        for key in ("version", "python")
    ):
        return False
    if value.get("os") == "macos":
        return _object(value, common) and value["arch"] in ("arm64", "x86_64")
    if value.get("os") != "linux" or not _object(value, common | {
        "kernel_release", "libc", "libc_version", "distribution_id", "distribution_version"
    }):
        return False
    if value["arch"] not in ("x86_64", "aarch64") or value["libc"] != "glibc":
        return False
    if type(value["kernel_release"]) is not str or len(value["kernel_release"]) > 160:
        return False
    kernel = re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)(?:[-+._][A-Za-z0-9.+_-]*)?", value["kernel_release"])
    return bool(kernel and list(map(int,kernel.groups())) == value["version"]
        and type(value["libc_version"]) is list and len(value["libc_version"]) == 2
        and all(_integer(n, 0, _U32) for n in value["libc_version"])
        and all(type(value[k]) is str and re.fullmatch(r"[A-Za-z0-9._-]{1,80}",value[k])
                for k in ("distribution_id", "distribution_version")))

def _valid_file(row):
    if not _object(row, {"name", "bytes", "sha256"}):
        return False
    size = row["bytes"]
    return (_valid_name(row["name"]) and _integer(size, 1, 268_435_456)
            and _matches(row["sha256"], _HEX64))


def _validate(raw, trusted_sha256, release_id, host):
    _require(type(raw) is bytes and 1 <= len(raw) <= 524_288)
    _require(_matches(trusted_sha256, _HEX64))
    _require(hashlib.sha256(raw).hexdigest() == trusted_sha256)
    _require(_matches(release_id, _ID) and _valid_host(host))

    def no_duplicates(pairs):
        result = {}
        for key, value in pairs:
            _require(key not in result)
            result[key] = value
        return result

    document = json.loads(
        raw.decode("utf-8"), object_pairs_hook=no_duplicates,
        parse_constant=lambda _: _require(False))
    _require(_object(document, _FIELDS))
    _require(
        _integer(document["schema"], 1, 1) and document["scope"] == _SCOPE
        and document["publisher_identity_verified"] is False
        and document["production_release_qualified"] is False)
    manifest_host = document["host"]
    _require(_valid_host(manifest_host) and manifest_host == host)

    rows = document["files"]
    _require(type(rows) is list and 1 <= len(rows) <= 128)
    files, folded, total = {}, set(), 0
    for row in rows:
        _require(_valid_file(row))
        name, key = row["name"], row["name"].lower()
        _require(key not in folded)
        folded.add(key)
        files[name] = row
        total += row["bytes"]
    _require(total <= 1_073_741_824)

    rows = document["releases"]
    _require(type(rows) is list and 1 <= len(rows) <= 4)
    ids, referenced, selected = set(), set(), None
    for release in rows:
        _require(_object(release, {"id", "revision", "wheel", "lock", "files"}))
        rid = release["id"]
        _require(_matches(rid, _ID) and rid not in ids)
        ids.add(rid)
        _require(_matches(release["revision"], _HEX40))
        wheel, lock, names = release["wheel"], release["lock"], release["files"]
        _require(
            (_valid_name(wheel) and wheel.endswith(".whl")
             and _valid_name(lock) and lock.endswith(".lock")))
        _require(
            type(names) is list and 2 <= len(names) <= 128 and all(type(n) is str for n in names)
            and len(set(names)) == len(names)
            and wheel in names and lock in names)
        _require(all(
            n in files and (n in (wheel, lock) or n.endswith(".whl"))
            for n in names))
        referenced.update(names)
        if rid == release_id:
            selected = release
    _require(referenced == set(files) and selected is not None)
    return {
        "host": manifest_host, "release": selected,
        "files": [files[name] for name in selected["files"]],
        "manifest_sha256": trusted_sha256, "scope": _SCOPE,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
    }


def validate_bundle(raw: bytes, trusted_sha256: str, release_id: str,
                    host: dict) -> dict:
    try:
        return _validate(raw, trusted_sha256, release_id, host)
    except (ValueError, UnicodeError, RecursionError):
        raise ValueError("invalid bundle") from None
