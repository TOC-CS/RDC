"""Central packaging helper for a single reviewed host and release.

The full planning/distribution catalogue remains central. This helper projects
an existing, independently pinned development archive; it does not authorize
installation or establish publisher trust. Never ship this central helper or
the catalogue with the endpoint package.
"""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import stat
import sys
import tarfile
import tempfile

from stage_offline_archive import MAX_ARCHIVE, verify_archive_bytes
from offline_bundle import validate_bundle


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def project_release(raw, archive_pin, manifest_pin, release_id, expected_host, *, compression_level=9):
    """Return exact selected-only tar.gz bytes and central provenance."""
    require(type(expected_host) is dict, "explicit expected host required")
    require(type(compression_level) is int and 1 <= compression_level <= 9,
            "gzip compression level must be an integer from 1 to 9")
    entries, chosen = verify_archive_bytes(
        raw, archive_pin, manifest_pin, release_id, expected_host)
    require(chosen["host"] == expected_host, "target host differs")
    release = chosen["release"]
    manifest = {
        "schema": 1,
        "scope": "offline_runtime_development_candidate",
        "host": chosen["host"],
        "files": chosen["files"],
        "releases": [release],
        "publisher_identity_verified": False,
        "production_release_qualified": False,
    }
    manifest_raw = (json.dumps(manifest, sort_keys=True, separators=(",", ":"))+"\n").encode()
    projected_pin = sha(manifest_raw)
    selected = validate_bundle(manifest_raw, projected_pin, release_id, expected_host)
    require(selected["release"] == release and selected["files"] == chosen["files"],
            "projected release differs")
    payload = {
        "bundle/manifest.json": manifest_raw,
        "bundle/README.txt": (
            "RDC target-specific development payload.\n"
            "One exact host and one selected release; no central catalogue.\n"
            "Obtain independently reviewed archive and manifest pins before use.\n"
            "Use the existing compatible native interpreter and reviewed offline "
            "stager in an owner-private development fixture.\n"
            "No production installation or publisher authority is established.\n"
        ).encode(),
        "bundle/offline_bundle.py": entries["bundle/offline_bundle.py"],
        "bundle/stage_offline_runtime.py": entries["bundle/stage_offline_runtime.py"],
    }
    for spec in chosen["files"]:
        name = "bundle/files/"+spec["name"]
        payload[name] = entries[name]
    buf = io.BytesIO()
    with gzip.GzipFile(fileobj=buf, mode="wb", filename="", mtime=0,
                       compresslevel=compression_level) as gz:
        with tarfile.open(fileobj=gz, mode="w", format=tarfile.PAX_FORMAT) as tar:
            for name, data in sorted(payload.items()):
                item = tarfile.TarInfo(name)
                item.size = len(data)
                item.mode = 0o644
                item.mtime = 0
                item.uid = item.gid = 0
                item.uname = item.gname = ""
                tar.addfile(item, io.BytesIO(data))
    projected = buf.getvalue()
    pin = sha(projected)
    observed, check = verify_archive_bytes(projected, pin, projected_pin, release_id, expected_host)
    require(observed == payload and check == selected, "projected archive verification failed")
    require(len(payload) == 4 + len(chosen["files"]), "unexpected payload inventory")
    report = {
        "scope": "central_target_only_development_package_projection",
        "source_archive_sha256": archive_pin,
        "source_manifest_sha256": manifest_pin,
        "source_archive_bytes": len(raw),
        "archive_sha256": pin,
        "archive_bytes": len(projected),
        "manifest_sha256": projected_pin,
        "host": expected_host,
        "release": release,
        "selected_payload_files": len(chosen["files"]),
        "excluded_payload_files": len(entries)-len(payload),
        "archive_members": len(payload),
        "full_catalog_included": False,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
    }
    if compression_level != 9:
        report["compression_level"] = compression_level
    return projected, report


