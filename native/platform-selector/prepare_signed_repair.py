"""Prepare a same-release repair candidate in a fresh private QA fixture.

The separately trusted launcher, helpers, verifier and independent manifest,
receipt and key pins must be authenticated before use. The original runtime
is never executed, overwritten, moved or removed. No live service, ownership,
state migration, activation or production install authority. Static local
owner-controlled inputs only; preserve incomplete candidates for review.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import zipfile

from audit_staged_wheels import audit_stage, FIXTURE, pin_ok
from stage_offline_runtime import directory, read_regular, require
from stage_signed_native import canonical, stage_signed, strict_json, MAX_VERIFIER

COMBINED = "signed-native-stage-receipt.json"
RECEIPT = "repair-candidate-receipt.json"
MAX_JSON = 524288
FINDINGS = ("missing_direct_members", "changed_direct_members", "unexpected_paths",
            "nonregular_paths", "missing_generated_records")
FALSE_FLAGS = ("staged_interpreter_executed", "overall_runtime_integrity_verified",
               "repair_performed", "repair_authorized", "install_authorized",
               "service_activated", "production_release_qualified")


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def private_root(root):
    directory(root)
    info = root.lstat()
    require(FIXTURE.fullmatch(root.name) and info.st_uid == os.getuid()
            and stat.S_IMODE(info.st_mode) == 0o700, "private development fixture required")


def overlaps(a, b):
    # Conservative case-insensitive comparison also prevents aliases on APFS.
    a = tuple(x.casefold() for x in a.parts)
    b = tuple(x.casefold() for x in b.parts)
    return a[:len(b)] == b or b[:len(a)] == a


def check_audit(report, manifest_pin, receipt_pin, release):
    require(type(report) is dict
            and report.get("scope") == "staged_signed_wheel_origin_integrity_audit_development"
            and report.get("manifest_sha256") == manifest_pin
            and report.get("signed_stage_receipt_sha256") == receipt_pin
            and report.get("release") == release
            and report.get("prior_signature_receipt_bound") is True
            and all(report.get(k) is False for k in FALSE_FLAGS),
            "audit identity or authority differs")
    require(all(type(report.get(k)) is list and all(type(x) is str for x in report[k])
                for k in FINDINGS), "invalid audit findings")
    for unit in ("members", "bytes"):
        expected = report.get("expected_direct_"+unit)
        matching = report.get("matching_direct_"+unit)
        require(type(expected) is int and type(matching) is int
                and 0 <= matching <= expected and expected > 0, "invalid audit counts")
    damaged = any(report[k] for k in FINDINGS)
    require(report.get("wheel_member_audit_state") ==
            ("review_required" if damaged else "wheel_members_match"),
            "audit status differs from findings")
    if not damaged:
        require(report["matching_direct_members"] == report["expected_direct_members"]
                and report["matching_direct_bytes"] == report["expected_direct_bytes"],
                "incomplete matching audit")
    return damaged


def publish(destination, report):
    """Publish one complete candidate receipt without replacing an original."""
    fd, temporary = tempfile.mkstemp(prefix=".repair-candidate-", dir=destination)
    try:
        os.fchmod(fd, 0o600)
        with os.fdopen(fd, "wb") as out:
            fd = -1
            out.write((json.dumps(report, indent=2, sort_keys=True, allow_nan=False)+"\n").encode())
            out.flush()
            os.fsync(out.fileno())
        os.link(temporary, destination/RECEIPT)
        os.unlink(temporary)
        dfd = os.open(destination, os.O_RDONLY|getattr(os,"O_DIRECTORY",0))
        try:
            os.fsync(dfd)
        finally:
            os.close(dfd)
    finally:
        if fd >= 0:
            os.close(fd)
        if os.path.lexists(temporary):
            os.unlink(temporary)


def prepare_repair(*, original, candidate, bundle, manifest_pin, original_receipt_pin,
                   verifier, verifier_pin, signature, public_key, key_pin):
    require(sys.platform in ("darwin","linux") and os.getuid()!=0,
            "unprivileged POSIX development fixture required")
    directory(original)
    private_root(original.parent)
    private_root(candidate.parent)
    require(candidate.is_absolute() and ".." not in candidate.parts
            and candidate.name == original.name and not os.path.lexists(candidate)
            and not list(candidate.parent.iterdir())
            and not overlaps(original.parent,candidate.parent),
            "new separate same-release fixture required")
    directory(bundle)
    for path in (bundle,verifier,signature,public_key):
        require(path.is_absolute() and ".." not in path.parts
                and not overlaps(path,candidate.parent),"candidate overlaps input")
    require(all(pin_ok(x) for x in (manifest_pin,original_receipt_pin,verifier_pin,key_pin)),
            "independent digest pins required")
    manifest = bundle/"manifest.json"
    raw = read_regular(manifest,MAX_JSON)
    require(sha(raw)==manifest_pin,"manifest pin differs")
    original_raw = read_regular(original/COMBINED,MAX_JSON)
    require(sha(original_raw)==original_receipt_pin,"original signed-stage receipt pin differs")
    prior = strict_json(original_raw)
    require(type(prior) is dict and prior.get("manifest_sha256")==manifest_pin
            and prior.get("stage_completed") is True
            and type(prior.get("release")) is dict and prior["release"].get("id")==original.name,
            "original selected release differs")
    sig=read_regular(signature,64)
    key=read_regular(public_key,32)
    exe=read_regular(verifier,MAX_VERIFIER)
    require(len(sig)==64 and len(key)==32 and sha(key)==key_pin and sha(exe)==verifier_pin
            and prior.get("signature_sha256")==sha(sig) and prior.get("review_key_sha256")==key_pin
            and prior.get("verifier_sha256")==verifier_pin,
            "repair inputs differ from original signed release")
    before = audit_stage(original,manifest,manifest_pin,original_receipt_pin)
    damaged = check_audit(before,manifest_pin,original_receipt_pin,original.name)
    base = {
        "scope":"same_release_signed_repair_candidate_development",
        "manifest_sha256":manifest_pin,"release":prior["release"],
        "original_signed_stage_receipt_sha256":original_receipt_pin,
        "original_audit":before,
        "candidate_staged":False,"repair_completed":False,"activation_authorized":False,
        "original_runtime_executed":False,"state_migration_performed":False,
        "ownership_changed":False,"service_activated":False,"install_authorized":False,
        "production_release_qualified":False,
    }
    if not damaged:
        return {**base,"status":"no_wheel_replacement_required"}
    require(shutil.disk_usage(candidate.parent).free>5*2**30,
            "insufficient private repair fixture storage")
    staged = stage_signed(bundle=bundle,manifest_pin=manifest_pin,release_id=original.name,
                          destination=candidate,verifier=verifier,verifier_pin=verifier_pin,
                          signature=signature,public_key=public_key,key_pin=key_pin)
    candidate_raw=read_regular(candidate/COMBINED,MAX_JSON)
    candidate_pin=sha(candidate_raw)
    require(stat.S_IMODE((candidate/COMBINED).lstat().st_mode)==0o600
            and canonical(strict_json(candidate_raw))==canonical(staged)
            and all(staged.get(k)==prior.get(k) for k in ("manifest_sha256","release",
                       "verifier_sha256","signature_sha256","review_key_sha256"))
            and staged.get("stage_completed") is True
            and all(staged.get(k) is False for k in ("service_activated","install_authorized",
                                                    "production_release_qualified")),
            "candidate signed stage differs")
    after=audit_stage(candidate,manifest,manifest_pin,candidate_pin)
    require(not check_audit(after,manifest_pin,candidate_pin,original.name)
            and all(canonical(after.get(k))==canonical(before.get(k)) for k in
                    ("host","expected_direct_members","expected_direct_bytes")),
            "replacement wheel-origin audit requires review")
    original_after=audit_stage(original,manifest,manifest_pin,original_receipt_pin)
    require(canonical(original_after)==canonical(before)
            and read_regular(original/COMBINED,MAX_JSON)==original_raw
            and read_regular(candidate/COMBINED,MAX_JSON)==candidate_raw
            and read_regular(manifest,MAX_JSON)==raw
            and read_regular(signature,64)==sig and read_regular(public_key,32)==key
            and read_regular(verifier,MAX_VERIFIER)==exe,
            "original audit or signed inputs changed; preserve candidate for review")
    result={**base,"status":"replacement_staged_pending_activation_review",
            "candidate_staged":True,"candidate_signed_stage_receipt_sha256":candidate_pin,
            "candidate_audit":after,"original_audit_unchanged":True}
    publish(candidate,result)
    return result


def main():
    p=argparse.ArgumentParser(description=__doc__)
    for name in ("original","candidate","bundle","verifier","signature","public-key"):
        p.add_argument("--"+name,required=True,type=Path)
    for name in ("manifest-sha256","original-signed-stage-receipt-sha256",
                 "verifier-sha256","trusted-review-key-sha256"):
        p.add_argument("--"+name,required=True)
    a=p.parse_args()
    try:
        r=prepare_repair(original=a.original,candidate=a.candidate,bundle=a.bundle,
            manifest_pin=a.manifest_sha256,original_receipt_pin=a.original_signed_stage_receipt_sha256,
            verifier=a.verifier,verifier_pin=a.verifier_sha256,signature=a.signature,
            public_key=a.public_key,key_pin=a.trusted_review_key_sha256)
    except (ValueError,OSError,KeyError,TypeError,AttributeError,RecursionError,
            subprocess.SubprocessError,zipfile.BadZipFile) as exc:
        print("Signed repair candidate rejected: "+str(exc),file=sys.stderr)
        return 2
    print(json.dumps(r,indent=2,sort_keys=True))
    return 0


if __name__=="__main__":
    raise SystemExit(main())
