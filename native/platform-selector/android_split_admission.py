"""Read-only base-module, device-selected APK-set inventory review.

The input is a bundletool-generated set for one ABI. This verifies exact
reviewed DEX and native library bytes and split closure, not TOC protobuf
semantics, signer authenticity, Android runtime or installation authority.
"""
import re
import zipfile
from mobile_package_transport import review_archive,require,sha,HEX,MAX_EXPANDED
from android_native_elf import ABI,MEMBER,review_elf

MASTER="splits/base-master.apk"
SPLIT=re.compile(r"splits/base-[A-Za-z0-9_]+\.apk")
DEX=re.compile(r"classes(?:[2-9]|[1-9][0-9]+)?\.dex")
ABI_SPLITS={a:"splits/base-"+a.replace("-","_")+".apk" for a in ABI}

def review_selected_apk_set(raw,pin,abi,expected_dex,expected_libraries):
    require(type(raw) is bytes and type(pin) is str and HEX.fullmatch(pin) and sha(raw)==pin,"independent APK-set digest required")
    require(abi in ABI,"reviewed target ABI required")
    require(type(expected_dex) is dict and "classes.dex" in expected_dex and
            all(type(n) is str and DEX.fullmatch(n) and type(v) is str and HEX.fullmatch(v) for n,v in expected_dex.items()),
            "exact reviewed DEX inventory required")
    require(type(expected_libraries) is dict and bool(expected_libraries) and
            all(type(n) is str and MEMBER.fullmatch(n) and MEMBER.fullmatch(n).group(1)==abi and type(v) is str and HEX.fullmatch(v)
                for n,v in expected_libraries.items()),"exact reviewed native inventory required")
    outer,infos=review_archive(raw)
    try:
        names={i.filename:i for i in infos if not i.is_dir()}
        required={"toc.pb",MASTER,ABI_SPLITS[abi]}
        require(required<=names.keys() and 3<=len(names)<=32 and names["toc.pb"].file_size>0,
                "selected base-module set incomplete")
        require(all(n=="toc.pb" or SPLIT.fullmatch(n) for n in names),"unexpected wrapper, universal or feature APK")
        require(not (set(names)&(set(ABI_SPLITS.values())-{ABI_SPLITS[abi]})),"foreign ABI split")
        require(all(not i.is_dir() or i.filename=="splits/" for i in infos),"unexpected outer directory")
        require(outer.testzip() is None,"outer archive CRC differs")
        dex={};native={};splits={};total=0
        for n in sorted(set(names)-{"toc.pb"}):
            apk=outer.read(names[n]);inner,children=review_archive(apk)
            try:
                child_names={i.filename:i for i in children if not i.is_dir()}
                require("AndroidManifest.xml" in child_names and inner.testzip() is None,"invalid split manifest or CRC")
                total+=sum(i.file_size for i in children)
                require(total<=MAX_EXPANDED,"aggregate selected split expansion bound")
                for path,i in child_names.items():
                    if DEX.fullmatch(path):
                        require(n==MASTER and path not in dex and path in expected_dex,"unexpected or duplicate split DEX")
                        digest=sha(inner.read(i));require(digest==expected_dex[path],"selected DEX bytes differ")
                        dex[path]=digest
                    elif path.startswith("lib/"):
                        require(n==ABI_SPLITS[abi] and path in expected_libraries and path not in native
                                and i.compress_type==zipfile.ZIP_STORED,"unexpected native path, split or compression")
                        result=review_elf(inner.read(i),abi)
                        require(result["sha256"]==expected_libraries[path],"selected native bytes differ")
                        native[path]=result
                splits[n]={"bytes":len(apk),"sha256":sha(apk)}
            finally:inner.close()
        require(dex==expected_dex and set(native)==set(expected_libraries),"selected payload closure differs")
        return {"scope":"android_base_module_selected_apk_set_content_review","apk_set_sha256":pin,
                "archive_bytes":len(raw),"apk_count":len(splits),"selected_apk_bytes":sum(x["bytes"] for x in splits.values()),
                "native_abis":[abi],"dex":dex,"native":native,"splits":splits,
                "full_catalog_download":False,"toc_semantics_verified":False,"signature_verified":False,
                "device_install_verified":False,"production_release_qualified":False,"install_authorized":False}
    finally:outer.close()
