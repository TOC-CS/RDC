"""Compact, central-only Windows development transport projection.

Never executes or extracts code. The historical V1 archive, native verifier,
and installer remain unchanged. This V2 candidate is not native-qualified.
Only optional HTML documentation and an exactly duplicated bootstrap wheel
are omitted. All other original runtime and dependency bytes are preserved.
"""
import argparse
import io
import json
from pathlib import Path
import stat
import sys
import zipfile

import windows_offline_qa as qa
import project_windows_selected as v1

SCOPE = "windows_x64_compact_runtime_development_candidate"
DESCRIPTOR_SCOPE = "windows_x64_compact_archive_development_review"
RUNTIME_NAME = "runtime/python-3.14.10-amd64-compact.zip"
PIP_NAME = "payload/files/pip-26.2.2-py3-none-any.whl"
EMBEDDED_PIP = "Lib/ensurepip/_bundled/pip-26.2.2-py3-none-any.whl"
DOC_LEGAL = frozenset({"Doc/html/license.html", "Doc/html/copyright.html"})
REQUIRED_RUNTIME = frozenset({
    "python.exe", "python314.dll", "LICENSE.txt", "Lib/venv/__init__.py",
    EMBEDDED_PIP, *DOC_LEGAL,
})
README = (
    "RDC Windows x64 compact offline development package, schema 2.\n"
    "Exact historical runtime and core+v2 lock, with optional HTML manual omitted.\n"
    "Root runtime license and documentation license/copyright are retained.\n"
    "Bootstrap pip is stored once in the runtime; materialize its exact bytes\n"
    "into the wheelhouse before lock validation or installation.\n"
    "Native Windows execution and publisher signing remain unqualified.\n"
    "Central review requires the exact independently pinned historical source.\n"
    "Do not feed this distinct package to the V1 native verifier or stager.\n"
).encode()
require = qa.require
sha = qa.sha
canonical = v1.canonical


def checked_entries(entries):
    require(type(entries) is dict and 0 < len(entries) <= 3000, "entry count")
    names, dirs, files = {}, set(), set()
    total = 0
    for name, data in entries.items():
        parts = qa.safe_member(name)
        require(type(data) is bytes and len(data) <= qa.MAX_TOTAL, "invalid file bytes")
        total += len(data)
        require(total <= qa.MAX_TOTAL, "expanded archive bound")
        for i in range(1, len(parts)+1):
            path = "/".join(parts[:i])
            key = path.casefold()
            require(names.setdefault(key, path) == path, "case-insensitive alias")
            if i < len(parts):
                require(key not in files, "file/directory collision")
                dirs.add(key)
            else:
                require(key not in dirs and key not in files, "file/directory collision")
                files.add(key)
    return entries


def runtime_subset(runtime):
    checked_entries(runtime)
    require(REQUIRED_RUNTIME <= set(runtime), "required runtime components absent")
    # Only this exact previously reviewed HTML documentation subtree is optional.
    # The runtime license and both documentation legal pages remain intact.
    return {n: data for n, data in runtime.items()
            if not n.startswith("Doc/html/") or n in DOC_LEGAL}


def embedded_bootstrap(runtime, payload):
    require(EMBEDDED_PIP in runtime and PIP_NAME in payload
            and type(runtime[EMBEDDED_PIP]) is bytes and runtime[EMBEDDED_PIP]
            and runtime[EMBEDDED_PIP] == payload[PIP_NAME],
            "bootstrap wheel is not an exact duplicate")
    return runtime[EMBEDDED_PIP]


