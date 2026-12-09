"""Stage a pinned development bundle in a NEW local private fixture.

This does not install a production worker, register an application, change
permissions of an existing installation, or activate any service. It depends
on the existing matching native Python. The manifest pin must come from an
independently verified review record. Use an owner-controlled static local
source; no hostile concurrent filesystem replacement guarantee.
"""
import argparse
from email.parser import BytesParser
import hashlib
import hmac
import json
import os
from pathlib import Path
import platform
import re
import stat
import struct
import sysconfig
import subprocess
import sys
import tempfile
import zipfile

from offline_bundle import validate_bundle

_SCOPE = "offline_runtime_development_candidate"
_LOCK_LINE = re.compile(r"([a-z0-9][a-z0-9-]*)(?:\[v2\])?==([0-9A-Za-z.+!_-]+) --hash=sha256:([0-9a-f]{64})")
_FIXTURE = re.compile(r"rdc-runtime-fixture-[a-z0-9][a-z0-9-]{0,63}")
def require(ok,reason):
    if not ok:raise ValueError(reason)

def sha(path):
    with path.open("rb") as stream:return hashlib.file_digest(stream,"sha256").hexdigest()

def directory(path):
    require(isinstance(path,Path) and path.is_absolute() and ".." not in path.parts,
            "absolute directory required")
    for part in (path,*path.parents):
        require(stat.S_ISDIR(part.lstat().st_mode),"nonlocal or symlink directory")

def read_regular(path,expected_size):
    directory(path.parent)
    before=path.lstat()
    require(stat.S_ISREG(before.st_mode) and before.st_size<=expected_size,"invalid file")
    fd=os.open(path,os.O_RDONLY | getattr(os,"O_NOFOLLOW",0) | getattr(os,"O_NONBLOCK",0))
    with os.fdopen(fd,"rb") as stream:
        def identity(info):
            return (info.st_dev,info.st_ino,info.st_mode,info.st_size,info.st_mtime_ns,info.st_ctime_ns)
        require(identity(os.fstat(stream.fileno()))==identity(before),"file changed")
        data=stream.read(expected_size+1)
        require(len(data)==before.st_size and identity(os.fstat(stream.fileno()))==identity(before),"file changed")
    return data

def copy_pinned(source,dest,spec):
    # Bounded verified copy to the private version directory; use only copied
    # files in the later pip invocation. Preserve source artifacts.
    data=read_regular(source,spec["bytes"])
    require(len(data)==spec["bytes"] and hmac.compare_digest(hashlib.sha256(data).hexdigest(),spec["sha256"]),
            "artifact digest mismatch")
    with dest.open("xb") as out:
        out.write(data);out.flush();os.fsync(out.fileno())
    require(sha(dest)==spec["sha256"],"staged file digest mismatch")

def linux_actual_host():
    if os.getuid()==0:raise ValueError("unprivileged fixture required")
    if sys.platform!="linux" or platform.system()!="Linux":raise ValueError("Linux required")
    arch=platform.machine()
    if arch not in ("x86_64","aarch64") or struct.calcsize("P")!=8:raise ValueError("native 64-bit host required")
    if sysconfig.get_platform()!="linux-"+arch or sys.implementation.name!="cpython" or sysconfig.get_config_var("Py_GIL_DISABLED"):
        raise ValueError("unsupported interpreter")
    release=platform.release()
    m=re.fullmatch(r"([0-9]+)\.([0-9]+)\.([0-9]+)(?:[-+._][A-Za-z0-9.+_-]*)?",release)
    if not m:raise ValueError("unknown kernel")
    r=subprocess.run(["/usr/bin/getconf","GNU_LIBC_VERSION"],env={"LC_ALL":"C","LANG":"C"},capture_output=True,check=True,text=True)
    m2=re.fullmatch(r"glibc ([0-9]+)\.([0-9]+)\n?",r.stdout)
    if not m2 or r.stderr:raise ValueError("unknown libc")
    d=platform.freedesktop_os_release()
    if not all(re.fullmatch(r"[A-Za-z0-9._-]{1,80}",d.get(k,"")) for k in ("ID","VERSION_ID")):
        raise ValueError("unknown distribution")
    return {"os":"linux","arch":arch,"version":list(map(int,m.groups())),"python":list(sys.version_info[:3]),
            "kernel_release":release,"libc":"glibc","libc_version":list(map(int,m2.groups())),
            "distribution_id":d["ID"],"distribution_version":d["VERSION_ID"]}

