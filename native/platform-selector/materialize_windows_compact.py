"""Private compact Windows V2 materialization, not an installed runtime.

Use a separately reviewed host interpreter and locally reviewed helper modules.
Inputs and fixture root must be static and exclusively controlled by the owner.
No extracted program is executed. Windows requires external private ACL review;
this portable preparation path does not itself grant or validate Windows ACLs.
Incomplete fixtures are retained rather than automatically deleted or resumed.
"""
import io
import os
from pathlib import Path
import re
import stat
import sys
import tempfile
import zipfile

import project_windows_compact as c
import stage_windows_selected as intake
from review_windows_compact_endpoint import review_signed_compact

qa=c.qa
require=c.require
sha=c.sha
canonical=c.canonical
RECEIPT="compact-materialization-receipt.json"
MAX_TREE=qa.MAX_TOTAL+qa.MAX_ARCHIVE+2*1024*1024

def admit_root(root,acknowledged,inputs):
    intake.local_directory(root)
    require(re.fullmatch(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}",root.name),
            "dedicated private fixture required")
    if sys.platform=="win32":
        require(acknowledged is True and sys.flags.isolated and sys.dont_write_bytecode,
                "external ACL and isolated reviewed interpreter required")
        qa.non_elevated_windows()
        require(inputs["verifier"].suffix.lower()==".exe","native verifier required")
    else:
        require(os.name=="posix" and os.getuid()!=0,"unprivileged local fixture required")
        i=root.lstat()
        require(i.st_uid==os.getuid() and stat.S_IMODE(i.st_mode)==0o700,"private fixture mode required")
    require(not any(root.iterdir()),"new empty fixture required")

def write_new(path,raw):
    path.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
    fd=os.open(path,os.O_WRONLY|os.O_CREAT|os.O_EXCL,0o600)
    with os.fdopen(fd,"wb") as f:
        f.write(raw);f.flush();os.fsync(f.fileno())

def publish_receipt(root,raw):
    fd,temp=tempfile.mkstemp(prefix=".compact-receipt-",dir=root)
    try:
        with os.fdopen(fd,"wb") as f:
            f.write(raw);f.flush();os.fsync(f.fileno())
        os.link(temp,root/RECEIPT)
    finally:
        if os.path.lexists(temp):os.unlink(temp)

def exact_metadata(archive,report):
    # Only re-read the three metadata members. The complete byte string must
    # still match the authenticated archive; do not inflate every member twice.
    raw=intake.input_bytes(archive,qa.MAX_ARCHIVE)
    require(len(raw)==report["archive_bytes"] and sha(raw)==report["archive_sha256"],
            "authenticated archive changed")
    try:
        with zipfile.ZipFile(io.BytesIO(raw)) as z:
            require(z.getinfo("manifest.json").file_size<=2*1024*1024
                    and z.getinfo(qa.LOCK_NAME).file_size<=65536
                    and z.getinfo(c.v1.PROBE).file_size<=1024*1024,
                    "compact metadata bounds")
            manifest=z.read("manifest.json");lock=z.read(qa.LOCK_NAME);probe=z.read(c.v1.PROBE)
    except (zipfile.BadZipFile,KeyError,RuntimeError,OSError) as exc:
        raise ValueError("compact metadata unavailable") from exc
    require(sha(manifest)==report["manifest_sha256"],"manifest differs")
    doc=qa.strict_json(manifest)
    for name,data in ((qa.LOCK_NAME,lock),(c.v1.PROBE,probe)):
        require(doc["members"][name]=={"bytes":len(data),"sha256":sha(data)},"metadata member differs")
    require(sha(probe)==qa.PROBE_SHA,"reviewed probe differs")
    return manifest,lock,probe

def materialize(*,fixture_root,acknowledged=False,**inputs):
    admit_root(fixture_root,acknowledged,inputs)
    report,runtime,wheels=review_signed_compact(**inputs)
    require(report["scope"]=="windows_x64_signed_compact_endpoint_development_review"
            and report["signed_archive_verified"] is True and report["inner_archive_inventory_verified"] is True
            and report["install_authorized"] is False and report["native_windows_execution_verified"] is False
            and report["historical_source_archive_required"] is False,"authenticated endpoint review required")
    manifest,lock,probe=exact_metadata(inputs["archive"],report)
    require(len(runtime)==1579 and len(wheels)==32
            and runtime[c.EMBEDDED_PIP]==wheels[c.PIP_NAME.removeprefix("payload/files/")],
            "compact reconstructed closure differs")
    locked=qa.parse_lock(lock,wheels)
    require(len(locked)==32,"exact wheelhouse lock required")
    expected={"runtime/"+n:data for n,data in runtime.items()}
    for n,data in wheels.items():
        require(len(qa.safe_member(n))==1 and n.endswith(".whl"),"invalid wheelhouse member")
        expected["verified-files/"+n]=data
    expected.update({"verified-files/"+Path(qa.LOCK_NAME).name:lock,
                     "metadata/manifest.json":manifest,
                     "metadata/windows_host_probe.py":probe})
    c.checked_entries(expected)
    total=sum(map(len,expected.values()))
    require(total<=MAX_TREE,"materialization tree bound")
    # Recheck admission after read-only review, immediately before writing.
    admit_root(fixture_root,acknowledged,inputs)
    target=fixture_root/"baseline";target.mkdir(mode=0o700)
    for name,data in sorted(expected.items()):
        write_new(target.joinpath(*qa.safe_member(name)),data)
    qa.verify_runtime_tree(target,expected)
    rows={n:{"bytes":len(data),"sha256":sha(data)} for n,data in sorted(expected.items())}
    result={"scope":"windows_x64_signed_compact_materialization_development",
            "archive_sha256":report["archive_sha256"],"descriptor_sha256":report["descriptor_sha256"],
            "manifest_sha256":report["manifest_sha256"],
            "signed_archive_verified":True,"runtime_members":len(runtime),
            "locked_distributions":len(locked),"materialized_members":len(rows),
            "materialized_bytes":total,"materialized_inventory_sha256":sha(canonical(rows)),
            "exact_tree_readback_verified":True,"materialization_completed":True,
            "historical_source_archive_required":False,"full_catalog_included":False,
            "native_windows_execution_verified":False,"stage_completed":False,
            "runtime_executed":False,"acl_verified":False,"publisher_identity_verified":False,
            "production_release_qualified":False,"install_authorized":False,"service_activated":False,
            "power_loss_durability_verified":False}
    receipt=canonical(result)
    publish_receipt(target,receipt)
    require(qa.read_regular(target/RECEIPT,len(receipt))==receipt,"materialization receipt differs")
    return result
