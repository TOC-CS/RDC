"""Project exact Fire OS QA routes from a separately pinned SDK receipt.

The API/ABI pairs are observed static admission cases, not a device
compatibility or Appstore release guarantee. No fallback or legacy exception.
"""
from release_readiness import read
from mobile_package_transport import require,sha,HEX
from mobile_tv_selected_handoff import validate,key

PAIRS=((25,"armv7"),(28,"armv7"))+tuple((i,"aarch64") for i in range(29,37))
ARCH={"armv7":"armeabi-v7a","aarch64":"arm64-v8a"}
PACKAGE="org.tocministries.rdc.firepackagelab"

def entries(raw,pin,payload):
    q=read(raw,pin)
    require(all(q.get(k) is False for k in ("native_fire_os_execution_verified","store_submission_qualified","private_key_persisted")),"private QA only")
    require(q.get("artifact")=="compact.apk" and type(q.get("artifact_bytes")) is int and type(payload) is bytes and len(payload)==q["artifact_bytes"] and sha(payload)==q.get("artifact_sha256"),"exact reviewed APK bytes required")
    signer=q.get("qa_signer_sha256")
    require(type(signer) is str and HEX.fullmatch(signer) and q.get("minimum_api")==22 and q.get("target_api")==36,"reviewed QA signer/API required")
    legacy=q.get("legacy_api22")
    require(type(legacy) is dict and legacy.get("status")=="held" and legacy.get("sdk_signature_verified") is True and legacy.get("rdc_modern_signature_gate_passed") is False,"legacy API22 hold required")
    reports=q.get("reports")
    require(type(reports) is list and len(reports)==len(PAIRS),"exact SDK review set required")
    seen=set();out=[]
    for row in reports:
        require(type(row) is dict and type(row.get("api")) is int and type(row.get("arch")) is str,"exact reviewed API/ABI required")
        pair=(row["api"],row["arch"])
        require(pair in PAIRS and pair not in seen,"unreviewed or duplicate SDK route")
        seen.add(pair);api,arch=pair;r=row.get("review")
        require(type(r) is dict and r.get("archive_sha256")==q["artifact_sha256"] and all(r.get(k) is True for k in ("sdk_signature_verified","alignment_verified")) and all(r.get(k) is False for k in ("device_install_verified","production_release_qualified","publisher_identity_verified","install_authorized")),"SDK receipt differs")
        m=r.get("metadata");sig=r.get("signer");a=r.get("structure");tv=r.get("tv_package_metadata")
        require(all(type(x) is dict for x in (m,sig,a,tv)),"SDK detail missing")
        require(m.get("minimum_api")==22 and m.get("declared_target_api")==36 and m.get("target_api")==api and m.get("native_abis")==[] and m.get("package")==PACKAGE and m.get("metadata_compatible") is True,"SDK package identity differs")
        schemes=sig.get("schemes")
        require(sig.get("signer_certificate_sha256")==signer and sig.get("single_pinned_signer_observed") is True and type(schemes) is list and any(x in ("v2","v3","v3.1") for x in schemes),"modern QA signature required")
        require(a.get("archive_bytes")==len(payload) and a.get("archive_sha256")==q["artifact_sha256"] and a.get("native_abis")==[] and a.get("arch")==arch and a.get("format")=="apk","APK structure evidence differs")
        require(tv.get("profile")=="fire-os-companion" and tv.get("metadata_compatible") is True and all(tv.get(k) is False for k in ("native_tv_execution_verified","install_authorized","production_release_qualified")),"TV profile evidence differs")
        out.append(validate({"profile":"fire-os-companion","platform":"fire-os","arch":ARCH[arch],"variant":f"development_api{api}","format":"apk","name":q["artifact"],"bytes":len(payload),"sha256":q["artifact_sha256"],"receipt_sha256":pin}))
    require(seen==set(PAIRS),"missing SDK route")
    return sorted(out,key=key)

def resolve(rows,api,arch):
    require(type(api) is int and type(arch) is str,"exact API and ABI required")
    req={"profile":"fire-os-companion","platform":"fire-os","arch":arch,"variant":f"development_api{api}"}
    matches=[r for r in rows if key(validate(r))==tuple(req[k] for k in ("profile","platform","arch","variant"))]
    require(len(matches)<=1,"ambiguous Fire OS route")
    return {"request":req,"status":"private_qa_only" if matches else "unqualified","production_download_available":False,"install_authorized":False}
