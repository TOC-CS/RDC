"""Conservative native APK extraction gate over pinned SDK xmltree output.

An absent manifest declaration is held rather than guessing the build-tool
default. Static policy only; no device extraction, mapping or install claim.
"""
import re
import zipfile
from mobile_package_transport import review_archive, require

ATTRIBUTE=re.compile(r"A: http://schemas\.android\.com/apk/res/android:extractNativeLibs\(0x010104ea\)=(true|false)")
ELEMENT=re.compile(r"E: ([^\s]+)(?: \(line=\d+\))?")
MAX_TREE=1024*1024

def parse_extraction(text):
    require(type(text) is str and 0<len(text)<=MAX_TREE and "\x00" not in text,"bounded SDK xmltree required")
    roots=[];applications=[];stack=[];attrs=[];child_seen=False
    for raw in text.splitlines():
        if not raw.strip():continue
        require("\t" not in raw,"ambiguous SDK xmltree indentation")
        indent=len(raw)-len(raw.lstrip(" "))
        line=raw.strip()
        if line.startswith("N: "):continue
        if line.startswith("E: "):
            m=ELEMENT.fullmatch(line)
            require(m is not None,"malformed SDK xmltree element")
            while stack and stack[-1][0]>=indent:stack.pop()
            name=m.group(1)
            if not stack:roots.append(name)
            if name=="application" and len(stack)==1 and stack[0][1]=="manifest":
                applications.append(indent)
            stack.append((indent,name))
        elif line.startswith("A: "):
            require(bool(stack) and indent>stack[-1][0],"orphan SDK attribute")
            if len(stack)==2 and stack[0][1]=="manifest" and stack[-1][1]=="application" and "extractNativeLibs" in line.split("=",1)[0]:
                m=ATTRIBUTE.fullmatch(line)
                require(m is not None,"unrecognized extraction declaration")
                attrs.append(m.group(1)=="true")
        else:raise ValueError("unrecognized SDK xmltree output")
    require(roots==["manifest"] and len(applications)==1 and len(attrs)<=1,"ambiguous application extraction policy")
    return attrs[0] if attrs else None

def review_extraction(text,raw,expected_members):
    policy=parse_extraction(text)
    require(type(expected_members) is list and len(set(expected_members))==len(expected_members)
            and all(type(n) is str for n in expected_members),"exact native inventory required")
    archive,infos=review_archive(raw)
    try:
        members={i.filename:i for i in infos if i.filename.startswith("lib/") and not i.is_dir()}
        require(sorted(members)==sorted(expected_members),"native extraction inventory differs")
        stored=0;compressed=0;expanded=0;packed=0
        for i in members.values():
            require(i.compress_type in (zipfile.ZIP_STORED,zipfile.ZIP_DEFLATED),"unsupported native compression")
            if i.compress_type==zipfile.ZIP_STORED:stored+=1
            else:compressed+=1
            expanded+=i.file_size;packed+=i.compress_size
        if not members:status="not_applicable_no_packaged_native_libraries";extra=0
        elif policy is None:status="held_missing_explicit_extraction_policy";extra=None
        elif policy is True:status="explicit_extraction_candidate";extra=expanded
        else:
            require(compressed==0,"direct-mapped native library must be uncompressed")
            status="explicit_direct_mapping_candidate";extra=0
        return {"scope":"android_native_extraction_static_policy","status":status,
                "manifest_extract_native_libs":policy,"stored_library_count":stored,
                "deflated_library_count":compressed,"native_expanded_bytes":expanded,
                "native_packed_bytes":packed,"potential_extracted_library_bytes":extra,
                "runtime_extraction_verified":False,"install_authorized":False}
    finally:archive.close()
