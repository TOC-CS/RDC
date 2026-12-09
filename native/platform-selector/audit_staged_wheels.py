"""Read-only wheel-origin content audit of an existing private signed stage.

Run a separately trusted Python and reviewed helpers, never the staged
interpreter. The independent combined receipt pin must come from previously
verified evidence, not the installation being audited. Static owner-controlled
local files only. Generated files, interpreter, activation and runtime health
remain separate gates. Nothing is repaired, deleted, executed or activated.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import stat
import sys
import zipfile

from offline_bundle import validate_bundle
from stage_offline_runtime import actual_host, directory, read_regular, locked_versions
from stage_signed_native import strict_json, canonical

HEX = re.compile(r"[0-9a-f]{64}")
FIXTURE = re.compile(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}")
MAX_FILES = 20000
MAX_MEMBER = 64 * 1024 * 1024
MAX_EXPANDED = 256 * 1024 * 1024


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def pin_ok(value):
    return type(value) is str and HEX.fullmatch(value) is not None


def components(name):
    require(type(name) is str and 0 < len(name) <= 512 and name.isascii(),
            "invalid wheel member")
    parts = name.split("/")
    require(all(0 < len(p) <= 255 and p not in (".","..")
                and not p.endswith((".", " "))
                and all(32 <= ord(c) < 127 and c not in '\\:*?"<>|' for c in p)
                for p in parts), "unsafe wheel member path")
    return parts


def wheel_members(wheels):
    """Map directly installed wheel members to pinned bytes' digests."""
    require(type(wheels) is dict and 0 < len(wheels) <= 127, "wheel inventory bound")
    expected, records, aliases, dirs, files = {}, set(), {}, set(), set()
    count = total = 0
    for wheel, raw in sorted(wheels.items()):
        require(type(raw) is bytes and 0 < len(raw) <= 128*1024*1024, "wheel size bound")
        with zipfile.ZipFile(io.BytesIO(raw)) as z:
            for item in z.infolist():
                count += 1
                require(count <= MAX_FILES and item.file_size <= MAX_MEMBER
                        and not item.flag_bits & 1, "wheel member bound")
                total += item.file_size
                require(total <= MAX_EXPANDED, "expanded wheel bound")
                name = item.orig_filename.rstrip("/") if item.is_dir() else item.orig_filename
                parts = components(name)
                require(not parts[0].endswith(".data"),
                        "relocated wheel data requires separate review")
                mode = stat.S_IFMT(item.external_attr >> 16)
                require(mode in ((0,stat.S_IFDIR) if item.is_dir() else (0,stat.S_IFREG))
                        and (item.is_dir() or not item.external_attr & 0x10),
                        "nonregular wheel member")
                for i in range(1,len(parts)+1):
                    part = "/".join(parts[:i])
                    key = part.casefold()
                    require(aliases.setdefault(key,part)==part, "case-aliased wheel member")
                    if i < len(parts) or item.is_dir():
                        require(key not in files, "wheel path collision")
                        dirs.add(key)
                    else:
                        require(key not in files and key not in dirs,"duplicate wheel member")
                        files.add(key)
                if item.is_dir():
                    require(item.file_size==0,"nonempty wheel directory")
                    continue
                if len(parts)==2 and parts[0].endswith(".dist-info") and parts[1]=="RECORD":
                    records.add(name)
                    continue
                data = z.read(item)
                require(len(data)==item.file_size,"truncated wheel member")
                expected[name] = {"bytes":len(data),"sha256":sha(data),"wheel":wheel}
    require(expected and len(records)==len(wheels),"wheel RECORD inventory differs")
    return expected,records


