"""Target-only mobile development transport, no installation or signing.

Apple: exact reviewed regular app tree, modes and bytes in IPA-format ZIP.
Verify source and restored code signatures independently on the native host.
Android: inspect already-signed APK/AAB as opaque pinned bytes; never rezip.
Actual platform signing, OS compatibility and device installation are separate.
Static owner-controlled input directories; no hostile concurrent tree guarantee.
"""
import hashlib
import io
import os
from pathlib import Path
import re
import plistlib
import stat
import unicodedata
import zipfile

from stage_offline_runtime import directory, read_regular, require

MAX_EXPANDED=512*1024*1024
MAX_ARCHIVE=256*1024*1024
MAX_FILE=128*1024*1024
MAX_MEMBERS=20000
HEX=re.compile(r"[0-9a-f]{64}")
ABIS={"aarch64":"arm64-v8a","armv7":"armeabi-v7a","x86_64":"x86_64","x86":"x86"}

def sha(raw):
    return hashlib.sha256(raw).hexdigest()

def name_parts(name):
    require(type(name) is str and 0<len(name)<=1024 and name==unicodedata.normalize("NFC",name)
            and "\\" not in name and ":" not in name and not any(ord(c)<32 or ord(c)==127 for c in name),
            "unsafe mobile member name")
    parts=name.removesuffix("/").split("/")
    require(all(p not in ("",".","..") and not p.endswith((" ",".")) for p in parts),
            "unsafe mobile member path")
    return parts

def names_ok(names):
    seen={};files=set();dirs=set();exact=set()
    for name in names:
        parts=name_parts(name)
        path="/".join(parts)
        require(path not in exact,"duplicate mobile member")
        exact.add(path)
        for i in range(1,len(parts)+1):
            p="/".join(parts[:i]);key=p.casefold()
            require(seen.setdefault(key,p)==p,"mobile case alias")
            if i<len(parts) or name.endswith("/"):
                require(key not in files,"mobile file directory collision");dirs.add(key)
            else:
                require(key not in dirs and key not in files,"mobile file directory collision");files.add(key)

def file_bytes(path,size):
    require(0<=size<=MAX_FILE,"mobile member size bound")
    raw=read_regular(path,size)
    require(len(raw)==size,"mobile member size changed")
    return raw

def apple_inventory(app,manifest):
    directory(app)
    require(app.name.endswith(".app") and len(name_parts(app.name))==1 and type(manifest) is dict
            and 0<len(manifest)<=MAX_MEMBERS and all(type(v) is str and HEX.fullmatch(v) for v in manifest.values()),
            "exact reviewed Apple app manifest required")
    prefix="Payload/"+app.name
    rows={"Payload/":{"mode":0o755,"bytes":0,"sha256":None}}
    def visit(path,rel):
        i=path.lstat()
        require(stat.S_ISDIR(i.st_mode) or stat.S_ISREG(i.st_mode),"nonregular mobile app member")
        mode=stat.S_IMODE(i.st_mode)
        require(mode<=0o777,"special mobile file mode")
        if stat.S_ISDIR(i.st_mode):
            rows[rel+"/"]={"mode":mode,"bytes":0,"sha256":None}
            for child in sorted(path.iterdir()):
                visit(child,rel+"/"+child.name)
        else:
            digest=sha(file_bytes(path,i.st_size))
            key=path.relative_to(app).as_posix()
            require(manifest.get(key)==digest,"reviewed mobile member digest differs")
            rows[rel]={"mode":mode,"bytes":i.st_size,"sha256":digest}
        require(len(rows)<=MAX_MEMBERS,"mobile member count bound")
    visit(app,prefix)
    names_ok(rows)
    observed={k.removeprefix(prefix+"/"):v["sha256"] for k,v in rows.items() if v["sha256"] is not None}
    require(observed==manifest and "Info.plist" in manifest and sum(v["bytes"] for v in rows.values())<=MAX_EXPANDED,
            "reviewed Apple app inventory differs")
    return rows