def publish_new(destination, data, *, size_limit=MAX_ARCHIVE):
    """No-clobber publication of complete bytes on a static local filesystem."""
    destination = Path(destination)
    require(destination.is_absolute() and ".." not in destination.parts,
            "absolute non-traversing destination required")
    for parent in destination.parents:
        require(stat.S_ISDIR(parent.lstat().st_mode), "nonlocal or symlink parent")
    require(not os.path.lexists(destination), "existing destination retained")
    require(type(data) is bytes and 0 < len(data) <= size_limit, "invalid output size")
    fd, temporary = tempfile.mkstemp(prefix=".target-projection-", dir=destination.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        os.link(temporary, destination)
        os.unlink(temporary)
        directory_fd = os.open(destination.parent, os.O_RDONLY | getattr(os, "O_DIRECTORY", 0))
        try:
            os.fsync(directory_fd)
        finally:
            os.close(directory_fd)
    finally:
        if os.path.lexists(temporary):
            os.unlink(temporary)


def requested_payloads(raw, archive_pin, manifest_pin, release_id, expected_host, request, *, review_inputs=None):
    """Central-only exact missing-file response for a pinned target archive.

    The caller already selected the approved development archive/manifest.
    A request cannot select another release, host or arbitrary source file.
    No catalog or unrequested payload is returned.
    """
    require(type(expected_host) is dict, "explicit expected host required")
    entries, chosen = verify_archive_bytes(raw, archive_pin, manifest_pin,
                                           release_id, expected_host)
    doc = json.loads(entries["bundle/manifest.json"])
    require(doc["releases"] == [chosen["release"]], "target-only archive required")
    if review_inputs is not None:
        from review_selected_manifest import review_manifest
        review_manifest(entries["bundle/manifest.json"], manifest_pin, release_id,
                        expected_host, **review_inputs)
    require(type(request) is dict and set(request) == {"manifest_sha256", "release", "files"}
            and request["manifest_sha256"] == manifest_pin and request["release"] == release_id,
            "request must bind the exact selected manifest and release")
    rows = request["files"]
    require(type(rows) is list and len(rows) <= len(chosen["files"]),
            "invalid requested file list")
    specs = {s["name"]: s for s in chosen["files"]}
    delivered = {}
    for row in rows:
        require(type(row) is dict and set(row) == {"name","bytes","sha256"}
                and type(row["name"]) is str and type(row["bytes"]) is int
                and type(row["sha256"]) is str, "invalid requested file spec")
        name = row["name"]
        require(name in specs and row == specs[name] and name not in delivered,
                "request contains unapproved or duplicate file")
        delivered[name] = entries["bundle/files/"+name]
    return delivered


def build_delivery_response(raw, archive_pin, manifest_pin, release_id, expected_host, request_raw, *, review_inputs=None):
    """Serialize only missing files from the explicitly selected pinned archive."""
    from offline_delivery import decode_request, encode_response
    request = decode_request(request_raw)
    payload = requested_payloads(raw, archive_pin, manifest_pin, release_id,
                                 expected_host, request, review_inputs=review_inputs)
    return encode_response(request, payload)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", type=Path, required=True)
    parser.add_argument("--archive-sha256", required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--release", required=True)
    parser.add_argument("--expected-host-json", required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--request", type=Path, help="missing-only request for an already selected target archive")
    parser.add_argument("--compression-level", type=int, choices=range(1,10),
                        help="target projection gzip level; default 9, fast option 1")
    parser.add_argument("--manifest-signature", type=Path)
    parser.add_argument("--review-public-key", type=Path)
    parser.add_argument("--trusted-review-key-sha256")
    args = parser.parse_args()
    try:
        from stage_offline_runtime import read_regular
        def unique(pairs):
            result = {}
            for key, value in pairs:
                require(key not in result, "duplicate host field")
                result[key] = value
            return result
        require(len(args.expected_host_json) <= 4096, "host input too large")
        host = json.loads(args.expected_host_json, object_pairs_hook=unique)
        from review_selected_manifest import load_review_inputs
        review_inputs = load_review_inputs(args.manifest_signature, args.review_public_key,
                                          args.trusted_review_key_sha256)
        raw = read_regular(args.archive, MAX_ARCHIVE)
        if args.request is None:
            require(review_inputs is None, "signed review requires selected delivery request")
            data, report = project_release(raw, args.archive_sha256,
                args.manifest_sha256, args.release, host,
                compression_level=args.compression_level if args.compression_level is not None else 9)
            publish_new(args.output, data)
        else:
            require(args.compression_level is None, "compression level applies only to target projection")
            from offline_delivery import MAX_REQUEST, MAX_RESPONSE
            data = build_delivery_response(raw, args.archive_sha256,
                args.manifest_sha256, args.release, host, read_regular(args.request, MAX_REQUEST),
                review_inputs=review_inputs)
            publish_new(args.output, data, size_limit=MAX_RESPONSE)
            report = {"scope": "central_missing_only_response_development",
                      "response_sha256": sha(data), "response_bytes": len(data),
                      "manifest_sha256": args.manifest_sha256, "release": args.release,
                      "full_catalog_included": False, "install_authorized": False,
                      "production_release_qualified": False}
            if review_inputs is not None:
                report["manifest_review"] = {
                    "scope": "signed_selected_manifest_development_review",
                    "manifest_sha256": args.manifest_sha256,
                    "trusted_key_sha256": review_inputs["trusted_key_sha256"],
                    "signature_verified_under_pinned_key": True,
                    "publisher_identity_verified": False,
                    "production_release_qualified": False,
                    "install_authorized": False,
                }
    except (OSError, ValueError, RecursionError, ImportError) as exc:
        print("Target projection rejected: "+str(exc), file=sys.stderr)
        return 2
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
