"""Check actual SDK badging and APK members. Signing and runtime need separate evidence."""
from pathlib import Path
import hashlib
import re
import struct
import sys
import zipfile


def require(value, message):
    if not value:
        raise SystemExit(message)


apk = Path(sys.argv[1])
rows = [s.strip() for s in Path(sys.argv[2]).read_text().splitlines()]


def one(label):
    found = [s for s in rows if s.startswith(label + ":")]
    require(len(found) == 1, "Expected exactly one " + label)
    return found[0]


package = "org.tocministries.rdc.tv"
require("name='" + package + "'" in one("package") and "versionCode='1'" in one("package"), "Identity")
for label in ("launchable-activity", "leanback-launchable-activity"):
    require("name='" + package + ".TvActivity'" in one(label), label)
for feature in ("hardware.touchscreen", "hardware.faketouch", "software.leanback"):
    selected = [s for s in rows if s.startswith("uses-feature")
                and "name='android." + feature + "'" in s]
    require(len(selected) == 1 and selected[0].startswith("uses-feature-not-required:"), feature)
require("name='android.permission.INTERNET'" in one("uses-permission"), "Permission")
require(any(s in ("sdkVersion:'26'", "minSdkVersion:'26'") for s in rows), "Minimum API")
require(one("targetSdkVersion") == "targetSdkVersion:'36'", "Target API")
assets = dict(re.findall(r"(icon|banner)='([^']+)'", one("application")))
with zipfile.ZipFile(apk) as z:
    require(z.testzip() is None and not any(n.startswith("lib/") for n in z.namelist()), "Archive")
    require(b"Lorg/tocministries/rdc/tv/TvActivity;" in z.read("classes.dex"), "TV activity")
    for key in ("icon", "banner"):
        data = z.read(assets[key])
        require(data.startswith(b"\x89PNG\r\n\x1a\n"), key)
        dimensions = struct.unpack(">II", data[16:24])
        require(key != "banner" or dimensions == (320, 180), key)
        print(key, dimensions)
print("TV package metadata passed", apk.stat().st_size, hashlib.sha256(apk.read_bytes()).hexdigest())
