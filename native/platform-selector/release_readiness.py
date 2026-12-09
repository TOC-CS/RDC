"""Central evidence-bound QA readiness inventory; never a release catalogue."""
import json,re
from mobile_package_transport import sha,require,HEX
from unified_selected_handoff import request_key

MAX_RECEIPT=1024*1024
def read(raw,pin):
    require(type(raw) is bytes and 0<len(raw)<=MAX_RECEIPT and type(pin) is str and HEX.fullmatch(pin) and sha(raw)==pin,"independent receipt pin differs")
    def unique(pairs):
        q={}
        for k,v in pairs:
            require(k not in q,"duplicate receipt field");q[k]=v
        return q
    try:q=json.loads(raw,object_pairs_hook=unique)
    except (ValueError,UnicodeError,RecursionError) as e:raise ValueError("invalid receipt") from e
    require(type(q) is dict and q.get("production_release_qualified") is False and q.get("install_authorized") is False,"QA receipt only")
    return q

def review_vega_build(q):
    require(set(q)=={"scope","sdk_version","architecture","artifact_sha256","artifact_bytes","strict_validation_passed","bundle_entries","publisher_signature_verified","native_install_verified","production_release_qualified","install_authorized"},"exact Vega QA evidence fields required")
    require(q["scope"]=="vega_unsigned_vendor_template_qa" and q["architecture"]=="aarch64","unsigned ARM64 Vega QA scope required")
    require(type(q["sdk_version"]) is str and re.fullmatch(r"[0-9]{1,4}\.[0-9]{1,4}\.[0-9]{1,8}",q["sdk_version"]),"Vega SDK version required")
    require(type(q["artifact_sha256"]) is str and HEX.fullmatch(q["artifact_sha256"]) and type(q["artifact_bytes"]) is int and 0<q["artifact_bytes"]<=256*1024*1024,"Vega artifact pin and size required")
    require(q["strict_validation_passed"] is True and q["bundle_entries"]==["bundle/index.bundle","bundle/index.hermes.bundle"],"complete vendor-validated Vega QA bundle required")
    require(all(q[k] is False for k in ("publisher_signature_verified","native_install_verified","production_release_qualified","install_authorized")),"Vega QA authority claims forbidden")
    return {"status":"unsigned_qa_build","sdk_version":q["sdk_version"],"architecture":q["architecture"],"artifact_sha256":q["artifact_sha256"],"artifact_bytes":q["artifact_bytes"],"strict_validation_passed":True,"bundle_entries":list(q["bundle_entries"]),"production_release_qualified":False,"install_authorized":False}

def review_tizen_build(q):
    require(type(q) is dict and set(q)=={"scope","cli_version","profile","app_id","version","build_exit","files","source_bytes_identical","vendor_package_built","publisher_signature_verified","native_install_verified","production_release_qualified","install_authorized"},"exact Tizen QA evidence fields required")
    require(q["scope"]=="tizen_unsigned_vendor_web_build_qa" and q["profile"]=="tv-samsung","unsigned Samsung TV QA scope required")
    require(type(q["cli_version"]) is str and re.fullmatch(r"[0-9]{1,4}\.[0-9]{1,4}\.[0-9]{1,8}",q["cli_version"]),"Tizen CLI version required")
    require(type(q["app_id"]) is str and re.fullmatch(r"[A-Za-z0-9]{10}\.[A-Za-z][A-Za-z0-9-]{2,49}",q["app_id"]) and type(q["version"]) is str and re.fullmatch(r"[0-9]{1,3}\.[0-9]{1,3}\.[0-9]{1,5}",q["version"]),"reviewed Tizen identity required")
    require(type(q["build_exit"]) is int and q["build_exit"]==0 and q["source_bytes_identical"] is True,"successful matching web build required")
    files=q["files"]
    require(type(files) is dict and set(files)=={"app.js","config.xml","icon.png","index.html","style.css"},"exact Tizen QA build closure required")
    for v in files.values():
        require(type(v) is dict and set(v)=={"bytes","sha256"} and type(v["bytes"]) is int and 0<v["bytes"]<=MAX_RECEIPT and type(v["sha256"]) is str and HEX.fullmatch(v["sha256"]),"Tizen file size and pin required")
    require(all(q[k] is False for k in ("vendor_package_built","publisher_signature_verified","native_install_verified","production_release_qualified","install_authorized")),"Tizen QA authority claims forbidden")
    return {"status":"unsigned_web_build","cli_version":q["cli_version"],"profile":q["profile"],"app_id":q["app_id"],"version":q["version"],"files":{k:dict(v) for k,v in files.items()},"vendor_package_built":False,"production_release_qualified":False,"install_authorized":False}