def inspect_site(site, expected, records, *, unpinned_pip):
    """Compare exact direct members without importing any staged code."""
    directory(site)
    known = set(expected) | set(records)
    parent_dirs = {"/".join(n.split("/")[:i]) for n in known
                   for i in range(1,len(n.split("/")))}
    metadata_dirs = {n.rsplit("/",1)[0] for n in records}
    seen, seen_dirs, nonregular, unexpected = {}, set(), set(), set()
    stack=[site]
    count=0
    # Never follow a symlink or read an unknown file. All generated and
    # unpinned categories remain explicitly outside the verified byte count.
    while stack:
        folder=stack.pop()
        with os.scandir(folder) as scan:
            for e in scan:
                count+=1
                require(count<=MAX_FILES,"staged site inventory exceeds bound")
                path=Path(e.path)
                rel=path.relative_to(site).as_posix()
                info=e.stat(follow_symlinks=False)
                if stat.S_ISDIR(info.st_mode):
                    seen_dirs.add(rel)
                    stack.append(path)
                elif stat.S_ISREG(info.st_mode):
                    seen[rel]=info
                else:
                    nonregular.add(rel)
    def bootstrap(name):
        prefix=name.split("/",1)[0]
        return unpinned_pip and (prefix=="pip" or re.fullmatch(r"pip-[0-9A-Za-z.+!_-]+\.dist-info",prefix))
    def cache(name):
        return "__pycache__" in name.split("/")[:-1] and name.endswith(".pyc")
    def generated_meta(name):
        return "/" in name and name.rsplit("/",1)[0] in metadata_dirs and name.rsplit("/",1)[1] in ("INSTALLER","REQUESTED")
    missing,changed=[],[]
    matching_bytes=matching_count=0
    for n,spec in sorted(expected.items()):
        if n not in seen:
            (changed if n in nonregular or n in seen_dirs else missing).append(n)
            continue
        if seen[n].st_size!=spec["bytes"]:
            changed.append(n)
            continue
        try:
            raw=read_regular(site/n,spec["bytes"])
        except (ValueError,OSError):
            changed.append(n)
            continue
        if len(raw)!=spec["bytes"] or sha(raw)!=spec["sha256"]:
            changed.append(n)
        else:
            matching_count+=1;matching_bytes+=len(raw)
    unverified_records=len(records & set(seen))
    missing_records=sorted(records-set(seen))
    bytecode=generated=pip=0
    for n in sorted(set(seen)-known):
        if bootstrap(n):
            pip+=1
        elif cache(n):
            bytecode+=1
        elif generated_meta(n):
            generated+=1
        else:
            unexpected.add(n)
    for n in seen_dirs-parent_dirs:
        if not bootstrap(n) and not (n.split("/")[-1]=="__pycache__"
                and ("/" not in n or n.rsplit("/",1)[0] in parent_dirs)):
            unexpected.add(n)
    bad=bool(missing or changed or nonregular or unexpected or missing_records)
    return {
        "wheel_member_audit_state":"review_required" if bad else "wheel_members_match",
        "expected_direct_members":len(expected),
        "expected_direct_bytes":sum(s["bytes"] for s in expected.values()),
        "matching_direct_members":matching_count,"matching_direct_bytes":matching_bytes,
        "missing_direct_members":missing,"changed_direct_members":changed,
        "unexpected_paths":sorted(unexpected),"nonregular_paths":sorted(nonregular),
        "missing_generated_records":missing_records,
        "unverified_generated_record_files":unverified_records,
        "unverified_generated_metadata_files":generated,
        "unverified_bytecode_files":bytecode,"unverified_bootstrap_pip_files":pip,
    }


