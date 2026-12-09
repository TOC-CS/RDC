"""Revalidate a pinned same-release repair candidate without executing it.

Development fixtures only. Use independently retained digest pins and a
separately authenticated launcher and helpers. This is a scoped wheel-origin
readback, not overall runtime health, publisher trust or activation authority.
Static owner-controlled local files only; no guarantee of future immutability.
"""
import argparse
import json
import os
from pathlib import Path
import stat
import sys
import zipfile

from audit_staged_wheels import audit_stage, pin_ok
from prepare_signed_repair import (check_audit, overlaps, private_root,
                                   COMBINED, RECEIPT)
from stage_offline_runtime import directory, read_regular, require
from stage_signed_native import canonical, digest, strict_json, MAX_JSON

PREPARED_FALSE = ("repair_completed","activation_authorized",
                  "original_runtime_executed","state_migration_performed",
                  "ownership_changed","service_activated","install_authorized",
                  "production_release_qualified")
PREPARED_FIELDS = set(PREPARED_FALSE) | {
    "scope","status","manifest_sha256","release","original_signed_stage_receipt_sha256",
    "candidate_signed_stage_receipt_sha256","original_audit","candidate_audit",
    "candidate_staged","original_audit_unchanged",
}
STAGE_FALSE = ("publisher_identity_verified","production_release_qualified",
               "install_authorized","service_activated")
AUDIT_FALSE = ("runtime_health_verified","generated_and_interpreter_bytes_fully_verified")


def pinned(path,pin,private=False):
    raw=read_regular(path,MAX_JSON)
    require(digest(raw)==pin,"independent input digest differs")
    if private:
        info=path.lstat()
        require(info.st_uid==os.getuid() and stat.S_IMODE(info.st_mode)==0o600,
                "owner-private receipt required")
    return raw


