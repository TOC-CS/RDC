"""Exact retained Intel selected-bundle QA; no production install or activation.

Run with independently authenticated launcher, helpers, kit/executable pins,
and retained development inputs. Native mode belongs to the authorized
Intel host qualification owner. All inputs must be stable local files.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import platform
import re
import shutil
import stat
import subprocess
import sys
import zipfile

KIT = "RDC-macOS-Intel-Native-Payload-Verifier-Development-20261207.zip"
EXE = "rdc-selected-manifest-review"
MANIFEST = "ab1f3b8dbacaef4a8d1aeff83ee118fb6d011be561795e406fc8800f7af0dd11"
KEY = "2043b68b4f5ef3c69715b2fa832c0db6701d3f5c11a83398703a824cfe605c4b"
SIG = "777af5369fb9edb4dc55d9b93890862756ac90ffd7585b8d892ec7be6dda4eca"
HOST = {"os":"macos","arch":"x86_64","version":[12,7,6],"python":[3,14,10]}
HELPERS = {
    "stage_signed_native.py":"7125d82c4747a7499bcbd8406fa00f1c9b9e49c1d7631cd38557f560d9a2afc9",
    "stage_offline_runtime.py":"061c87055a7070a5a684931a22d20517b72144449083973f7606891aec3112ec",
    "offline_bundle.py":"7ff0142a192c9754aa9730209a3b8bdddadcceb205952c9cc471db4226c95718",
}
HEX = re.compile(r"[0-9a-f]{64}")


def require(ok, message):
    if not ok:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def directory(path):
    require(path.is_absolute() and ".." not in path.parts, "absolute local directory required")
    for parent in (path,*path.parents):
        require(stat.S_ISDIR(parent.lstat().st_mode), "nonordinary directory")
    require(path == path.resolve(strict=True), "canonical directory required")


def read(path, limit):
    directory(path.parent)
    before = path.lstat()
    require(stat.S_ISREG(before.st_mode) and 0 < before.st_size <= limit,
            "invalid input file")
    identity=lambda m:(m.st_dev,m.st_ino,m.st_mode,m.st_size,m.st_mtime_ns,m.st_ctime_ns)
    with path.open("rb") as stream:
        require(identity(os.fstat(stream.fileno()))==identity(before),"input replaced")
        data=stream.read(limit+1)
        require(identity(os.fstat(stream.fileno()))==identity(before),"input changed")
    require(len(data)==before.st_size and identity(path.lstat())==identity(before),"input changed")
    return data


def json_object(raw):
    def unique(pairs):
        d={}
        for k,v in pairs:
            require(k not in d,"duplicate JSON member")
            d[k]=v
        return d
    result=json.loads(raw.decode("utf-8"),object_pairs_hook=unique,
                      parse_constant=lambda _:require(False,"nonfinite JSON member"))
    require(type(result) is dict,"expected object")
    return result


def inventory(bundle, manifest):
    directory(bundle/"files")
    specs={s["name"]:s for s in manifest["files"]}
    require(len(specs)==30 and {p.name for p in (bundle/"files").iterdir()}==set(specs),
            "selected payload inventory differs")
    for name,spec in specs.items():
        require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,159}",name) and ".." not in name
                and type(spec["bytes"]) is int and 0<spec["bytes"]<=128*1024**2
                and HEX.fullmatch(spec["sha256"]),"invalid payload spec")
        data=read(bundle/"files"/name,spec["bytes"])
        require(len(data)==spec["bytes"] and sha(data)==spec["sha256"],"selected payload bytes differ")
    require(sum(s["bytes"] for s in specs.values())==14467003,"selected payload total differs")


def preflight(packet,bundle,kit_pin,exe_pin):
    directory(packet);directory(bundle)
    require(HEX.fullmatch(kit_pin) and HEX.fullmatch(exe_pin),"independent kit/executable pins required")
    raw=read(bundle/"manifest.json",524288)
    sig=read(packet/"manifest.sig",64)
    key=read(packet/"review-public.bin",32)
    require(sha(raw)==MANIFEST and read(packet/"manifest.json",524288)==raw
            and len(sig)==64 and sha(sig)==SIG and len(key)==32 and sha(key)==KEY,
            "retained signed inputs differ")
    doc=json_object(raw)
    require(doc["host"]==HOST and len(doc["releases"])==1
            and doc["releases"][0]["id"]=="native" and doc["releases"][0]["revision"]==
            "23a8783a6a3a4ffb8d76c7b0a07b4e85ff419833","wrong selected release")
    require(doc["publisher_identity_verified"] is False and doc["production_release_qualified"] is False,
            "unexpected authority")
    inventory(bundle,doc)
    helpers={n:read(packet/n,1024*1024) for n in HELPERS}
    require(all(sha(helpers[n])==pin for n,pin in HELPERS.items()),"reviewed helper differs")
    kit=read(packet/KIT,2*1024*1024)
    require(sha(kit)==kit_pin,"independent kit digest differs")
    with zipfile.ZipFile(io.BytesIO(kit)) as z:
        rows=z.infolist()
        require(len(rows)==3 and {r.filename for r in rows}=={EXE,"README.txt","SHA256SUMS"}
                and all(stat.S_ISREG(r.external_attr>>16) and 0<r.file_size<=2*1024*1024 for r in rows),
                "unexpected verifier kit member")
        members={r.filename:z.read(r) for r in rows}
    require(sha(members[EXE])==exe_pin,"independent executable digest differs")
    expected="".join(sha(members[n])+"  "+n+"\n" for n in sorted((EXE,"README.txt"))).encode()
    require(members["SHA256SUMS"]==expected,"kit member checksums differ")
    return doc,members[EXE],helpers,sig,key


def write_new(path,data,mode=0o600):
    fd=os.open(path,os.O_WRONLY|os.O_CREAT|os.O_EXCL,mode)
    with os.fdopen(fd,"wb") as f:
        f.write(data);f.flush();os.fsync(f.fileno())


def native_run(packet,bundle,root,kit_pin,exe_pin):
    require(sys.platform=="darwin" and platform.machine()=="x86_64"
            and platform.mac_ver()[0]=="12.7.6" and tuple(sys.version_info[:3])==(3,14,10)
            and sys.implementation.name=="cpython" and os.getuid()!=0,
            "actual native Monterey 12.7.6 Intel CPython 3.14.10 required")
    for name in ("sysctl.proc_translated","hw.optional.arm64"):
        observation=subprocess.run(["/usr/sbin/sysctl","-n",name],
            env={"LC_ALL":"C","LANG":"C"},capture_output=True,timeout=10)
        require((observation.returncode==0 and observation.stdout.strip()==b"0" and not observation.stderr)
                or (observation.returncode!=0 and not observation.stdout and b"unknown oid" in observation.stderr
                    and name.encode() in observation.stderr),"native Intel CPU observation failed")
    directory(root)
    require(re.fullmatch(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}",root.name)
            and root.stat().st_uid==os.getuid() and stat.S_IMODE(root.stat().st_mode)==0o700
            and not list(root.iterdir()) and shutil.disk_usage(root).free>50*2**30
            and os.getloadavg()[0]/max(1,os.cpu_count() or 1)<0.8,"private new fixture/resource admission required")
    require(all(not root.is_relative_to(p) and not p.is_relative_to(root) for p in (packet,bundle)),
            "fixture must be separate from retained inputs")
    doc,exe,helpers,sig,key=preflight(packet,bundle,kit_pin,exe_pin)
    qa=root/"qa";qa.mkdir(mode=0o700)
    write_new(qa/EXE,exe,0o700)
    for name,data in helpers.items():write_new(qa/name,data)
    write_new(qa/"manifest.sig",sig);write_new(qa/"review-public.bin",key)
    write_new(qa/"altered.sig",bytes([sig[0]^1])+sig[1:])
    destination=root/"native"
    cmd=[sys.executable,"-E","-s","-B",str(qa/"stage_signed_native.py"),
         "--bundle",str(bundle),"--manifest-sha256",MANIFEST,"--release","native",
         "--destination",str(destination),"--verifier",str(qa/EXE),"--verifier-sha256",exe_pin,
         "--signature",str(qa/"manifest.sig"),"--public-key",str(qa/"review-public.bin"),
         "--trusted-review-key-sha256",KEY]
    env={"HOME":str(root),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin","LC_ALL":"C","LANG":"C"}
    def changed(flag,value):
        a=cmd.copy();a[a.index(flag)+1]=str(value);return a
    def run(label,args,code,reason=None):
        r=subprocess.run(args,cwd=qa,env=env,stdin=subprocess.DEVNULL,capture_output=True,timeout=300)
        write_new(qa/(label+".stdout"),r.stdout);write_new(qa/(label+".stderr"),r.stderr)
        require(r.returncode==code,label+" exit differs")
        if code:require(not r.stdout and reason in r.stderr,label+" rejection differs")
        return r.stdout
    for label,args,reason in (
        ("wrong-verifier-pin",changed("--verifier-sha256","0"*64),b"executable pin"),
        ("wrong-key-pin",changed("--trusted-review-key-sha256","0"*64),b"review key"),
        ("altered-signature",changed("--signature",qa/"altered.sig"),b"native signed payload review rejected"),
        ("missing-option",cmd[:-2],b"required"),
    ):
        run(label,args,2,reason);require(not destination.exists(),"rejected stage created destination")
    result=json_object(run("signed-native-stage",cmd,0))
    receipt=read(destination/"stage-receipt.json",524288)
    combined=read(destination/"signed-native-stage-receipt.json",524288)
    stage=json_object(receipt)
    require(json_object(combined)==result and result["host"]==HOST and result["manifest_sha256"]==MANIFEST
            and result["stage_receipt_sha256"]==sha(receipt) and result["native_payload_review_verified"] is True
            and result["verified_payload_files"]==30 and result["verified_payload_bytes"]==14467003
            and result["stage_completed"] is True and result["native_review"]["native_os_cpu_verified"] is True,
            "signed native stage result differs")
    require(stage["runtime_package_count"]==29 and stage["feature_scope"]=="core"
            and all(stage[k] is True for k in ("exact_versions","pip_check","native_default_disabled"))
            and stage["service_activated"] is False,"staged runtime differs")
    require(all(result[k] is False for k in ("publisher_identity_verified","production_release_qualified",
                                            "install_authorized","service_activated")),"unexpected authority")
    require(all(stat.S_IMODE((destination/n).stat().st_mode)==0o600 for n in
                ("stage-receipt.json","signed-native-stage-receipt.json")),"receipt permissions differ")
    require({f.name for f in (destination/"verified-files").iterdir()}=={s["name"] for s in doc["files"]},
            "staged payload inventory differs")
    for spec in doc["files"]:
        require(sha(read(destination/"verified-files"/spec["name"],spec["bytes"]))==spec["sha256"],
                "staged payload differs")
    run("reentry",cmd,2,b"new private fixture release required")
    require(read(destination/"stage-receipt.json",524288)==receipt
            and read(destination/"signed-native-stage-receipt.json",524288)==combined,"receipt changed")
    preflight(packet,bundle,kit_pin,exe_pin)
    q={"scope":"native Intel signed selected payload development stage","native_intel_execution_verified":True,
       "host":HOST,"manifest_sha256":MANIFEST,"verified_payload_files":30,"verified_payload_bytes":14467003,
       "runtime_package_count":29,"negative_before_stage":4,"reentry_refused":True,
       "stage_receipt_sha256":sha(receipt),"signed_native_stage_receipt_sha256":sha(combined),
       "retained_inputs_preserved":True,"production_release_qualified":False,"install_authorized":False,
       "service_activated":False}
    write_new(qa/"qualification.json",(json.dumps(q,indent=2,sort_keys=True)+"\n").encode())
    return q


def main():
    p=argparse.ArgumentParser(description=__doc__)
    for n in ("packet","bundle"):p.add_argument("--"+n,required=True,type=Path)
    for n in ("kit-sha256","verifier-sha256"):p.add_argument("--"+n,required=True)
    p.add_argument("--fixture-root",type=Path)
    a=p.parse_args()
    try:
        if a.fixture_root is None:
            preflight(a.packet,a.bundle,a.kit_sha256,a.verifier_sha256)
            q={"scope":"portable exact Intel payload/kit preflight","files":30,"bytes":14467003,
               "native_intel_execution_verified":False,"native_stage_completed":False,
               "signature_execution_performed":False,"production_release_qualified":False,"install_authorized":False}
        else:
            q=native_run(a.packet,a.bundle,a.fixture_root,a.kit_sha256,a.verifier_sha256)
    except (ValueError,OSError,KeyError,TypeError,AttributeError,RecursionError,subprocess.SubprocessError,zipfile.BadZipFile) as exc:
        print("Intel payload stage qualification rejected: "+str(exc),file=sys.stderr)
        return 2
    print(json.dumps(q,indent=2,sort_keys=True));return 0


if __name__=="__main__":
    raise SystemExit(main())