def audit_stage(destination, manifest, manifest_pin, receipt_pin):
    require(sys.platform in ("darwin","linux") and os.getuid()!=0,"unprivileged POSIX fixture required")
    require(pin_ok(manifest_pin) and pin_ok(receipt_pin),"independent digest pins required")
    directory(destination)
    root=destination.parent
    require(FIXTURE.fullmatch(root.name) and root.stat().st_uid==os.getuid()
            and stat.S_IMODE(root.stat().st_mode)==0o700
            and destination.stat().st_uid==os.getuid()
            and stat.S_IMODE(destination.stat().st_mode)==0o700,
            "owner-private development fixture required")
    combined_path=destination/"signed-native-stage-receipt.json"
    raw_combined=read_regular(combined_path,524288)
    require(sha(raw_combined)==receipt_pin and stat.S_IMODE(combined_path.stat().st_mode)==0o600,
            "independent signed-stage receipt pin differs")
    combined=strict_json(raw_combined)
    require(type(combined) is dict and combined.get("scope")=="native_signed_offline_development_stage"
            and combined.get("manifest_sha256")==manifest_pin
            and combined.get("native_payload_review_verified") is True and combined.get("stage_completed") is True
            and all(combined.get(k) is False for k in ("publisher_identity_verified",
                    "production_release_qualified","install_authorized","service_activated")),
            "signed-stage receipt scope differs")
    stage_path=destination/"stage-receipt.json"
    stage_raw=read_regular(stage_path,524288)
    require(sha(stage_raw)==combined.get("stage_receipt_sha256")
            and stat.S_IMODE(stage_path.stat().st_mode)==0o600,"bound stage receipt differs")
    staged=strict_json(stage_raw)
    raw=read_regular(manifest,524288)
    host=actual_host()
    chosen=validate_bundle(raw,manifest_pin,destination.name,host)
    doc=strict_json(raw)
    require(len(doc["releases"])==1 and len(chosen["files"])==len(doc["files"]),"one exact selected release required")
    count,total=len(chosen["files"]),sum(x["bytes"] for x in chosen["files"])
    require(count<=128 and total<=128*1024*1024,"selected payload bound")
    require(canonical(combined.get("host"))==canonical(host)
            and canonical(combined.get("release"))==canonical(chosen["release"])
            and type(combined.get("verified_payload_files")) is int and combined["verified_payload_files"]==count
            and type(combined.get("verified_payload_bytes")) is int and combined["verified_payload_bytes"]==total,
            "signed-stage selection differs")
    review=combined.get("native_review")
    require(type(review) is dict and pin_ok(combined.get("review_key_sha256"))
            and pin_ok(combined.get("signature_sha256")) and pin_ok(combined.get("verifier_sha256")),
            "missing native review bindings")
    expected_review={
        "scope":"signed_selected_manifest_native_development_review","host":host,
        "release":destination.name,"manifest_sha256":manifest_pin,
        "trusted_key_sha256":combined["review_key_sha256"],
        "signature_verified_under_pinned_key":True,"native_os_cpu_verified":True,
        "python_requirement_observed":False,"selected_payload_files":count,"selected_payload_bytes":total,
        "payload_inventory_verified":True,"verified_payload_files":count,"verified_payload_bytes":total,
        "publisher_identity_verified":False,"production_release_qualified":False,"install_authorized":False}
    require(canonical(review)==canonical(expected_review),"native review binding differs")
    site=destination/"venv"/"lib"/("python%d.%d"%tuple(host["python"][:2]))/"site-packages"
    require(type(staged) is dict and staged.get("scope")=="offline_runtime_development_candidate"
            and staged.get("manifest_sha256")==manifest_pin
            and canonical(staged.get("host"))==canonical(host)
            and canonical(staged.get("release"))==canonical(chosen["release"])
            and staged.get("site")==str(site)
            and staged.get("python")==str(destination/"venv"/"bin"/"python")
            and all(staged.get(k) is True for k in ("exact_versions","pip_check","native_default_disabled"))
            and all(staged.get(k) is False for k in ("publisher_identity_verified",
                                                   "production_release_qualified","service_activated")),
            "stage receipt selection differs")
    files=destination/"verified-files"
    directory(files)
    require({p.name for p in files.iterdir()}=={s["name"] for s in chosen["files"]},"retained payload inventory differs")
    wheels={}
    for s in chosen["files"]:
        data=read_regular(files/s["name"],s["bytes"])
        require(len(data)==s["bytes"] and sha(data)==s["sha256"],"retained payload digest differs")
        if s["name"].endswith(".whl"):
            wheels[s["name"]]=data
    versions,feature_scope=locked_versions(files,chosen)
    require(type(staged.get("dependency_count")) is int and staged["dependency_count"]==len(versions)
            and type(staged.get("runtime_package_count")) is int
            and staged["runtime_package_count"]==len(versions)-int("pip" in versions)
            and staged.get("feature_scope")==feature_scope
            and staged.get("pinned_bootstrap_pip")==versions.get("pip"),"staged lock identity differs")
    expected,records=wheel_members(wheels)
    result=inspect_site(site,expected,records,unpinned_pip="pip" not in versions)
    require(read_regular(combined_path,524288)==raw_combined
            and read_regular(stage_path,524288)==stage_raw
            and read_regular(manifest,524288)==raw,"bound audit input changed")
    return {
        "scope":"staged_signed_wheel_origin_integrity_audit_development",
        "host":host,"release":chosen["release"]["id"],"manifest_sha256":manifest_pin,
        "signed_stage_receipt_sha256":receipt_pin,"stage_receipt_sha256":sha(stage_raw),
        "selected_payload_files_verified":count,"selected_payload_bytes_verified":total,
        "locked_wheels_verified":len(wheels),"prior_signature_receipt_bound":True,
        **result,
        "staged_interpreter_executed":False,"generated_and_interpreter_bytes_fully_verified":False,
        "overall_runtime_integrity_verified":False,"runtime_health_verified":False,
        "repair_performed":False,"repair_authorized":False,"install_authorized":False,
        "service_activated":False,"production_release_qualified":False,
    }


def main():
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("--destination",required=True,type=Path)
    p.add_argument("--manifest",required=True,type=Path)
    p.add_argument("--manifest-sha256",required=True)
    p.add_argument("--signed-stage-receipt-sha256",required=True)
    a=p.parse_args()
    try:
        r=audit_stage(a.destination,a.manifest,a.manifest_sha256,a.signed_stage_receipt_sha256)
    except (ValueError,OSError,KeyError,TypeError,RecursionError,zipfile.BadZipFile) as exc:
        print("Staged wheel audit rejected: "+str(exc),file=sys.stderr)
        return 2
    print(json.dumps(r,indent=2,sort_keys=True))
    return 0 if r["wheel_member_audit_state"]=="wheel_members_match" else 3


if __name__=="__main__":
    raise SystemExit(main())
