"""Development-only fresh-device signature verification bootstrap.

Requires a separately trusted initial installer, bootstrap manifest pin,
selected manifest pin and review-key pin. No RDC runtime or central catalogue.
"""
import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import zipfile
from email.parser import BytesParser

from stage_offline_runtime import actual_host, directory, read_regular, _FIXTURE
from offline_bundle import _valid_host
from offline_payload_reuse import private_directory, selected_manifest, write_new, disjoint

MAX_BOOTSTRAP = 32 * 1024 * 1024
HEX = re.compile(r"[0-9a-f]{64}")
WHEEL = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.+-]{0,159}\.whl")
VERSION = re.compile(r"[0-9][0-9A-Za-z.+!_-]{0,79}")
DISTRIBUTIONS = {"cryptography", "cffi", "pycparser"}
HELPERS = {"offline_bundle.py", "stage_offline_runtime.py",
           "offline_payload_reuse.py", "review_selected_manifest.py"}
SCOPE = "selected_manifest_verifier_bootstrap_development"


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def pin_matches(data, pin):
    return type(pin) is str and HEX.fullmatch(pin) is not None and sha(data) == pin


def strict_json(data):
    def unique(pairs):
        result = {}
        for k, v in pairs:
            require(k not in result, "duplicate bootstrap field")
            result[k] = v
        return result
    def invalid(_):
        raise ValueError("nonfinite bootstrap field")
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique,
                      parse_constant=invalid)


def check_file(root, row, limit):
    require(type(row["bytes"]) is int and 0 < row["bytes"] <= limit
            and type(row["sha256"]) is str and HEX.fullmatch(row["sha256"]),
            "invalid bootstrap file spec")
    try:
        data = read_regular(root/row["name"], row["bytes"])
    except (OSError, ValueError) as exc:
        raise ValueError("bootstrap file unavailable") from exc
    require(len(data) == row["bytes"] and pin_matches(data,row["sha256"]),
            "bootstrap file digest mismatch")
    return data


def read_bootstrap(root, pin, host):
    """Verify all required bytes before running or installing any dependency."""
    directory(root)
    require({p.name for p in root.iterdir()} == {"bootstrap.json","files","helpers"},
            "unexpected bootstrap inventory")
    for folder in ("files","helpers"):
        directory(root/folder)
    raw = read_regular(root/"bootstrap.json",65536)
    require(pin_matches(raw,pin), "independent bootstrap digest mismatch")
    doc = strict_json(raw)
    require(type(doc) is dict and set(doc)=={"schema","scope","host","wheels","helpers"}
            and type(doc["schema"]) is int and doc["schema"]==1
            and doc["scope"]==SCOPE and _valid_host(host)
            and _valid_host(doc["host"]) and doc["host"]==host,
            "wrong bootstrap schema or exact host")
    require(type(doc["wheels"]) is list and len(doc["wheels"])==3
            and type(doc["helpers"]) is list and len(doc["helpers"])==len(HELPERS),
            "invalid minimal bootstrap closure")
    wheels, helpers, versions, lines, folded = {}, {}, {}, [], set()
    for row in doc["wheels"]:
        require(type(row) is dict and set(row)=={"name","distribution","version","bytes","sha256"},
                "invalid wheel spec")
        name, distribution, version = row["name"],row["distribution"],row["version"]
        require(type(name) is str and WHEEL.fullmatch(name)
                and type(distribution) is str and distribution in DISTRIBUTIONS
                and distribution not in versions and name.casefold() not in folded
                and type(version) is str and VERSION.fullmatch(version)
                and name.startswith(distribution+"-"+version+"-"),
                "invalid or unapproved bootstrap wheel")
        data = check_file(root/"files",row,MAX_BOOTSTRAP)
        try:
            with zipfile.ZipFile(io.BytesIO(data)) as z:
                matches=[m for m in z.infolist() if m.filename.endswith(".dist-info/METADATA")]
                require(len(matches)==1 and matches[0].file_size<=524288,
                        "invalid wheel metadata inventory")
                meta=BytesParser().parsebytes(z.read(matches[0]))
                require(meta.get_all("Name")==[distribution] and meta.get_all("Version")==[version],
                        "bootstrap wheel metadata differs")
        except (zipfile.BadZipFile, OSError, RuntimeError) as exc:
            raise ValueError("invalid bootstrap wheel") from exc
        wheels[name]=data
        folded.add(name.casefold())
        versions[distribution]=version
        lines.append(f"{distribution}=={version} --hash=sha256:{row['sha256']}")
    require(set(versions)==DISTRIBUTIONS,"incomplete verification dependency closure")
    for row in doc["helpers"]:
        require(type(row) is dict and set(row)=={"name","bytes","sha256"}
                and type(row["name"]) is str and row["name"] in HELPERS
                and row["name"] not in helpers,"unexpected verification helper")
        helpers[row["name"]]=check_file(root/"helpers",row,1024*1024)
    require(set(helpers)==HELPERS
            and {p.name for p in (root/"files").iterdir()}==set(wheels)
            and {p.name for p in (root/"helpers").iterdir()}==set(helpers)
            and sum(map(len,wheels.values()))+sum(map(len,helpers.values()))<=MAX_BOOTSTRAP,
            "bootstrap inventory or size differs")
    return {"host":host,"wheels":wheels,"helpers":helpers,"versions":versions,
            "lock":("\n".join(sorted(lines))+"\n").encode("ascii")}