def apple_compatibility(info_raw,target,os_version):
    """Use actual admitted app metadata, not the planned catalogue minimum."""
    require(target in ("ios","ipados","tvos") and type(info_raw) is bytes and 0<len(info_raw)<=1024*1024,
            "Apple device compatibility input")
    def version(value):
        require(type(value) is str and re.fullmatch(r"[0-9]{1,3}(?:\.[0-9]{1,3}){0,2}",value),
                "invalid Apple OS version")
        v=tuple(map(int,value.split(".")))
        return v+(0,)*(3-len(v))
    try:
        info=plistlib.loads(info_raw)
    except (plistlib.InvalidFileException,ValueError,TypeError,OverflowError) as e:
        raise ValueError("invalid Apple bundle metadata") from e
    family={"ios":1,"ipados":2,"tvos":3}[target]
    platform="AppleTVOS" if target=="tvos" else "iPhoneOS"
    require(type(info) is dict and info.get("CFBundleSupportedPlatforms")==[platform]
            and info.get("CFBundlePackageType")=="APPL","signed device app required; no simulator package")
    families=info.get("UIDeviceFamily")
    require(type(families) is list and all(type(x) is int for x in families)
            and family in families and (target!="tvos" or families==[3]),"Apple device family unsupported")
    minimum=info.get("MinimumOSVersion")
    require(version(os_version)>=version(minimum),"Apple target OS too old for this package")
    return {"target":target,"device_family":family,"minimum_os":minimum,
            "target_os":os_version,"metadata_compatible":True,
            "device_install_verified":False,"install_authorized":False}

def app_name(inventory):
    roots=[n for n in inventory if n.startswith("Payload/") and n.endswith(".app/") and n.count("/")==2]
    require(len(roots)==1 and "Payload/" in inventory,"one Apple app required")
    return roots[0].split("/")[1]

def review_archive(raw):
    require(type(raw) is bytes and 0<len(raw)<=MAX_ARCHIVE,"mobile archive bound")
    try:
        archive=zipfile.ZipFile(io.BytesIO(raw))
        infos=archive.infolist()
        require(0<len(infos)<=MAX_MEMBERS,"mobile member count bound")
        names_ok([i.filename for i in infos])
        require(sum(i.file_size for i in infos)<=MAX_EXPANDED,"expanded mobile archive bound")
        for i in infos:
            require(i.filename==i.orig_filename and not i.flag_bits&1
                    and i.compress_type in (zipfile.ZIP_STORED,zipfile.ZIP_DEFLATED)
                    and 0<=i.file_size<=MAX_FILE,"unsupported mobile member")
            mode=i.external_attr>>16
            require(stat.S_IFMT(mode) in (0,stat.S_IFREG,stat.S_IFDIR)
                    and not (i.is_dir() and i.file_size),"nonregular mobile archive member")
        return archive,infos
    except (zipfile.BadZipFile,OSError,NotImplementedError,RuntimeError) as e:
        raise ValueError("invalid mobile archive") from e

def pack_apple(app,inventory,*,level):
    require(type(level) is int and 0<=level<=9,"mobile compression level")
    name=app_name(inventory)
    require(app.name==name,"app root differs")
    prefix="Payload/"+name+"/"
    manifest={n.removeprefix(prefix):v["sha256"] for n,v in inventory.items() if v["sha256"] is not None}
    require(apple_inventory(app,manifest)==inventory,"Apple input changed")
    out=io.BytesIO()
    with zipfile.ZipFile(out,"w",allowZip64=False) as archive:
        for n,v in sorted(inventory.items()):
            i=zipfile.ZipInfo(n,date_time=(2026,12,7,0,0,0))
            i.create_system=3
            i.external_attr=((stat.S_IFDIR if n.endswith("/") else stat.S_IFREG)|v["mode"])<<16
            if n.endswith("/"):
                i.external_attr|=0x10;data=b""
            else:
                data=file_bytes(app/n.removeprefix(prefix),v["bytes"])
                require(sha(data)==v["sha256"],"Apple input changed during packing")
            i.compress_type=zipfile.ZIP_STORED if n.endswith("/") or level==0 else zipfile.ZIP_DEFLATED
            archive.writestr(i,data,compresslevel=level)
    raw=out.getvalue()
    review_apple(raw,inventory)
    require(apple_inventory(app,manifest)==inventory,"Apple input changed during packing")
    return raw