def actual_host():
    if sys.platform == 'linux':
        return linux_actual_host()
    require(platform.system()=="Darwin" and platform.machine() in ("arm64","x86_64"),"unsupported host")
    require(struct.calcsize("P")==8,"64-bit Python required")
    require(sys.implementation.name=="cpython","CPython required")
    require(not sysconfig.get_config_var("Py_GIL_DISABLED"),"free-threaded Python unsupported")
    version=platform.mac_ver()[0].split(".")
    require(1<=len(version)<=3 and all(x.isascii() and x.isdecimal() for x in version),"unknown OS version")
    # Explicitly reject translated processes on Apple silicon. Older native
    # Intel macOS may lack the translation sysctl; other failures fail closed.
    r=subprocess.run(["/usr/sbin/sysctl","-n","sysctl.proc_translated"],capture_output=True,
                    env={"LC_ALL":"C","LANG":"C"},check=False)
    if r.returncode==0:
        require(r.stdout.strip()==b"0","translated or unknown process")
    else:
        require(b"unknown oid" in r.stderr and b"sysctl.proc_translated" in r.stderr and not r.stdout,
                "unable to establish native host")
    return {"os":"macos","arch":platform.machine(),"version":[int(x) for x in version]+[0]*(3-len(version)),
            "python":list(sys.version_info[:3])}

def locked_versions(directory_path,selected):
    lock_name=selected["release"]["lock"]
    lock=(directory_path/lock_name).read_text(encoding="ascii")
    specs={x["name"]:x for x in selected["files"] if x["name"]!=lock_name}
    by_hash={x["sha256"]:x["name"] for x in specs.values()}
    require(len(by_hash)==len(specs),"ambiguous wheel digests")
    versions={};seen=set();feature_scope=None
    for line in lock.splitlines():
        m=_LOCK_LINE.fullmatch(line)
        require(m is not None,"unsupported lock syntax")
        name,version,digest=m.groups()
        require(name not in versions and digest in by_hash and digest not in seen,"lock inventory mismatch")
        wheel=by_hash[digest]
        with zipfile.ZipFile(directory_path/wheel) as archive:
            entries=[n for n in archive.namelist() if n.endswith(".dist-info/METADATA")]
            require(len(entries)==1 and archive.getinfo(entries[0]).file_size<=524288,"invalid wheel metadata")
            metadata=BytesParser().parsebytes(archive.read(entries[0]))
        names=metadata.get_all("Name") or []
        vals=metadata.get_all("Version") or []
        require(len(names)==len(vals)==1 and re.sub(r"[-_.]+","-",names[0]).lower()==name and vals[0]==version,"lock wheel identity mismatch")
        require((name=="rdc-agent-workspace") == (wheel==selected["release"]["wheel"]),"release wheel mismatch")
        if name=="rdc-agent-workspace":
            feature_scope="core+v2" if "[v2]" in line else "core"
        else:
            require("[v2]" not in line,"unexpected extra scope")
        versions[name]=version;seen.add(digest)
    require(seen==set(by_hash) and "rdc-agent-workspace" in versions,"incomplete lock")
    require(feature_scope is not None,"missing release lock scope")
    return versions,feature_scope

