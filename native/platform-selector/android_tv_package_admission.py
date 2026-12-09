"""Conservative TV APK metadata gate using the already reviewed SDK output.

The first profile supports PNG launcher assets and one independently selected
launcher activity. It does not establish native TV execution, UI quality,
store acceptance, localization or publisher trust. Call only after the APK
signature and target API have been reviewed against independent pins.
"""
import re
import struct
import zlib
from mobile_package_transport import review_archive, require

PROFILES=frozenset(("fire-os-companion","android-tv-play-companion","android-tv-legacy-companion"))
MAX_OUTPUT=1024*1024
MAX_ASSET=1024*1024
CLASS=re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_$]*)+")
RESOURCE=re.compile(r"res/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+\.png")

def png_dimensions(raw):
    require(type(raw) is bytes and 33<=len(raw)<=MAX_ASSET and
            raw[:16]==b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR","PNG launcher asset required")
    width,height=struct.unpack(">II",raw[16:24])
    require(0<width<=4096 and 0<height<=4096 and
            zlib.crc32(raw[12:29])&0xffffffff==int.from_bytes(raw[29:33],"big"),
            "invalid PNG dimensions/header")
    return [width,height]

def review_tv_metadata(text,raw,profile,expected_package,expected_activity):
    require(profile in PROFILES and type(expected_package) is str and
            type(expected_activity) is str and CLASS.fullmatch(expected_activity)
            and expected_activity.startswith(expected_package+"."),
            "reviewed TV package profile and activity required")
    require(type(text) is str and 0<len(text)<=MAX_OUTPUT and "\x00" not in text,
            "TV SDK metadata bounds")
    rows=[x.strip() for x in text.splitlines()]
    def launcher(label):
        values=[x for x in rows if x.startswith(label+":")]
        require(len(values)==1,"missing or ambiguous TV launcher")
        m=re.fullmatch(re.escape(label)+r": name='([^']+)'(?: .*|$)",values[0])
        require(m is not None and m.group(1)==expected_activity,"TV launcher identity differs")
        return m.group(1)
    tv=launcher("leanback-launchable-activity")
    launcher("launchable-activity")
    def feature(name,optional):
        rows_for_feature=[]
        for line in rows:
            m=re.match(r"^(uses-feature(?:-not-required|-implied)?): name='([^']+)'(?: |$)",line)
            if m and m.group(2)==name:rows_for_feature.append(m.group(1))
        allowed={"uses-feature-not-required"} if optional else {"uses-feature","uses-feature-not-required"}
        require(len(rows_for_feature)==1 and rows_for_feature[0] in allowed,
                "missing or contradictory TV feature: "+name)
    feature("android.hardware.touchscreen",True)
    feature("android.hardware.faketouch",True)
    feature("android.software.leanback",False)
    applications=[x for x in rows if x.startswith("application:")]
    require(len(applications)==1,"missing or ambiguous TV application metadata")
    def asset(name):
        found=re.findall(r"(?:^| )"+re.escape(name)+r"='([^']*)'",applications[0])
        require(len(found)==1 and RESOURCE.fullmatch(found[0]),"reviewed PNG "+name+" required")
        return found[0]
    icon,banner=asset("icon"),asset("banner")
    require(icon!=banner,"distinct TV launcher assets required")
    archive,infos=review_archive(raw)
    try:
        names={i.filename:i for i in infos}
        def dimensions(path):
            require(path in names and 0<names[path].file_size<=MAX_ASSET,"TV launcher asset absent or oversized")
            return png_dimensions(archive.read(names[path]))
        icon_dimensions=dimensions(icon);banner_dimensions=dimensions(banner)
        require(banner_dimensions==[320,180],"TV banner dimensions differ")
    finally:
        archive.close()
    return {"scope":"android_tv_package_metadata_development_review","profile":profile,
            "tv_launcher":tv,"touchscreen_optional":True,"faketouch_optional":True,
            "leanback_declared":True,"icon_dimensions":icon_dimensions,
            "banner_dimensions":banner_dimensions,"metadata_compatible":True,
            "native_tv_execution_verified":False,"store_submission_qualified":False,
            "production_release_qualified":False,"install_authorized":False}
