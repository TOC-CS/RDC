"""Deterministic, bounded missing-file delivery format.

This module contains no catalogue, platform selection or network service.
A received envelope is checked against a request recomputed from an
independently reviewed selected manifest and the actual local cache.
"""
import hashlib
import io
import json
import re
import stat
import struct
import zipfile

MAX_REQUEST = 65536
MAX_PAYLOAD = 128 * 1024 * 1024
MAX_RESPONSE = MAX_PAYLOAD + 1024 * 1024
MAX_FILES = 128
HEX64 = re.compile(r"[0-9a-f]{64}")
RELEASE = re.compile(r"[a-z0-9][a-z0-9-]{0,63}")
# The selected manifest validator imposes its additional format-specific rules.
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.+-]{0,159}")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def canonical_request(request):
    require(type(request) is dict and set(request) == {"manifest_sha256", "release", "files"},
            "invalid delivery request fields")
    require(type(request["manifest_sha256"]) is str
            and HEX64.fullmatch(request["manifest_sha256"])
            and type(request["release"]) is str and RELEASE.fullmatch(request["release"]),
            "invalid request identity")
    rows = request["files"]
    require(type(rows) is list and len(rows) <= MAX_FILES, "invalid request file count")
    seen = set()
    size = 0
    for row in rows:
        require(type(row) is dict and set(row) == {"name", "bytes", "sha256"},
                "invalid request file specification")
        name = row["name"]
        require(type(name) is str and NAME.fullmatch(name)
                and not name.endswith((".", " ")) and name.casefold() not in seen
                and type(row["bytes"]) is int and 0 < row["bytes"] <= MAX_PAYLOAD
                and type(row["sha256"]) is str and HEX64.fullmatch(row["sha256"]),
                "invalid or duplicate requested file")
        seen.add(name.casefold())
        size += row["bytes"]
    require(size <= MAX_PAYLOAD, "requested payload too large")
    raw = (json.dumps(request, sort_keys=True, separators=(",", ":"),
                      ensure_ascii=True, allow_nan=False)+"\n").encode("ascii")
    require(len(raw) <= MAX_REQUEST, "request exceeds size bound")
    return raw


def decode_request(raw):
    require(type(raw) is bytes and 0 < len(raw) <= MAX_REQUEST, "invalid request size")
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, "duplicate request field")
            result[key] = value
        return result
    def bad_constant(value):
        raise ValueError("nonfinite request value")
    try:
        request = json.loads(raw.decode("utf-8"), object_pairs_hook=unique,
                             parse_constant=bad_constant)
    except (UnicodeError, RecursionError) as exc:
        raise ValueError("invalid request JSON") from exc
    canonical_request(request)
    return request


def encode_response(request, payload):
    """Write only the request binding and exact requested payloads."""
    binding = canonical_request(request)
    specs = {row["name"]: row for row in request["files"]}
    require(type(payload) is dict and set(payload) == set(specs),
            "response payload differs from request")
    for name, data in payload.items():
        require(type(data) is bytes and len(data) == specs[name]["bytes"]
                and sha(data) == specs[name]["sha256"], "response file digest differs")
    members = {"request.json": binding}
    members.update({"payload/"+name: data for name, data in payload.items()})
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w", compression=zipfile.ZIP_STORED,
                         allowZip64=False) as archive:
        for name, data in sorted(members.items()):
            item = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            item.create_system = 3
            item.external_attr = (stat.S_IFREG | 0o600) << 16
            archive.writestr(item, data)
    result = output.getvalue()
    require(0 < len(result) <= MAX_RESPONSE, "response exceeds size bound")
    return result


def decode_response(raw, request):
    """Read, verify and return bytes; never extract untrusted ZIP paths."""
    binding = canonical_request(request)
    require(type(raw) is bytes and 0 < len(raw) <= MAX_RESPONSE, "invalid response size")
    expected = {"request.json": len(binding)}
    expected.update({"payload/"+row["name"]: row["bytes"] for row in request["files"]})
    local_size = sum(30+len(n)+v for n,v in expected.items())
    central_size = sum(46+len(n) for n in expected)
    require(len(raw) == local_size+central_size+22
            and raw.startswith(b"PK\x03\x04"), "unexpected response framing")
    footer = struct.unpack("<4s4H2IH", raw[-22:])
    require(footer == (b"PK\x05\x06", 0, 0, len(expected), len(expected),
                       central_size, local_size, 0),
            "unexpected response directory bounds")
    payload = {}
    try:
        with zipfile.ZipFile(io.BytesIO(raw), "r") as archive:
            infos = archive.infolist()
            require(not archive.comment and len(infos) == len(expected)
                    and {item.filename for item in infos} == set(expected),
                    "response members differ from exact request")
            for item in infos:
                name = item.filename
                require(item.orig_filename == name and item.create_system == 3
                        and stat.S_ISREG(item.external_attr >> 16)
                        and not item.is_dir() and not item.external_attr & 0x10
                        and item.flag_bits == 0 and not item.extra and not item.comment
                        and item.compress_type == zipfile.ZIP_STORED
                        and item.file_size == item.compress_size == expected[name],
                        "invalid response member metadata")
                with archive.open(item) as stream:
                    data = stream.read(expected[name]+1)
                require(len(data) == expected[name], "truncated response member")
                if name == "request.json":
                    require(data == binding, "response belongs to another request")
                else:
                    payload[name.removeprefix("payload/")] = data
    except (zipfile.BadZipFile, OSError, EOFError, RuntimeError, NotImplementedError) as exc:
        raise ValueError("invalid response ZIP") from exc
    # Exact deterministic framing rejects hidden entries, trailing/prefix data,
    # unknown metadata and ambiguous ZIP encodings. Also verifies every digest.
    require(encode_response(request, payload) == raw, "noncanonical or altered response")
    return payload
