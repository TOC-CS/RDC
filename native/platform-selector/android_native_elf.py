"""Read-only native ELF/ABI and LOAD alignment gate; not runtime qualification."""
import re
import struct
from mobile_package_transport import review_archive, require, sha

ABI={"arm64-v8a":(2,183,16384),"x86_64":(2,62,16384),
     "armeabi-v7a":(1,40,4096),"x86":(1,3,4096)}
MEMBER=re.compile(r"lib/([^/]+)/[A-Za-z0-9_.+-]+\.so")

def review_elf(raw,abi):
    require(abi in ABI and type(raw) is bytes and len(raw)>=52,"unsupported ELF input")
    cls,machine,minimum=ABI[abi]
    require(raw[:7]==b"\x7fELF"+bytes((cls,1,1)),"ELF class or byte order differs")
    fmt="<HHIQQQIHHHHHH" if cls==2 else "<HHIIIIIHHHHHH"
    ehsize=64 if cls==2 else 52
    phsize=56 if cls==2 else 32
    require(len(raw)>=ehsize,"truncated ELF header")
    typ,observed,version,entry,phoff,shoff,flags,hs,ps,count,ss,sc,si=struct.unpack_from(fmt,raw,16)
    require(typ==3 and observed==machine and version==1 and hs==ehsize and ps==phsize
            and 0<count<=4096 and phoff>=ehsize and phoff+count*ps<=len(raw),
            "invalid shared object or program header table")
    loads=[]
    for i in range(count):
        at=phoff+i*ps
        if cls==2:
            typ,flags,offset,va,pa,fs,ms,align=struct.unpack_from("<IIQQQQQQ",raw,at)
        else:
            typ,offset,va,pa,fs,ms,flags,align=struct.unpack_from("<IIIIIIII",raw,at)
        if typ!=1:continue
        require(fs<=ms and offset<=len(raw) and fs<=len(raw)-offset,"invalid LOAD extent")
        require(align>=minimum and align&(align-1)==0 and offset%align==va%align,
                "native LOAD alignment differs")
        loads.append(align)
    require(bool(loads),"ELF contains no LOAD segments")
    return {"abi":abi,"elf_class":64 if cls==2 else 32,"machine":machine,
            "load_segments":len(loads),"minimum_load_alignment":min(loads),
            "required_load_alignment":minimum,"sha256":sha(raw)}

def review_apk_libraries(raw,expected_abis):
    require(type(expected_abis) is list and len(set(expected_abis))==len(expected_abis)
            and all(x in ABI for x in expected_abis),"reviewed ABI inventory required")
    archive,infos=review_archive(raw)
    try:
        libraries={}
        for i in infos:
            if not i.filename.startswith("lib/") or i.is_dir():continue
            m=MEMBER.fullmatch(i.filename)
            require(m is not None and m.group(1) in expected_abis,"unexpected native library path or ABI")
            libraries[i.filename]=review_elf(archive.read(i),m.group(1))
        require(sorted(set(v["abi"] for v in libraries.values()))==sorted(expected_abis),"native ABI inventory differs")
        return {"scope":"android_native_load_alignment_review","status":"load_alignment_passed" if libraries else "not_applicable_no_packaged_native_libraries",
                "native_library_count":len(libraries),"libraries":libraries,
                "runtime_page_size_compatibility_verified":False,"install_authorized":False}
    finally:
        archive.close()