def publish_stage_receipt(destination, receipt):
    final_path = destination / "stage-receipt.json"
    descriptor, temporary_path = tempfile.mkstemp(
        dir=destination,
        prefix=".stage-receipt-",
        suffix=".tmp",
    )
    published = False

    try:
        os.fchmod(descriptor, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as out:
            descriptor = -1
            json.dump(receipt, out, indent=2)
            out.write("\n")
            out.flush()
            os.fsync(out.fileno())

        os.link(temporary_path, final_path)
        published = True

        os.unlink(temporary_path)

        directory_flags = os.O_RDONLY | getattr(os, "O_DIRECTORY", 0)
        directory_fd = os.open(destination, directory_flags)
        try:
            os.fsync(directory_fd)
        finally:
            os.close(directory_fd)
    finally:
        if descriptor >= 0:
            os.close(descriptor)
        if not published:
            try:
                os.unlink(temporary_path)
            except FileNotFoundError:
                pass

def stage(bundle,pin,release_id,destination):
    directory(bundle);directory(bundle/"files");directory(destination.parent)
    require(destination.is_absolute() and ".." not in destination.parts and _FIXTURE.fullmatch(destination.parent.name),"fixture-only destination required")
    root_info=destination.parent.lstat()
    require(root_info.st_uid==os.getuid() and not root_info.st_mode&0o077,"fixture root must be private")
    raw=read_regular(bundle/"manifest.json",524288)
    chosen=validate_bundle(raw,pin,release_id,actual_host())
    require(destination.name==chosen["release"]["id"] and not os.path.lexists(destination),"new release directory required")
    # Validate exact bundle inventory (including unselected file names) before
    # staging. The independently pinned manifest remains the trust boundary.
    manifest=json.loads(raw)
    require({x.name for x in (bundle/"files").iterdir()}=={x["name"] for x in manifest["files"]},"bundle inventory mismatch")
    destination.mkdir(mode=0o700)
    files=destination/"verified-files";files.mkdir(mode=0o700)
    for spec in chosen["files"]:
        copy_pinned(bundle/"files"/spec["name"],files/spec["name"],spec)
    versions,feature_scope=locked_versions(files,chosen)
    private_home=destination/"home";private_home.mkdir(mode=0o700)
    logs=destination/"logs";logs.mkdir(mode=0o700)
    env={"HOME":str(private_home),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin","LC_ALL":"C","LANG":"C",
         "PIP_CONFIG_FILE":os.devnull,"PIP_NO_INDEX":"1","PIP_DISABLE_PIP_VERSION_CHECK":"1",
         "PYTHONNOUSERSITE":"1","PYTHONDONTWRITEBYTECODE":"1"}
    def run(argv,label):
        result=subprocess.run([str(x) for x in argv],env=env,cwd=destination,
                              stdout=subprocess.PIPE,stderr=subprocess.STDOUT,check=False)
        with (logs/(label+".log")).open("xb") as out:out.write(result.stdout)
        require(result.returncode==0,"staging command failed; inspect private log")
        return result.stdout
    venv=destination/"venv"
    run([sys.executable,"-I","-m","venv",venv],"venv")
    py=venv/"bin/python"
    require("include-system-site-packages = false" in (venv/"pyvenv.cfg").read_text().lower(),"venv isolation failed")
    run([py,"-I","-c","import sys,site,importlib.metadata as m; assert sys.prefix!=sys.base_prefix and not site.ENABLE_USER_SITE; assert not any(d.metadata.get('Name','').lower()=='rdc-agent-workspace' for d in m.distributions())"],"clean")
    # Some OS-provided ensurepip versions cannot parse modern dependency
    # markers. A bootstrap upgrade is permitted only when the independently
    # pinned release lock explicitly contains its exact verified wheel.
    if "pip" in versions:
        lines=[line for line in (files/chosen["release"]["lock"]).read_text(encoding="ascii").splitlines()
               if line.startswith("pip==")]
        require(len(lines)==1 and _LOCK_LINE.fullmatch(lines[0]) is not None,
                "invalid pinned pip bootstrap")
        bootstrap=destination/"pip-bootstrap.lock"
        with bootstrap.open("x",encoding="ascii") as out:out.write(lines[0]+"\n")
        run([py,"-I","-m","pip","--isolated","--disable-pip-version-check","install",
             "--no-index","--only-binary=:all:","--require-hashes","--no-deps","--no-cache-dir",
             "--find-links",files,"-r",bootstrap],"pip-bootstrap")
        observed=run([py,"-I","-c","from importlib.metadata import version; print(version('pip'))"],"pip-version").decode().strip()
        require(observed==versions["pip"],"bootstrap pip version mismatch")
    run([py,"-I","-m","pip","--isolated","--disable-pip-version-check","install",
         "--no-index","--only-binary=:all:","--require-hashes","--no-cache-dir",
         "--find-links",files,"-r",files/chosen["release"]["lock"]],"offline-install")
    run([py,"-I","-m","pip","check"],"pip-check")
    actual=json.loads(run([py,"-I","-c","import json,importlib.metadata as m; print(json.dumps({d.metadata['Name']:d.version for d in m.distributions()}))"],"installed-versions"))
    actual={re.sub(r"[-_.]+","-",n).lower():v for n,v in actual.items() if n.lower()!="pip" or "pip" in versions}
    require(actual==versions,"installed versions differ from lock")
    run([py,"-I","-m","rdc","--help"],"rdc-help")
    if feature_scope=="core+v2":
        run([py,"-I","-c","import websockets.asyncio.server,rdc.gateway_standalone,rdc.relay_v2"],"v2-imports")
    info=json.loads(run([py,"-I","-c","import json,sysconfig,pathlib,rdc.native_terminal as n; print(json.dumps({'site':sysconfig.get_paths()['purelib'],'module':str(pathlib.Path(n.__file__).resolve()),'native_default_disabled':n.validated_helper() is None}))"],"runtime"))
    site=Path(info["site"]);require(site.resolve().is_relative_to(venv.resolve()) and Path(info["module"])==site/"rdc/native_terminal.py" and info["native_default_disabled"],"wrong runtime import")
    receipt={"scope":_SCOPE,"manifest_sha256":pin,"release":chosen["release"],
             "host":chosen["host"],"python":str(py),"site":str(site),"dependency_count":len(versions),
             "exact_versions":True,"pip_check":True,"native_default_disabled":True,
             "feature_scope":feature_scope,"v2_imports_verified":feature_scope=="core+v2",
             "runtime_package_count":len(versions)-int("pip" in versions),
             "pinned_bootstrap_pip":versions.get("pip"),
             "publisher_identity_verified":False,"production_release_qualified":False,
             "service_activated":False}
    publish_stage_receipt(destination,receipt)
    return receipt

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("bundle","destination"):parser.add_argument("--"+name,required=True,type=Path)
    for name in ("manifest-sha256","release"):parser.add_argument("--"+name,required=True)
    args=parser.parse_args()
    try:
        result=stage(args.bundle,args.manifest_sha256,args.release,args.destination)
    except (ValueError,OSError,subprocess.SubprocessError,zipfile.BadZipFile,UnicodeError):
        print("Offline development staging rejected; existing installs untouched.",file=sys.stderr);return 2
    print(json.dumps(result,indent=2));return 0
if __name__=="__main__":raise SystemExit(main())