def review_apple(raw,inventory):
    archive,infos=review_archive(raw)
    try:
        app_name(inventory)
        require(set(i.filename for i in infos)==set(inventory),"Apple archive inventory differs")
        for i in infos:
            v=inventory[i.filename];mode=i.external_attr>>16
            expected=(stat.S_IFDIR if i.is_dir() else stat.S_IFREG)|v["mode"]
            require(mode==expected and i.file_size==v["bytes"],"Apple member mode or size differs")
            if not i.is_dir():
                require(sha(archive.read(i))==v["sha256"],"Apple archive member digest differs")
        return {"scope":"apple_mobile_exact_development_transport","files":sum(v["sha256"] is not None for v in inventory.values()),
                "archive_bytes":len(raw),"archive_sha256":sha(raw),"exact_bytes_modes_verified":True,
                "signature_verified":False,"production_release_qualified":False,"install_authorized":False}
    except (zipfile.BadZipFile,OSError,NotImplementedError,RuntimeError) as e:
        raise ValueError("invalid Apple archive member") from e
    finally:
        archive.close()

def restore_apple(raw,inventory,destination):
    review_apple(raw,inventory)
    directory(destination)
    i=destination.lstat()
    require(i.st_uid==os.getuid() and stat.S_IMODE(i.st_mode)==0o700 and not any(destination.iterdir()),
            "new empty private mobile restore root required")
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        # Authenticated exact inventory; never use extractall.
        for n,v in sorted(inventory.items(),key=lambda x:(x[0].count("/"),x[0])):
            path=destination/n.rstrip("/")
            if n.endswith("/"):path.mkdir(mode=0o700)
            else:
                with path.open("xb") as f:f.write(archive.read(n))
                path.chmod(v["mode"])
        for n,v in sorted(inventory.items(),key=lambda x:x[0].count("/"),reverse=True):
            if n.endswith("/"): (destination/n.rstrip("/")).chmod(v["mode"])
    app=destination/"Payload"/app_name(inventory)
    prefix="Payload/"+app.name+"/"
    manifest={n.removeprefix(prefix):v["sha256"] for n,v in inventory.items() if v["sha256"] is not None}
    require(apple_inventory(app,manifest)==inventory,"restored Apple inventory differs")
    return app

def review_android(raw,pin,kind,arch):
    require(kind in ("apk","aab") and arch in ABIS and type(pin) is str and HEX.fullmatch(pin)
            and type(raw) is bytes and sha(raw)==pin,"independent Android artifact pin required")
    archive,infos=review_archive(raw)
    try:
        names={i.filename for i in infos if not i.is_dir()}
        require(not names.intersection({"catalog.json","planned-targets.json","manifest.json"}),
                "unexpected whole-catalogue or wrapper content")
        if kind=="apk":
            require("AndroidManifest.xml" in names and "classes.dex" in names,"standalone APK structure required")
        else:
            require({"BundleConfig.pb","base/manifest/AndroidManifest.xml"}<=names,
                    "Android App Bundle structure required")
        abis=set()
        for name in names:
            parts=name.split("/")
            if kind=="aab":parts=parts[1:]
            if len(parts)>=3 and parts[0]=="lib" and parts[-1].endswith(".so"):
                require(parts[1] in ABIS.values(),"unrecognized Android ABI")
                abis.add(parts[1])
        requested=ABIS[arch]
        require(not abis or requested in abis,"Android target ABI missing")
        require(kind=="aab" or not abis or abis=={requested},"target-specific signed APK required; do not modify signed APK")
        require(archive.testzip() is None,"Android member CRC mismatch")
        return {"scope":"android_pinned_mobile_development_transport","format":kind,"arch":arch,
                "native_abis":sorted(abis),"archive_bytes":len(raw),"archive_sha256":pin,
                "repack_required":False,"direct_install_candidate":kind=="apk","store_split_required":kind=="aab",
                "signature_verified":False,"production_release_qualified":False,"install_authorized":False}
    except (zipfile.BadZipFile,OSError,NotImplementedError,RuntimeError) as e:
        raise ValueError("invalid Android archive member") from e
    finally:
        archive.close()