def encode_zip(entries, *, fast):
    checked_entries(entries)
    output = io.BytesIO()
    with zipfile.ZipFile(output, "w", allowZip64=False) as archive:
        for name, data in sorted(entries.items()):
            # Inner archives are already compressed. Store them directly to
            # avoid a second compression/decompression pass at delivery.
            if not data and name in ("manifest.json", "README.txt"):
                raise ValueError("empty metadata")
            info = zipfile.ZipInfo(name, date_time=(2026, 12, 7, 0, 0, 0))
            info.create_system = 3
            info.external_attr = (stat.S_IFREG | 0o600) << 16
            info.compress_type = (zipfile.ZIP_STORED
                                  if fast and name.endswith((".zip", ".whl"))
                                  else zipfile.ZIP_DEFLATED)
            archive.writestr(info, data, compresslevel=6)
    raw = output.getvalue()
    require(0 < len(raw) <= qa.MAX_ARCHIVE, "archive output bound")
    return raw


def source_parts(source):
    entries, runtime, locked = qa.review_payload(source)
    require(len(runtime) == 2208 and len(locked) == 32, "historical source closure differs")
    payload = {n: data for n, data in entries.items()
               if n.startswith("payload/files/") or n == v1.PROBE}
    pip = embedded_bootstrap(runtime, payload)
    require(sha(pip) == locked["pip"]["sha256"], "bootstrap lock differs")
    del payload[PIP_NAME]
    payload["README.txt"] = README
    retained = runtime_subset(runtime)
    removed = set(runtime) - set(retained)
    require(removed and all(n.startswith("Doc/html/") and n not in DOC_LEGAL for n in removed),
            "unexpected runtime omission")
    return payload, runtime, retained, locked, pip


def manifest_for(payload, runtime, retained, pip):
    checked_entries(payload)
    require(RUNTIME_NAME in payload and PIP_NAME not in payload, "compact inventory differs")
    wheels = {n for n in payload if v1.WHEEL.fullmatch(n)}
    require(len(wheels) == 31 and set(payload) == wheels | {
        RUNTIME_NAME, qa.LOCK_NAME, v1.PROBE, "README.txt"},
        "compact exact outer inventory required")
    require(len(runtime) == 2208 and len(retained) < len(runtime), "runtime projection differs")
    removed = set(runtime) - set(retained)
    require(retained == runtime_subset(runtime), "retained runtime bytes differ")
    return {
        "schema": 2, "scope": SCOPE, "os": "windows", "arch": "x86_64",
        "python": [3,14,10], "feature_scope": "core+v2",
        "runtime_source_revision": v1.REVISION,
        "source_archive_sha256": qa.ARCHIVE_SHA,
        "source_manifest_sha256": qa.MANIFEST_SHA,
        "source_runtime_sha256": qa.RUNTIME_SHA,
        "source_runtime_members": len(runtime),
        "runtime_members": len(retained),
        "omitted_html_documentation_members": len(removed),
        "omitted_html_documentation_bytes": sum(len(runtime[n]) for n in removed),
        "bootstrap_pip": {"wheel": PIP_NAME, "embedded_path": EMBEDDED_PIP,
                          "bytes": len(pip), "sha256": sha(pip)},
        "locked_distributions": 32,
        "native_execution_verified": False, "publisher_identity_verified": False,
        "production_release_qualified": False, "install_authorized": False,
        "members": {n: {"bytes": len(data), "sha256": sha(data)}
                    for n, data in sorted(payload.items())},
    }


def descriptor_for(raw, manifest):
    doc = qa.strict_json(manifest)
    return {
        "schema": 2, "scope": DESCRIPTOR_SCOPE, "os": "windows", "arch": "x86_64",
        "python": [3,14,10], "runtime_source_revision": v1.REVISION,
        "source_archive_sha256": qa.ARCHIVE_SHA, "source_manifest_sha256": qa.MANIFEST_SHA,
        "source_runtime_sha256": qa.RUNTIME_SHA,
        "archive_sha256": sha(raw), "archive_bytes": len(raw), "manifest_sha256": sha(manifest),
        "archive_members": 36, "locked_distributions": 32,
        "source_runtime_members": doc["source_runtime_members"],
        "runtime_members": doc["runtime_members"],
        "omitted_html_documentation_members": doc["omitted_html_documentation_members"],
        "native_execution_verified": False, "publisher_identity_verified": False,
        "production_release_qualified": False, "install_authorized": False,
    }


