"""Verify a trusted local candidate in a disposable extraction, without activating RDC."""
from build_connect_wheel import sources
import base64, csv, hashlib, io, json, os, platform, subprocess, sys, tempfile, zipfile
from pathlib import Path

if not __debug__:
    raise SystemExit("Assertions required")
root=Path(__file__).resolve().parents[1]
wheel=Path(sys.argv[1]).resolve()
record=json.loads(Path(str(wheel)+".json").read_text())
sha=lambda b:hashlib.sha256(b).hexdigest()
assert sha(wheel.read_bytes())==record["wheel_sha256"]
assert sources()==record["inputs"]
assert sha(json.dumps(record["inputs"],sort_keys=True).encode())==record["native"]["inputs_sha256"]
assert record["native"]["machine"]==platform.machine() and record["native"]["system"]==sys.platform
assert wheel.name.endswith("_"+platform.machine()+".whl")
with tempfile.TemporaryDirectory() as tmp,zipfile.ZipFile(wheel) as z:
    stage=Path(tmp).resolve()
    names=z.namelist()
    assert len(set(names))==len(names) and z.testzip() is None
    rows=list(csv.reader(io.StringIO(z.read(next(k for k in names if k.endswith(".dist-info/RECORD"))).decode())))
    assert sorted(r[0] for r in rows)==sorted(names)
    for k,v,n in rows:
        b=z.read(k)
        assert not Path(k).is_absolute() and ".." not in Path(k).parts
        if not k.endswith(".dist-info/RECORD"):
            assert int(n)==len(b) and v=="sha256="+base64.urlsafe_b64encode(hashlib.sha256(b).digest()).decode().rstrip("=")
        p=Path(z.extract(k,stage))
        p.chmod((z.getinfo(k).external_attr>>16)&0o777)
    tag="-".join(wheel.stem.split("-")[-3:])
    assert tag=="py3-none-macosx_"+platform.mac_ver()[0].split(".")[0]+"_0_"+platform.machine()
    tags=[line[5:] for line in z.read(next(k for k in names if k.endswith(".dist-info/WHEEL"))).decode().splitlines() if line.startswith("Tag: ")]
    assert tags==[tag]
    assert b"Root-Is-Purelib: false" in z.read(next(k for k in names if k.endswith(".dist-info/WHEEL")))
    assert b"rdc-connect = rdc.connect_native:main" in z.read(next(k for k in names if k.endswith("entry_points.txt")))
    env=dict(os.environ,PYTHONPATH=str(stage),PYTHONNOUSERSITE="1",PYTHONDONTWRITEBYTECODE="1")
    def call(*args,success=True):
        r=subprocess.run([sys.executable,"-B",*args],cwd=stage,env=env,capture_output=True,text=True,timeout=120)
        print("stdout",r.stdout,"stderr",r.stderr,flush=True)
        if (r.returncode==0)!=success:raise RuntimeError((r.returncode,r.stdout,r.stderr))
        if "unittest" in args:
            expected={"test_real_profile","test_invalid_profile","test_wrong_types_and_malformed"}
            lines=[v for v in r.stderr.splitlines() if v.startswith("test_")]
            assert len(lines)==3 and {v.split()[0] for v in lines}==expected
            assert all(v.endswith(" ... ok") for v in lines) and "Ran 3 tests" in r.stderr
        return r.stdout if success else r.stderr
    print("RECORD members",len(names),flush=True)
    print(call("-m","rdc.connect_native"))
    print(call("-m","unittest","discover","-s",str(root/"scripts/connect_checks"),"-p","test_*.py","-v"))
    binary=stage/"rdc/native/rdc-connect-native"
    meta=binary.with_name("connect-build.json")
    assert json.loads(meta.read_text())==record["native"]
    assert sha(binary.read_bytes())==record["native"]["sha256"]
    report=json.loads(call(str(root/"scripts/qualify_connect_sessions.py"),str(binary),sys.argv[2]))
    assert [f["address_family"] for f in report["families"]]==[4,6]
    assert all(f["negative_preflight_passed"]==6 for f in report["families"])
    print(json.dumps(report),flush=True)
    assert subprocess.check_output(["/usr/bin/lipo","-archs",binary],text=True).strip()==platform.machine()
    saved=meta.read_text()
    for malformed in ("bad","[]","{}"):
        meta.write_text(malformed)
        assert "RuntimeError: Invalid native package metadata" in call("-m","rdc.connect_native",success=False)
    meta.write_text(json.dumps(dict(record["native"],machine="wrong")))
    assert "different platform" in call("-m","rdc.connect_native",success=False)
    meta.write_text(saved)
    binary.write_bytes(binary.read_bytes()+b"changed")
    assert "integrity verification" in call("-m","rdc.connect_native",success=False)
    binary.unlink()
    assert "lacks the platform-specific" in call("-m","rdc.connect_native",success=False)
    print("wrong architecture, changed bytes and missing payload refused")
