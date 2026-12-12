"""Build one local RDC app from the matching Mac download. Uses no system installer."""
import argparse
import hashlib
import json
import os
import platform
import plistlib
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
RELEASE = "https://github.com/TOC-CS/RDC/releases/download/v0.1.0a16/"
BUILDS = {
    "arm64": (26, "macosx_26_0_arm64", "bd13ba192a7db1d5e655465b08983671c12a09641f07718b00c82d8c3266e776"),
    "x86_64": (12, "macosx_12_0_x86_64", "73191a1259462114e330748efd4c41e8bb4b4849cefe100850b7dcb46c0034be")
}

def select(system, arch, major):
    if system != "Darwin" or arch not in BUILDS or major < BUILDS[arch][0]:
        raise ValueError("Use an Apple silicon Mac with macOS 26+ or an Intel Mac with macOS 12+.")
    _, tag, pin = BUILDS[arch]
    return "rdc_agent_workspace-0.1.0a16-py3-none-" + tag + ".whl", pin

def verify(data, pin):
    if hashlib.sha256(data).hexdigest() != pin:
        raise ValueError("The RDC download did not match this release.")

def destination(home):
    base = home / "RDC-Alpha16"
    workspace = home / "RDC-Workspace"
    if base.exists() or base.is_symlink():
        raise FileExistsError("Existing RDC folder preserved at " + str(base))
    if workspace.is_symlink() or (workspace.exists() and not workspace.is_dir()):
        raise ValueError("RDC-Workspace must be a local folder.")
    return base

def local_config(base):
    exe = base / "RDC.app/Contents/MacOS/RDC"
    return {"mcpServers":{"rdc":{"command":str(exe),"args":["--stdio"]}}}

def run(*args, **kw):
    subprocess.run([str(x) for x in args], check=True, **kw)

def icon(resources, scratch):
    iconset = scratch / "RDC.iconset"
    iconset.mkdir()
    logo = HERE.parent / "rdc/assets/rdc-logo.png"
    if not logo.exists():
        logo = HERE.parents[1] / "rdc/assets/rdc-logo.png"
    for dim in (16,32,128,256,512):
        for factor in (1,2):
            pixels = dim * factor
            suffix = "@2x" if factor == 2 else ""
            out = iconset / f"icon_{dim}x{dim}{suffix}.png"
            run("/usr/bin/sips","-z",pixels,pixels,logo,"--out",out,stdout=subprocess.DEVNULL)
    run("/usr/bin/iconutil","-c","icns",iconset,"-o",resources/"RDC.icns")

def install(offline=None):
    if sys.version_info < (3,11):
        raise SystemExit("Choose Python 3.11 or newer. Python 3.14 is recommended.")
    if sys.platform != "darwin":
        raise SystemExit("RDC for Mac requires macOS.")
    os.umask(0o077)
    home = Path.home()
    base = destination(home)
    workspace = home / "RDC-Workspace"
    arch = platform.machine()
    if arch == "x86_64" and subprocess.run(
            ["/usr/sbin/sysctl","-n","sysctl.proc_translated"],
            capture_output=True,text=True).stdout.strip() == "1":
        raise SystemExit("Use a native Apple silicon Python outside Rosetta.")
    name, pin = select(platform.system(), arch, int(platform.mac_ver()[0].split(".")[0]))
    run("/usr/bin/xcrun","--find","swiftc",stdout=subprocess.DEVNULL)
    with tempfile.TemporaryDirectory() as folder:
        scratch = Path(folder)
        wheel = scratch / name
        if offline:
            data = (offline/name).read_bytes()
        else:
            with urlopen(RELEASE+name,timeout=60) as source:
                data = source.read(16*1024*1024)
        verify(data,pin)
        wheel.write_bytes(data)
        binary = scratch / "RDC"
        run("/usr/bin/xcrun","swiftc","-swift-version","5","-O","-target",
            arch+"-apple-macosx12.0",HERE/"main.swift","-o",binary)
        base.mkdir(mode=0o700)
        app = base / "RDC.app"
        contents = app / "Contents"
        resources = contents / "Resources"
        mac = contents / "MacOS"
        mac.mkdir(parents=True)
        resources.mkdir()
        shutil.copy2(binary,mac/"RDC")
        shutil.copyfile(HERE/"check.py",resources/"check.py")
        icon(resources,scratch)
        info = dict(CFBundleExecutable="RDC",CFBundleName="RDC",CFBundleDisplayName="RDC",
                    CFBundleIdentifier="org.tocministries.equip.rdc.preview",
                    CFBundleVersion="16",CFBundleShortVersionString="0.1.16",
                    CFBundlePackageType="APPL",CFBundleIconFile="RDC",
                    LSMinimumSystemVersion=str(BUILDS[arch][0])+".0",NSHighResolutionCapable=True)
        (contents/"Info.plist").write_bytes(plistlib.dumps(info))
        runtime = resources / "runtime"
        run(sys.executable,"-I","-m","venv","--copies",runtime)
        python = runtime / "bin/python"
        opts = ["--no-index","--find-links",str(offline)] if offline else []
        run(python,"-I","-m","pip","--isolated","install","--no-compile",
            "--disable-pip-version-check",*opts,wheel)
        run(python,"-I","-m","pip","--isolated","check")
        workspace.mkdir(mode=0o700,exist_ok=True)
        run(python,"-IB","-m","rdc","init","--state-dir",base/"state",
            "--root",workspace,stdout=subprocess.DEVNULL)
        (base/"MCP.json").write_text(json.dumps(local_config(base),indent=2)+"\n")
        run(mac/"RDC","--check",timeout=40)
        print("Open",app)
        print("Local assistant settings",base/"MCP.json")

if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--offline",type=Path,help="Local folder containing the wheel and dependencies")
    install(parser.parse_args().offline)
