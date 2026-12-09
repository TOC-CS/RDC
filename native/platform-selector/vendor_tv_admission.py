"""Narrow vendor package preflight, not vendor SDK or signature validation."""
import re,tomllib,xml.etree.ElementTree as ET
from mobile_package_transport import review_archive,require,sha,HEX
from vendor_tv_stage import review_tizen_source,review_vega_stage
SIGS={"author-signature.xml","signature1.xml"}
DS="{http://www.w3.org/2000/09/xmldsig#}"

def review_wgt(raw,pin,source_pins,app_id,version):
    require(type(raw) is bytes and type(pin) is str and HEX.fullmatch(pin) and sha(raw)==pin,"independent WGT pin required")
    require(type(source_pins) is dict and not SIGS.intersection(source_pins),"independent unsigned payload pins required")
    archive,infos=review_archive(raw)
    try:
        require(all(not i.is_dir() for i in infos),"unexpected directory member in narrow QA widget")
        require({i.filename for i in infos}==set(source_pins)|SIGS,"exact WGT closure required")
        rows={i.filename:archive.read(i) for i in infos}
    finally:archive.close()
    source={k:rows[k] for k in source_pins}
    r=review_tizen_source(source,source_pins,app_id,version)
    for n in SIGS:
        x=rows[n]
        require(0<len(x)<=65536 and b"<!" not in x and b"\x00" not in x,"signature XML bound or declaration")
        try:root=ET.fromstring(x)
        except ET.ParseError as e:raise ValueError("malformed signature XML") from e
        require(root.tag==DS+"Signature" and len(root.findall(DS+"SignedInfo"))==1 and len(root.findall(DS+"SignatureValue"))==1 and bool((root.find(DS+"SignatureValue").text or "").strip()),"signature envelope missing")
    return {"scope":"wgt_structural_envelope_review_only","archive_sha256":pin,"payload_files":len(source),"signature_envelopes":sorted(SIGS),"app_id":r["app_id"],"version":r["version"],"publisher_signature_verified":False,"vendor_sdk_validation_verified":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}

def vega_preflight(rows,pins,package_id):
    review_vega_stage(rows,pins,package_id)
    q=tomllib.loads(rows["manifest.toml"].decode("utf-8"))
    missing=[]
    if "schema-version" not in q:missing.append("schema-version")
    else:require(type(q["schema-version"]) is int and q["schema-version"]==1,"unsupported manifest schema")
    os=q.get("os")
    if type(os) is not dict or "version" not in os:missing.append("os.version")
    else:
        v=os["version"]
        require(type(v) is dict and all(type(v.get(k)) is str and re.fullmatch(r"[0-9]{1,3}\.[0-9]{1,3}",v[k]) for k in ("min","target")),"invalid OS version range")
        require(tuple(map(int,v["min"].split(".")))<=tuple(map(int,v["target"].split("."))),"OS range inverted")
    if "components" not in q:missing.append("components")
    else:
        c=q["components"]
        require(type(c) is dict and type(c.get("interactive")) is list and 0<len(c["interactive"])<=16,"QA interactive component required")
        ids=set();main=0
        for i in c["interactive"]:
            require(type(i) is dict and type(i.get("id")) is str and i["id"].startswith(package_id+".") and len(i["id"])>len(package_id)+1 and i["id"] not in ids,"component identity differs")
            ids.add(i["id"])
            cats=i.get("categories",[])
            require(type(cats) is list and all(type(x) is str for x in cats),"component categories invalid")
            main+=int("com.amazon.category.main" in cats)
        require(main==1,"one main interactive component required")
    blockers=["missing:"+x for x in missing]
    if not any(n.startswith(("bin/","lib/","bundle/")) and len(rows[n])>0 for n in rows):blockers.append("runtime_payload_missing")
    blockers.append("vendor_schema_and_strict_abi_validation_required")
    return {"scope":"vega_source_preflight_only","package_id":package_id,"missing_required_sections":missing,"blockers":blockers,"ready_for_vendor_validation":len(blockers)==1,"vendor_package_built":False,"vendor_schema_verified":False,"strict_abi_verified":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}
