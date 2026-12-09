"""Exact Android phone QA artifact selection from independently pinned SDK observations."""
from release_readiness import read
from mobile_package_transport import require,sha,HEX
from mobile_tv_selected_handoff import validate
PAIRS=(("aarch64","arm64-v8a",26,"v2"),("armv7","armeabi-v7a",28,"v3"),("x86_64","x86_64",36,"v3"))
def entries(raw,pin,payload):
    q=read(raw,pin)
    require(q.get("private_key_persisted") is False,"disposable QA signing only")
    require(type(payload) is bytes and type(q.get("apk_bytes")) is int and q["apk_bytes"]==len(payload) and q.get("apk_sha256")==sha(payload),"exact reviewed phone APK required")
    signer=q.get("certificate_pin");require(type(signer) is str and HEX.fullmatch(signer),"independent QA signer pin required")
    reports=q.get("reports");require(type(reports) is dict and set(reports)=={a for a,_,_,_ in PAIRS},"exact SDK observation set required")
    out=[]
    for arch,abi,api,scheme in PAIRS:
        r=reports[arch]
        require(type(r) is dict and r.get("archive_sha256")==q["apk_sha256"] and all(r.get(k) is True for k in ("sdk_signature_verified","alignment_verified")) and all(r.get(k) is False for k in ("device_install_verified","publisher_identity_verified","production_release_qualified","install_authorized")),"exact SDK QA evidence required")
        m,s,t=(r.get(k) for k in ("metadata","structure","signer"))
        require(all(type(x) is dict for x in (m,s,t)),"SDK evidence details required")
        require(m.get("package")=="org.tocministries.rdc.mobilelab" and m.get("minimum_api")==26 and m.get("declared_target_api")==36 and m.get("target_api")==api and m.get("native_abis")==[] and m.get("metadata_compatible") is True and m.get("release_version_present") is False and "version_code" in m and m["version_code"] is None and m.get("install_authorized") is False,"exact mobile lab metadata required")
        require(s.get("arch")==arch and s.get("format")=="apk" and s.get("archive_bytes")==len(payload) and s.get("archive_sha256")==q["apk_sha256"] and s.get("native_abis")==[] and all(s.get(k) is False for k in ("repack_required","store_split_required","install_authorized","production_release_qualified")),"exact APK structure observation required")
        require(t.get("signer_certificate_sha256")==signer and t.get("single_pinned_signer_observed") is True and t.get("schemes")==[scheme],"reviewed signature scheme required")
        out.append(validate({"profile":"mobile-existing-companion","platform":"android","arch":abi,"variant":f"development_mobile_api{api}","format":"apk","name":"MobileLab.apk","bytes":len(payload),"sha256":q["apk_sha256"],"receipt_sha256":pin}))
    return out
