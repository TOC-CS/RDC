"""Build the native macOS wheel from this checkout inside the existing build lane."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
TLS = ROOT / "native/connect-transport-tls"


def digest(p):
    return hashlib.sha256(p.read_bytes()).hexdigest()


def sources():
    roots = [TLS, ROOT / "native/connect-core", ROOT / "rdc"]
    paths = [p for root in roots for p in root.rglob("*")
             if "node_modules" not in p.parts and "target" not in p.parts and "__pycache__" not in p.parts and p.is_file()]
    paths += [ROOT / "README.md", ROOT / "LICENSE", ROOT / "pyproject.toml", Path(__file__).resolve()]
    return {str(p.relative_to(ROOT)): digest(p) for p in sorted(paths)}


def build(intel_monterey=False):
    machine = platform.machine()
    if sys.platform != "darwin" or machine not in ("arm64", "x86_64"):
        raise SystemExit("Only native ARM64 and x86_64 macOS builds are supported here")
    major = int(platform.mac_ver()[0].split(".")[0])
    extra = []
    if intel_monterey:
        machine, major = "x86_64", 12
        extra = ["--target", "x86_64-apple-darwin"]
        os.environ["MACOSX_DEPLOYMENT_TARGET"] = "12.0"
    tag = f"macosx_{major}_0_{machine}"
    pins = sources()
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    subprocess.run(["cargo", "build", "--release", "--locked", "--offline",
                    "--manifest-path", str(TLS / "Cargo.toml"), "--target-dir", str(target),
                    "--bin", "rdc-connect-native", *extra], check=True)
    if intel_monterey:
        target = target / "x86_64-apple-darwin"
    binary = target / "release/rdc-connect-native"
    if subprocess.check_output(["/usr/bin/lipo", "-archs", binary], text=True).strip() != machine:
        raise RuntimeError("Unexpected native architecture")
    out = ROOT / "dist-connect"
    out.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        stage = Path(tmp)
        for name in ("LICENSE", "README.md", "pyproject.toml"):
            shutil.copy2(ROOT / name, stage)
        shutil.copytree(ROOT / "rdc", stage / "rdc", ignore=shutil.ignore_patterns("node_modules","__pycache__","*.pyc"))
        native = stage / "rdc/native"
        shutil.copy2(binary, native / binary.name)
        meta = dict(system=sys.platform, machine=machine, sha256=digest(binary),
                    inputs_sha256=hashlib.sha256(json.dumps(pins,sort_keys=True).encode()).hexdigest())
        (native / "connect-build.json").write_text(json.dumps(meta,sort_keys=True)+"\n")
        config = stage / "pyproject.toml"
        old = config.read_text()
        new = old.replace('rdc = "rdc.cli:main"', 'rdc = "rdc.cli:main"\nrdc-connect = "rdc.connect_native:main"').replace('"native/*.swift"]','"native/*.swift", "native/rdc-connect-native", "native/connect-build.json"]')
        if new == old or "rdc-connect =" not in new or "native/connect-build.json" not in new:
            raise RuntimeError("Unexpected package layout")
        config.write_text(new)
        (stage / "setup.py").write_text(f"""from setuptools import setup, Distribution
from setuptools.command.bdist_wheel import bdist_wheel
class Native(Distribution):
    def has_ext_modules(self): return True
class Wheel(bdist_wheel):
    def get_tag(self): return ('py3','none','{tag}')
setup(distclass=Native,cmdclass={{'bdist_wheel':Wheel}})
""")
        subprocess.run([sys.executable,"-c","from setuptools.build_meta import build_wheel; build_wheel('dist')"],cwd=stage,check=True)
        wheel, = (stage / "dist").glob("*.whl")
        if not wheel.name.endswith("-py3-none-"+tag+".whl") or pins != sources():
            raise RuntimeError("Platform or source drift")
        with zipfile.ZipFile(wheel) as z:
            member = z.getinfo("rdc/native/rdc-connect-native")
            if not (member.external_attr >> 16) & 0o111 or z.read(member) != binary.read_bytes():
                raise RuntimeError("Wheel lost executable mode or bytes")
        dest = out / wheel.name
        if dest.exists() and digest(dest) != digest(wheel):
            raise FileExistsError("Preserve prior artifact and use a fresh output directory")
        shutil.copy2(wheel,dest)
        (out / (wheel.name+".json")).write_text(json.dumps(dict(wheel_sha256=digest(dest),native=meta,inputs=pins),indent=2)+"\n")
        print(dest, digest(dest))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--intel-monterey", action="store_true", help="Build for Intel macOS 12 or later with the x86_64-apple-darwin Rust target")
    build(parser.parse_args().intel_monterey)
