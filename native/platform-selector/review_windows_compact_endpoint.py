"""Read-only Windows V2 endpoint review. No historical source download.

The compact manifest and complete archive must already be authenticated by the
independently pinned Rust verifier. The structural helper alone never asserts
signature trust. No extraction, code execution, installation or publisher claim.
"""
from pathlib import Path
import os
import subprocess
import sys

import project_windows_compact as c
import stage_windows_selected as intake

require=c.require
sha=c.sha
canonical=c.canonical
qa=c.qa

def review_content(raw,descriptor_raw):
    """Validate archive closure and reconstruct the deduplicated wheelhouse in memory."""
    require(type(descriptor_raw) is bytes and 0<len(descriptor_raw)<=16384,"descriptor bounds")
    desc=qa.strict_json(descriptor_raw)
    require(type(raw) is bytes and 0<len(raw)<=qa.MAX_ARCHIVE
            and type(desc.get("archive_bytes")) is int and desc["archive_bytes"]==len(raw)
            and desc.get("archive_sha256")==sha(raw),"compact archive pin differs")
    entries=qa.zip_inventory(raw,max_entries=36,max_total=qa.MAX_ARCHIVE)
    require(len(entries)==36 and "manifest.json" in entries,"compact exact inventory required")
    manifest=entries.pop("manifest.json")
    doc=qa.strict_json(manifest)
    wheels={n.removeprefix("payload/files/"):data for n,data in entries.items() if c.v1.WHEEL.fullmatch(n)}
    wheel_names={"payload/files/"+n for n in wheels}
    require(len(wheels)==31 and c.PIP_NAME not in entries
            and set(entries)==wheel_names|{c.RUNTIME_NAME,qa.LOCK_NAME,c.v1.PROBE,"README.txt"},
            "compact outer payload inventory differs")
    require(entries["README.txt"]==c.README and sha(entries[c.v1.PROBE])==qa.PROBE_SHA,
            "reviewed helper or instructions differ")
    runtime=qa.zip_inventory(entries[c.RUNTIME_NAME])
    require(len(runtime)==1579 and c.runtime_subset(runtime)==runtime,"compact runtime inventory differs")
    pip=runtime[c.EMBEDDED_PIP]
    require(bool(pip),"embedded bootstrap missing")
    removed_bytes=doc.get("omitted_html_documentation_bytes")
    require(type(removed_bytes) is int and 0<removed_bytes<=qa.MAX_TOTAL,"documentation metadata bounds")
    expected={
        "schema":2,"scope":c.SCOPE,"os":"windows","arch":"x86_64","python":[3,14,10],
        "feature_scope":"core+v2","runtime_source_revision":c.v1.REVISION,
        "source_archive_sha256":qa.ARCHIVE_SHA,"source_manifest_sha256":qa.MANIFEST_SHA,
        "source_runtime_sha256":qa.RUNTIME_SHA,"source_runtime_members":2208,"runtime_members":1579,
        "omitted_html_documentation_members":629,"omitted_html_documentation_bytes":removed_bytes,
        "bootstrap_pip":{"wheel":c.PIP_NAME,"embedded_path":c.EMBEDDED_PIP,"bytes":len(pip),"sha256":sha(pip)},
        "locked_distributions":32,"native_execution_verified":False,"publisher_identity_verified":False,
        "production_release_qualified":False,"install_authorized":False,
        "members":{n:{"bytes":len(data),"sha256":sha(data)} for n,data in sorted(entries.items())}
    }
    require(manifest==canonical(expected),"compact manifest or member bytes differ")
    require(descriptor_raw==canonical(c.descriptor_for(raw,manifest)),"exact descriptor differs")
    wheels[c.PIP_NAME.removeprefix("payload/files/")]=pip
    locked=qa.parse_lock(entries[qa.LOCK_NAME],wheels)
    require(len(locked)==32 and sha(pip)==locked["pip"]["sha256"],"compact reconstructed lock differs")
    return ({"scope":"windows_x64_compact_endpoint_content_development_review",
             "archive_sha256":sha(raw),"descriptor_sha256":sha(descriptor_raw),
             "manifest_sha256":sha(manifest),"archive_bytes":len(raw),"archive_members":36,
             "runtime_members":len(runtime),"locked_distributions":len(locked),
             "reconstructed_wheelhouse_bytes":sum(map(len,wheels.values())),
             "embedded_bootstrap_bytes":len(pip),"inner_archive_inventory_verified":True,
             "historical_source_archive_required":False,"full_catalog_included":False,
             "signed_archive_verified":False,"native_windows_execution_verified":False,
             "publisher_identity_verified":False,"production_release_qualified":False,"install_authorized":False},
            runtime,wheels)