def review_repair(*,original,candidate,manifest,manifest_pin,
                  original_receipt_pin,candidate_receipt_pin,repair_receipt_pin):
    require(sys.platform in ("darwin","linux") and os.getuid()!=0,
            "unprivileged POSIX development fixture required")
    for root in (original,candidate):
        directory(root)
        private_root(root.parent)
        info=root.lstat()
        require(info.st_uid==os.getuid() and stat.S_IMODE(info.st_mode)==0o700,
                "private staged release required")
    require(original.name==candidate.name and not overlaps(original.parent,candidate.parent),
            "separate same-release fixtures required")
    require(manifest.is_absolute() and ".." not in manifest.parts
            and all(not overlaps(manifest,p.parent) for p in (original,candidate)),
            "separate pinned manifest required")
    require(all(pin_ok(p) for p in (manifest_pin,original_receipt_pin,
                    candidate_receipt_pin,repair_receipt_pin))
            and original_receipt_pin!=candidate_receipt_pin,
            "independent distinct receipt pins required")
    inputs=((manifest,manifest_pin,False),(original/COMBINED,original_receipt_pin,True),
            (candidate/COMBINED,candidate_receipt_pin,True),
            (candidate/RECEIPT,repair_receipt_pin,True))
    snapshots=[pinned(*i) for i in inputs]
    original_doc,candidate_doc,prepared=map(strict_json,snapshots[1:])
    require(type(prepared) is dict and set(prepared)==PREPARED_FIELDS
            and prepared.get("scope")=="same_release_signed_repair_candidate_development"
            and prepared.get("status")=="replacement_staged_pending_activation_review"
            and prepared.get("manifest_sha256")==manifest_pin
            and prepared.get("original_signed_stage_receipt_sha256")==original_receipt_pin
            and prepared.get("candidate_signed_stage_receipt_sha256")==candidate_receipt_pin
            and prepared.get("candidate_staged") is True
            and prepared.get("original_audit_unchanged") is True
            and all(prepared.get(k) is False for k in PREPARED_FALSE),
            "prepared candidate identity or authority differs")
    for doc in (original_doc,candidate_doc):
        require(type(doc) is dict and doc.get("scope")=="native_signed_offline_development_stage"
                and doc.get("manifest_sha256")==manifest_pin
                and type(doc.get("release")) is dict and doc["release"].get("id")==original.name
                and canonical(doc["release"])==canonical(prepared.get("release"))
                and type(doc.get("host")) is dict
                and doc.get("stage_completed") is True
                and doc.get("native_payload_review_verified") is True
                and all(pin_ok(doc.get(k)) for k in ("verifier_sha256","signature_sha256",
                                                   "review_key_sha256","stage_receipt_sha256"))
                and all(doc.get(k) is False for k in STAGE_FALSE),
                "signed stage identity or authority differs")
    require(all(canonical(original_doc[k])==canonical(candidate_doc[k])
                for k in ("host","release","verifier_sha256","signature_sha256","review_key_sha256"))
            and original_doc["stage_receipt_sha256"]!=candidate_doc["stage_receipt_sha256"],
            "signed stages do not bind distinct instances of the same release")
    before,after=prepared["original_audit"],prepared["candidate_audit"]
    require(check_audit(before,manifest_pin,original_receipt_pin,original.name)
            and not check_audit(after,manifest_pin,candidate_receipt_pin,candidate.name),
            "original damage or clean candidate evidence missing")
    require(all(a.get(k) is False for a in (before,after) for k in AUDIT_FALSE)
            and all(canonical(a.get("host"))==canonical(original_doc["host"]) for a in (before,after))
            and all(before[k]==after[k] for k in ("expected_direct_members","expected_direct_bytes")),
            "prepared audit scope differs")
    # Fresh audits are read-only and independently verify retained wheel payloads
    # against the signed-stage receipt and manifest. They never import the stage.
    fresh_before=audit_stage(original,manifest,manifest_pin,original_receipt_pin)
    fresh_after=audit_stage(candidate,manifest,manifest_pin,candidate_receipt_pin)
    require(canonical(fresh_before)==canonical(before) and canonical(fresh_after)==canonical(after),
            "scoped audit changed since preparation; review required")
    require([pinned(*i) for i in inputs]==snapshots,
            "bound repair input changed during review")
    return {"scope":"same_release_signed_repair_readback_development",
            "status":"scoped_wheel_revalidation_passed",
            "release":prepared["release"],"host":original_doc["host"],
            "manifest_sha256":manifest_pin,
            "original_signed_stage_receipt_sha256":original_receipt_pin,
            "candidate_signed_stage_receipt_sha256":candidate_receipt_pin,
            "repair_candidate_receipt_sha256":repair_receipt_pin,
            "wheel_origin_revalidated":True,"original_remains_damaged":True,
            "matching_candidate_wheel_members":fresh_after["matching_direct_members"],
            "matching_candidate_wheel_bytes":fresh_after["matching_direct_bytes"],
            "original_audit_unchanged":True,"candidate_audit_unchanged":True,
            "runtime_health_verified":False,"overall_runtime_integrity_verified":False,
            "generated_and_interpreter_bytes_fully_verified":False,
            "staged_interpreter_executed":False,"publisher_identity_verified":False,
            "repair_authorized":False,**{k:False for k in PREPARED_FALSE}}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("original","candidate","manifest"):
        parser.add_argument("--"+name,required=True,type=Path)
    for name in ("manifest-sha256","original-signed-stage-receipt-sha256",
                 "candidate-signed-stage-receipt-sha256","repair-candidate-receipt-sha256"):
        parser.add_argument("--"+name,required=True)
    a=parser.parse_args()
    try:
        report=review_repair(original=a.original,candidate=a.candidate,manifest=a.manifest,
                  manifest_pin=a.manifest_sha256,
                  original_receipt_pin=a.original_signed_stage_receipt_sha256,
                  candidate_receipt_pin=a.candidate_signed_stage_receipt_sha256,
                  repair_receipt_pin=a.repair_candidate_receipt_sha256)
    except (ValueError,OSError,KeyError,TypeError,AttributeError,RecursionError,zipfile.BadZipFile) as exc:
        print("Signed repair readback rejected: "+str(exc),file=sys.stderr)
        return 2
    print(json.dumps(report,indent=2,sort_keys=True,allow_nan=False))
    return 0


if __name__=="__main__":
    raise SystemExit(main())
