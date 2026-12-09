"""Conservative package-input gates for vendor TV toolchains, not packagers.

Inputs are independently reviewed regular file bytes, not untrusted paths.
Only a narrow QA staging profile is supported. Vendor signatures, SDK manifest
schema, ABI checks, actual packaging, runtime and release remain external.
"""
import re
import tomllib
import xml.etree.ElementTree as ET
from mobile_package_transport import names_ok,require,sha,HEX,MAX_FILE,MAX_EXPANDED,MAX_MEMBERS

W="{http://www.w3.org/ns/widgets}"
T="{http://tizen.org/ns/widgets}"
VERSION=re.compile(r"(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,4})")
APP=re.compile(r"[A-Za-z0-9]{10}\.[A-Za-z][A-Za-z0-9-]{2,49}")
VEGA_ID=re.compile(r"[A-Za-z][A-Za-z0-9_]*(?:\.[A-Za-z][A-Za-z0-9_]*)+")
LOCAL=re.compile(r"[A-Za-z0-9_-][A-Za-z0-9_.-]*(?:/[A-Za-z0-9_-][A-Za-z0-9_.-]*)*")
LIB=re.compile(r"[A-Za-z0-9_.+-]+\.so(?:\.[A-Za-z0-9_.+-]+)?")

def check(rows,pins):
    require(type(rows) is dict and type(pins) is dict and 0<len(rows)<=MAX_MEMBERS and rows.keys()==pins.keys(),"exact independently reviewed vendor inventory required")
    require(all(type(n) is str and LOCAL.fullmatch(n) and type(v) is bytes and len(v)<=MAX_FILE for n,v in rows.items()),"invalid vendor source member")
    names_ok(rows)
    require(sum(map(len,rows.values()))<=MAX_EXPANDED,"vendor stage size bound")
    require(all(type(pins[n]) is str and HEX.fullmatch(pins[n]) and sha(v)==pins[n] for n,v in rows.items()),"vendor source digest differs")

def result(rows,scope):
    return {"scope":scope,"member_count":len(rows),"logical_bytes":sum(map(len,rows.values())),
            "members":{n:{"bytes":len(v),"sha256":sha(v)} for n,v in sorted(rows.items())},
            "vendor_package_built":False,"vendor_schema_verified":False,"publisher_signature_verified":False,
            "native_install_verified":False,"production_release_qualified":False,"install_authorized":False}

def review_tizen_source(rows,pins,app_id,version):
    check(rows,pins)
    require(type(app_id) is str and APP.fullmatch(app_id) and type(version) is str and VERSION.fullmatch(version),"reviewed TV app identity and version required")
    a,b,c=map(int,version.split("."))
    require(a<=255 and b<=255 and c<=65535,"Tizen version outside bounds")
    require("config.xml" in rows and 0<len(rows["config.xml"])<=65536,"bounded Tizen config required")
    for n in rows:
        require(n=="config.xml" or n.endswith((".html",".css",".js",".png",".jpg",".jpeg",".svg")),"unexpected Tizen QA source member")
    raw=rows["config.xml"]
    require(b"<!" not in raw and b"\x00" not in raw,"Tizen configuration declaration refused")
    try:root=ET.fromstring(raw)
    except ET.ParseError as exc:raise ValueError("invalid Tizen configuration") from exc
    require(root.tag==W+"widget" and root.get("version")==version and root.get("viewmodes")=="maximized"
            and root.get("id","").startswith("https://"),"Tizen widget metadata differs")
    allowed={T+"application",T+"profile",W+"content",W+"icon",W+"name",W+"feature",T+"setting"}
    require(all(e.tag in allowed and not len(e) for e in root),"unreviewed Tizen QA permissions or configuration")
    def one(tag):
        matches=root.findall(tag);require(len(matches)==1,"missing or ambiguous Tizen configuration")
        return matches[0]
    app=one(T+"application");profile=one(T+"profile")
    require(app.get("id")==app_id and app.get("package")==app_id.split(".")[0] and
            re.fullmatch(r"[0-9]{1,2}\.[0-9]{1,2}",app.get("required_version","")) and profile.attrib=={"name":"tv-samsung"},
            "Tizen TV identity/profile differs")
    for tag,ext in ((W+"content",".html"),(W+"icon",".png")):
        path=one(tag).get("src")
        require(type(path) is str and path in rows and path.endswith(ext),"missing reviewed Tizen entrypoint or icon")
    require(bool((one(W+"name").text or "").strip()),"missing application title")
    out=result(rows,"tizen_tv_unsigned_qa_source_review")
    out.update(profile="tv-samsung",app_id=app_id,version=version,minimum_tizen=app.get("required_version"),signing_required=True)
    return out

def review_vega_stage(rows,pins,package_id):
    check(rows,pins)
    require(type(package_id) is str and VEGA_ID.fullmatch(package_id),"reviewed Vega identity required")
    require("manifest.toml" in rows and 0<len(rows["manifest.toml"])<=65536,"bounded Vega manifest required")
    try:manifest=tomllib.loads(rows["manifest.toml"].decode("utf-8"))
    except (ValueError,UnicodeError) as exc:raise ValueError("invalid Vega manifest") from exc
    pkg=manifest.get("package")
    require(type(pkg) is dict and pkg.get("id")==package_id and type(pkg.get("title")) is str and bool(pkg["title"].strip()),"Vega package identity differs")
    libraries=set()
    for n in rows:
        if n=="manifest.toml":continue
        parts=n.split("/")
        if parts[0]=="shared":
            require(len(parts)>=3 and parts[1] in ("lib","assets"),"unexpected Vega shared member")
            parts=parts[1:]
        top=parts[0];leaf=parts[-1]
        require(len(parts)>=2 and top in ("lib","bin","assets","bundle","config"),"unreviewed Vega package root")
        if top=="lib":
            require(len(parts)==2 and LIB.fullmatch(leaf) and not leaf.endswith(".debug")
                    and leaf.casefold() not in libraries,"filtered or colliding Vega library")
            libraries.add(leaf.casefold())
        elif top=="bin":
            require(not leaf.endswith((".debug",".a",".dylib",".lib",".dll")),"filtered Vega binary member")
        elif top=="assets":require(leaf!="asset-index.bin","generated Vega asset index refused")
        elif top=="bundle":require(not leaf.endswith(".bundle.map"),"Vega source map refused")
    out=result(rows,"vega_pre_vendor_stage_content_review")
    out.update(package_id=package_id,strict_abi_verified=False,manifest_validation_required=True)
    return out