def review_signed_compact(*,archive,descriptor,signature,public_key,verifier,
                          descriptor_pin,key_pin,verifier_pin):
    """Authenticate the exact V2 archive before any ZIP or wheel inspection."""
    require(all(type(p) is str and c.v1.HEX.fullmatch(p) for p in
                (descriptor_pin,key_pin,verifier_pin)),"independent lowercase digest pins required")
    raw=intake.input_bytes(descriptor,intake.MAX_DESCRIPTOR)
    sig=intake.input_bytes(signature,64);key=intake.input_bytes(public_key,32)
    binary=intake.input_bytes(verifier,intake.MAX_VERIFIER)
    require(sha(raw)==descriptor_pin and len(key)==32 and sha(key)==key_pin and len(sig)==64,
            "descriptor or review key pin differs")
    require(bool(binary) and sha(binary)==verifier_pin and os.access(verifier,os.X_OK),
            "verifier pin or mode differs")
    d=qa.strict_json(raw)
    require(raw==canonical(d),"noncanonical compact descriptor")
    intake.local_directory(archive.parent)
    cmd=[str(verifier),"--compact-v2","--descriptor",str(descriptor),
         "--descriptor-sha256",descriptor_pin,"--signature",str(signature),
         "--review-public-key",str(public_key),"--trusted-review-key-sha256",key_pin,
         "--archive",str(archive)]
    if sys.platform=="win32":
        root=Path(os.environ["SystemRoot"]);intake.local_directory(root/"System32")
        env={"SystemRoot":str(root),"WINDIR":str(root),"PATH":str(root/"System32")}
    else:
        env={"PATH":"/usr/bin:/bin","LC_ALL":"C","LANG":"C"}
    result=subprocess.run(cmd,cwd=verifier.parent,env=env,stdin=subprocess.DEVNULL,
                          capture_output=True,timeout=60,check=False)
    require(result.returncode==0 and not result.stderr and 0<len(result.stdout)<=intake.MAX_DESCRIPTOR,
            "compact signature verifier rejected")
    native=qa.strict_json(result.stdout)
    archive_raw=intake.input_bytes(archive,qa.MAX_ARCHIVE)
    report,runtime,wheels=review_content(archive_raw,raw)
    expected={
        "scope":"windows_x64_signed_compact_archive_development_review",
        "target_os":"windows","target_arch":"x86_64","intended_python":[3,14,10],
        "descriptor_sha256":descriptor_pin,"trusted_key_sha256":key_pin,
        "archive_sha256":report["archive_sha256"],"archive_bytes":report["archive_bytes"],
        "selected_manifest_sha256":report["manifest_sha256"],"runtime_source_revision":c.v1.REVISION,
        "source_archive_sha256":qa.ARCHIVE_SHA,"source_manifest_sha256":qa.MANIFEST_SHA,
        "source_runtime_sha256":qa.RUNTIME_SHA,"declared_archive_members":36,
        "declared_locked_distributions":32,"declared_source_runtime_members":2208,
        "declared_omitted_html_documentation_members":629,"declared_runtime_members":1579,
        "signature_verified_under_pinned_key":True,"archive_digest_verified":True,
        "native_windows_host_observed":False,"native_execution_verified":False,
        "python_requirement_observed":False,"inner_archive_inventory_verified":False,
        "publisher_identity_verified":False,"production_release_qualified":False,"install_authorized":False
    }
    require(canonical(native)==canonical(expected),"compact native review report differs")
    for path,original,limit in ((descriptor,raw,intake.MAX_DESCRIPTOR),(signature,sig,64),
                                 (public_key,key,32),(verifier,binary,intake.MAX_VERIFIER)):
        require(intake.input_bytes(path,limit)==original,"compact review input changed")
    report.update(scope="windows_x64_signed_compact_endpoint_development_review",
                  signed_archive_verified=True,review_key_sha256=key_pin,
                  signature_sha256=sha(sig),verifier_sha256=verifier_pin,archive_review=native)
    return report,runtime,wheels