def review(raw,pins):
    require(type(raw) is dict and type(pins) is dict and set(raw)==set(pins) and {"selected","vendor"}<=set(raw)<={"selected","vendor","vega_build","tizen_build"},"exact receipt set required")
    u=read(raw["selected"],pins["selected"]);s=read(raw["vendor"],pins["vendor"])
    require(type(u.get("results")) is list and 0<len(u["results"])<=128,"bounded selected routes")
    rows={}
    for x in u["results"]:
        require(type(x) is dict and x.get("manifest_identical") is True and type(x.get("manifest_bytes")) is int and 0<x["manifest_bytes"]<=65536,"selected manifest evidence required")
        req=x.get("request");key=request_key(req);v=x.get("verified")
        require(key not in rows and type(v) is dict and v.get("scope")=="unified_private_qa_selected_bytes_verified" and v.get("request")==req and v.get("request_sha256")==key,"selected route evidence differs")
        require(all(v.get(k) is False for k in ("full_catalog_download","native_install_verified","publisher_identity_verified","production_release_qualified","install_authorized")),"unexpected authority claim")
        pin=v.get("selected_manifest_sha256");n=v.get("file_count");size=v.get("payload_bytes")
        require(type(pin) is str and HEX.fullmatch(pin) and type(n) is int and 1<=n<=16 and type(size) is int and 0<size<=256*1024*1024,"selected closure evidence")
        rows[key]={"request":dict(req),"manifest_sha256":pin,"payload_bytes":size,"file_count":n,"status":"private_qa_only"}
    require(s.get("vendor_wgt_built") is False and s.get("vendor_vpkg_built") is False and type(s.get("reports")) is dict and set(s["reports"])=={"tizen","vega"},"source-only vendor receipt required")
    sources={}
    for k,v in s["reports"].items():
        require(type(v) is dict and v.get("source_archive")==f"RDC-{k}-SOURCE-ONLY-NOT-INSTALLABLE.zip" and all(v.get(f) is False for f in ("vendor_package_built","native_install_verified","production_release_qualified","install_authorized")),"vendor source is not a package")
        pin=v.get("source_archive_sha256");n=v.get("source_archive_bytes")
        require(type(pin) is str and HEX.fullmatch(pin) and type(n) is int and 0<n<=MAX_RECEIPT,"source archive evidence")
        sources[k]={"status":"source_only","source_archive_sha256":pin,"source_archive_bytes":n,"native_package_available":False}
    builds={"vega":review_vega_build(read(raw["vega_build"],pins["vega_build"]))} if "vega_build" in raw else {}
    if "tizen_build" in raw:builds["tizen"]=review_tizen_build(read(raw["tizen_build"],pins["tizen_build"]))
    return {"scope":"central_private_qa_readiness_inventory","receipt_pins":dict(pins),"selected_qa_routes":len(rows),"routes":rows,"source_only":sources,"vendor_build_qa":builds,"production_qualified_routes":0,"production_download_available":False,"install_authorized":False}

def resolve(inventory,request):
    key=request_key(request)
    require(type(inventory) is dict and inventory.get("scope")=="central_private_qa_readiness_inventory" and type(inventory.get("routes")) is dict,"reviewed central inventory required")
    row=inventory["routes"].get(key)
    return {"request":dict(request),"status":"private_qa_only" if type(row) is dict and row.get("request")==request and row.get("status")=="private_qa_only" else "unqualified","production_download_available":False,"install_authorized":False}
