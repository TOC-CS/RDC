"""Endpoint-only selected payload reuse for private development fixtures.

The independently reviewed single-release manifest is the trust boundary.
No catalog, network access, service activation or update authority.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import sys

from offline_bundle import validate_bundle
from stage_offline_runtime import actual_host, directory, read_regular

MAX_TOTAL = 128 * 1024 * 1024
MAX_MANIFEST = 524288


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def private_directory(path):
    directory(path)
    info = path.lstat()
    require(info.st_uid == os.getuid() and not info.st_mode & 0o077,
            "owner-private local directory required")


def selected_manifest(raw, pin, release, host):
    require(type(host) is dict, "exact host required")
    selected = validate_bundle(raw, pin, release, host)
    doc = json.loads(raw)
    require(doc["releases"] == [selected["release"]],
            "target-only single-release manifest required")
    require(sum(s["bytes"] for s in selected["files"]) <= MAX_TOTAL,
            "selected payload outside reuse bounds")
    return selected


def read_verified(path, spec):
    try:
        data = read_regular(path, spec["bytes"])
    except (OSError, ValueError) as exc:
        raise ValueError("selected file unavailable or invalid: "+spec["name"]) from exc
    require(len(data) == spec["bytes"] and sha(data) == spec["sha256"],
            "selected file digest differs: "+spec["name"])
    return data


def partition(raw, pin, release, host, cache):
    selected = selected_manifest(raw, pin, release, host)
    private_directory(cache)
    reused, missing = {}, []
    for spec in selected["files"]:
        try:
            reused[spec["name"]] = read_verified(cache/spec["name"], spec)
        except ValueError:
            missing.append(spec)
    return selected, reused, missing


def reuse_report(pin, release, selected, reused, missing):
    return {
        "scope": "target_only_verified_payload_reuse_development",
        "manifest_sha256": pin,
        "release": selected["release"],
        "host": selected["host"],
        "reuse_file_count": len(reused),
        "missing_file_count": len(missing),
        "reuse_payload_bytes": sum(map(len, reused.values())),
        "missing_payload_bytes": sum(s["bytes"] for s in missing),
        "request": {"manifest_sha256": pin, "release": release, "files": missing},
        "stage_completed": False,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
    }


def plan_reuse(raw, pin, release, host, cache):
    """Recheck selected cache files; send only the nested missing-file request."""
    selected, reused, missing = partition(raw, pin, release, host, cache)
    return reuse_report(pin, release, selected, reused, missing)


def disjoint(a, b):
    return not (a.is_relative_to(b) or b.is_relative_to(a))


def write_new(path, data):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "wb") as out:
        out.write(data)
        out.flush()
        os.fsync(out.fileno())


def assemble_bundle(raw, pin, release, host, cache, delivery, fixture_root):
    """Validate the exact delivered subset and copy all bytes into a new bundle.

    Recompute cache validity at assembly. No implicit fetch, overwrite, stage
    or mutation of the cache/delivery roots. Owner-controlled static paths
    only; interrupted output is retained and must be reviewed, not replayed.
    """
    require(os.getuid() != 0, "unprivileged fixture required")
    private_directory(fixture_root)
    private_directory(delivery)
    require(fixture_root.name.startswith("rdc-runtime-fixture-"),
            "private development fixture required")
    from stage_offline_runtime import _FIXTURE
    require(_FIXTURE.fullmatch(fixture_root.name), "invalid fixture name")
    require(disjoint(cache, delivery) and disjoint(cache, fixture_root)
            and disjoint(delivery, fixture_root), "input and fixture roots must be separate")
    selected, reused, missing = partition(raw, pin, release, host, cache)
    expected = {s["name"] for s in missing}
    require({p.name for p in delivery.iterdir()} == expected,
            "delivered file inventory differs from current missing set")
    # Validate all required bytes before making a new output directory.
    payload = dict(reused)
    for spec in missing:
        payload[spec["name"]] = read_verified(delivery/spec["name"], spec)
    require(set(payload) == {s["name"] for s in selected["files"]},
            "incomplete selected payload")
    root = fixture_root/("reuse-input-"+release)
    require(not os.path.lexists(root) and not os.path.lexists(fixture_root/release),
            "existing intake or release retained")
    require(shutil.disk_usage(fixture_root).free >= 1024**3 + sum(map(len, payload.values())),
            "insufficient fixture disk")
    root.mkdir(mode=0o700)
    bundle = root/"bundle"
    bundle.mkdir(mode=0o700)
    files = bundle/"files"
    files.mkdir(mode=0o700)
    write_new(bundle/"manifest.json", raw)
    for name, data in payload.items():
        write_new(files/name, data)
    require(read_regular(bundle/"manifest.json", MAX_MANIFEST)==raw,
            "assembled manifest differs")
    for spec in selected["files"]:
        read_verified(files/spec["name"], spec)
    require({p.name for p in files.iterdir()} == set(payload),
            "assembled inventory differs")
    report = reuse_report(pin, release, selected, reused, missing)
    report.update(bundle_verified=True, verified_payload_files=len(payload),
                  reused_payload_files=len(reused), delivered_payload_files=len(missing),
                  bundle_path=str(bundle))
    return report


def receive_delivery(raw, pin, release, host, cache, response, delivery):
    """Verify a response against the current cache, then create a new delivery.

    The selected manifest pin and reviewed helper are obtained independently.
    No received request, filename or digest establishes release authority.
    """
    from offline_delivery import decode_response
    require(os.getuid() != 0, "unprivileged fixture required")
    require(isinstance(delivery, Path), "delivery path required")
    require(delivery.is_absolute() and ".." not in delivery.parts,
            "absolute non-traversing delivery path required")
    private_directory(delivery.parent)
    require(disjoint(cache, delivery), "cache and delivery must be separate")
    require(not os.path.lexists(delivery), "existing delivery retained")
    selected, reused, missing = partition(raw, pin, release, host, cache)
    request = reuse_report(pin, release, selected, reused, missing)["request"]
    payload = decode_response(response, request)
    require(shutil.disk_usage(delivery.parent).free >= 1024**3 + sum(map(len,payload.values())),
            "insufficient delivery disk")
    # Every byte and the complete request have been checked before creation.
    # An interrupted original may leave partial output. Retain it, never replay.
    delivery.mkdir(mode=0o700)
    for name, data in payload.items():
        write_new(delivery/name, data)
    require({p.name for p in delivery.iterdir()} == set(payload),
            "delivery inventory differs")
    for spec in missing:
        read_verified(delivery/spec["name"], spec)
    return {
        "scope": "verified_missing_only_delivery_development",
        "manifest_sha256": pin,
        "release": release,
        "response_sha256": sha(response),
        "response_bytes": len(response),
        "delivered_payload_files": len(payload),
        "delivered_payload_bytes": sum(map(len,payload.values())),
        "reused_payload_files": len(reused),
        "delivery_verified": True,
        "stage_completed": False,
        "publisher_identity_verified": False,
        "production_release_qualified": False,
        "install_authorized": False,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--manifest-sha256", required=True)
    parser.add_argument("--release", required=True)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--delivery", type=Path)
    parser.add_argument("--fixture-root", type=Path)
    parser.add_argument("--request-only", action="store_true")
    parser.add_argument("--response", type=Path)
    parser.add_argument("--manifest-signature", type=Path)
    parser.add_argument("--review-public-key", type=Path)
    parser.add_argument("--trusted-review-key-sha256")
    args = parser.parse_args()
    try:
        require(os.getuid()!=0 and sys.platform in ("darwin","linux"),
                "unprivileged native host required")
        host = actual_host()
        raw = read_regular(args.manifest, MAX_MANIFEST)
        values = (raw, args.manifest_sha256, args.release, host, args.cache)
        from review_selected_manifest import load_review_inputs, review_manifest
        review_inputs = load_review_inputs(args.manifest_signature, args.review_public_key,
                                          args.trusted_review_key_sha256)
        review = None
        if review_inputs is not None:
            review = review_manifest(raw, args.manifest_sha256, args.release, host, **review_inputs)
        if args.response is not None:
            from offline_delivery import MAX_RESPONSE
            require(args.delivery is not None and args.fixture_root is None and not args.request_only,
                    "response reception requires only a new delivery directory")
            result = receive_delivery(*values, read_regular(args.response, MAX_RESPONSE), args.delivery)
        else:
            require((args.delivery is None)==(args.fixture_root is None),
                    "delivery and fixture root must be provided together")
            require(not args.request_only or args.delivery is None,
                    "request-only cannot assemble a bundle")
            result = (plan_reuse(*values) if args.delivery is None else
                      assemble_bundle(*values, args.delivery, args.fixture_root))
            if args.request_only:
                result = result["request"]
        if review is not None and not args.request_only:
            result["manifest_review"] = review
    except (OSError, ValueError, RecursionError, ImportError) as exc:
        print("Payload reuse rejected: "+str(exc), file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