def bootstrap_review(root, bootstrap_pin, manifest, manifest_pin, release, signature,
                     public_key, key_pin, fixture_root):
    """Create a fresh private verifier, install only pinned verification wheels."""
    require(os.getuid()!=0 and sys.platform in ("darwin","linux"),
            "unprivileged native fixture required")
    host=actual_host()
    private_directory(fixture_root)
    require(_FIXTURE.fullmatch(fixture_root.name) and disjoint(root,fixture_root),
            "separate private fixture required")
    destination=fixture_root/"verifier"
    require(not os.path.lexists(destination),"existing verifier retained")
    prepared=read_bootstrap(root,bootstrap_pin,host)
    # Exact selected manifest and key pins are checked before any writes.
    selected_manifest(manifest,manifest_pin,release,host)
    require(type(signature) is bytes and len(signature)==64
            and type(public_key) is bytes and len(public_key)==32
            and pin_matches(public_key,key_pin),"invalid review key or signature input")
    require(shutil.disk_usage(fixture_root).free>1024**3,"insufficient fixture disk")
    # Retain any partial verifier after a failed original. Never retry into it.
    destination.mkdir(mode=0o700)
    files=destination/"files";helpers=destination/"helpers"
    home=destination/"home";logs=destination/"logs"
    for folder in (files,helpers,home,logs):folder.mkdir(mode=0o700)
    for folder,entries in ((files,prepared["wheels"]),(helpers,prepared["helpers"])):
        for name,data in entries.items():
            write_new(folder/name,data)
            require(read_regular(folder/name,len(data))==data,"bootstrap copy differs")
    lock=destination/"verification.lock";write_new(lock,prepared["lock"])
    for name,data in (("manifest.json",manifest),("manifest.sig",signature),("review-public.bin",public_key)):
        write_new(destination/name,data)
    env={"HOME":str(home),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin","LC_ALL":"C","LANG":"C",
         "PIP_CONFIG_FILE":os.devnull,"PIP_NO_INDEX":"1","PIP_DISABLE_PIP_VERSION_CHECK":"1",
         "PYTHONNOUSERSITE":"1","PYTHONDONTWRITEBYTECODE":"1"}
    def run(label,args):
        r=subprocess.run([str(x) for x in args],env=env,cwd=destination,
                         capture_output=True,check=False,timeout=180)
        write_new(logs/(label+".stdout"),r.stdout)
        write_new(logs/(label+".stderr"),r.stderr)
        require(r.returncode==0,"verification bootstrap failed: "+label+"; retain private logs")
        return r.stdout
    venv=destination/"venv"
    run("venv",[sys.executable,"-I","-m","venv",venv])
    py=venv/"bin/python"
    require("include-system-site-packages = false" in (venv/"pyvenv.cfg").read_text().lower(),
            "verifier environment not isolated")
    inventory="import importlib.metadata as m,importlib.util,json,site,sys; assert sys.prefix!=sys.base_prefix and not site.ENABLE_USER_SITE; print(json.dumps({'dists':{d.metadata['Name'].lower():d.version for d in m.distributions()},'rdc':importlib.util.find_spec('rdc') is not None}))"
    before=json.loads(run("clean",[py,"-I","-B","-c",inventory]))
    require(not before["rdc"] and set(before["dists"])=={"pip"},"unexpected fresh verifier packages")
    run("verify-dependencies",[py,"-I","-m","pip","--isolated","--disable-pip-version-check","install",
                               "--no-index","--only-binary=:all:","--require-hashes","--no-cache-dir",
                               "--no-deps","--find-links",files,"-r",lock])
    run("pip-check",[py,"-I","-m","pip","check"])
    after=json.loads(run("inventory",[py,"-I","-B","-c",inventory]))
    expected={**before["dists"],**prepared["versions"]}
    require(not after["rdc"] and after["dists"]==expected,"verification dependencies differ")
    for name,data in prepared["helpers"].items():
        require(read_regular(helpers/name,len(data))==data,"verification helper changed")
    # Execute only copied, pinned helper code within the new verifier.
    code=("import sys,json;from pathlib import Path;"
          "sys.path.insert(0,sys.argv[1]);"
          "from stage_offline_runtime import actual_host,read_regular;"
          "from review_selected_manifest import review_manifest;"
          "p=Path(sys.argv[2]);"
          "print(json.dumps(review_manifest(read_regular(p/'manifest.json',524288),"
          "sys.argv[3],sys.argv[4],actual_host(),read_regular(p/'manifest.sig',64),"
          "read_regular(p/'review-public.bin',32),sys.argv[5])))")
    review=json.loads(run("signature",[py,"-I","-B","-c",code,helpers,destination,manifest_pin,release,key_pin]))
    require(review=={"scope":"signed_selected_manifest_development_review",
                     "manifest_sha256":manifest_pin,"trusted_key_sha256":key_pin,
                     "signature_verified_under_pinned_key":True,"publisher_identity_verified":False,
                     "production_release_qualified":False,"install_authorized":False},"signature review differs")
    return {"scope":SCOPE,"host":host,"bootstrap_sha256":bootstrap_pin,
            "manifest_sha256":manifest_pin,"review":review,"verification_distributions":prepared["versions"],
            "runtime_distributions_installed":0,"fresh_isolated_verifier":True,"rdc_importable":False,
            "network_dependency_installation":False,"full_catalog_included":False,
            "publisher_identity_verified":False,"production_release_qualified":False,
            "install_authorized":False}


def main():
    p=argparse.ArgumentParser(description=__doc__)
    for name in ("bootstrap","manifest","signature","public-key","fixture-root"):
        p.add_argument("--"+name,type=Path,required=True)
    for name in ("bootstrap-sha256","manifest-sha256","release","trusted-review-key-sha256"):
        p.add_argument("--"+name,required=True)
    a=p.parse_args()
    try:
        result=bootstrap_review(a.bootstrap,a.bootstrap_sha256,read_regular(a.manifest,524288),
            a.manifest_sha256,a.release,read_regular(a.signature,64),read_regular(a.public_key,32),
            a.trusted_review_key_sha256,a.fixture_root)
    except (OSError,ValueError,RecursionError,subprocess.SubprocessError) as exc:
        print("First-install review rejected: "+str(exc),file=sys.stderr)
        return 2
    print(json.dumps(result,indent=2,sort_keys=True))
    return 0


if __name__=="__main__":
    raise SystemExit(main())