def project(source, *, fast=True):
    payload, runtime, retained, locked, pip = source_parts(source)
    payload[RUNTIME_NAME] = encode_zip(retained, fast=False)
    manifest = canonical(manifest_for(payload, runtime, retained, pip))
    raw = encode_zip({**payload, "manifest.json": manifest}, fast=fast)
    return raw, canonical(descriptor_for(raw, manifest))


def review_compact(raw, descriptor_raw, descriptor_pin, source):
    """Central exact-source comparison; no native/publisher trust or execution."""
    require(type(descriptor_raw) is bytes and 0 < len(descriptor_raw) <= 16384
            and isinstance(descriptor_pin, str) and v1.HEX.fullmatch(descriptor_pin)
            and sha(descriptor_raw) == descriptor_pin, "independent descriptor pin differs")
    descriptor = qa.strict_json(descriptor_raw)
    require(type(raw) is bytes and 0 < len(raw) <= qa.MAX_ARCHIVE
            and descriptor.get("archive_bytes") == len(raw)
            and descriptor.get("archive_sha256") == sha(raw), "archive digest differs")
    entries = qa.zip_inventory(raw, max_entries=36, max_total=qa.MAX_ARCHIVE)
    require(len(entries) == 36 and "manifest.json" in entries
            and RUNTIME_NAME in entries and PIP_NAME not in entries, "outer inventory differs")
    manifest = entries.pop("manifest.json")
    require(descriptor_raw == canonical(descriptor_for(raw, manifest)), "descriptor differs")
    payload, runtime, retained, locked, pip = source_parts(source)
    compact_runtime = qa.zip_inventory(entries[RUNTIME_NAME])
    require(compact_runtime == retained, "compact runtime differs from exact retained original bytes")
    payload[RUNTIME_NAME] = entries[RUNTIME_NAME]
    require(entries == payload, "compact payload differs from exact source")
    require(manifest == canonical(manifest_for(payload, runtime, retained, pip)),
            "compact manifest differs")
    wheelhouse = {n.removeprefix("payload/files/"): data
                  for n, data in payload.items() if v1.WHEEL.fullmatch(n)}
    wheelhouse[PIP_NAME.removeprefix("payload/files/")] = compact_runtime[EMBEDDED_PIP]
    require(len(wheelhouse) == 32 and qa.parse_lock(payload[qa.LOCK_NAME], wheelhouse) == locked,
            "reconstructed wheelhouse lock differs")
    return {
        "scope": "windows_x64_compact_central_exact_source_review",
        "archive_sha256": sha(raw), "archive_bytes": len(raw),
        "descriptor_sha256": descriptor_pin, "manifest_sha256": sha(manifest),
        "retained_runtime_members": len(retained),
        "omitted_documentation_members": len(runtime)-len(retained),
        "retained_runtime_bytes": sum(map(len, retained.values())),
        "omitted_documentation_bytes": sum(len(runtime[n]) for n in set(runtime)-set(retained)),
        "embedded_bootstrap_bytes_reused": len(pip), "locked_distributions": len(locked),
        "exact_retained_runtime_verified": True, "exact_reconstructed_wheelhouse_verified": True,
        "native_execution_verified": False, "publisher_identity_verified": False,
        "production_release_qualified": False, "install_authorized": False,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--descriptor", required=True, type=Path)
    parser.add_argument("--minimum-size", action="store_true")
    args = parser.parse_args()
    try:
        require(args.output != args.descriptor and not args.output.exists()
                and not args.descriptor.exists(), "new separate outputs required")
        raw, descriptor = project(args.source, fast=not args.minimum_size)
        result = review_compact(raw, descriptor, sha(descriptor), args.source)
        v1.publish_new(args.output, raw)
        v1.publish_new(args.descriptor, descriptor)
    except (ValueError, OSError, KeyError, TypeError, RecursionError) as exc:
        print("Compact Windows projection rejected: "+str(exc), file=sys.stderr)
        return 2
    print(json.dumps(result, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
