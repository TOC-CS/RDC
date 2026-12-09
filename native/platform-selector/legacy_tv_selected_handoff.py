"""Exact legacy Android TV packaging-only evidence projection."""
from release_readiness import read
from mobile_package_transport import require,sha,HEX
from mobile_tv_selected_handoff import validate
PACKAGE="org.tocministries.rdc.tvpackagelab"
def entry(raw,pin,payload):
    q=read(raw,pin)
    require(all(q.get(k) is False for k in ("native_tv_execution_verified","store_submission_qualified","private_key_persisted")),"private TV QA only")
    metrics=q.get("metrics");reports=q.get("reports")
    require(type(metrics) is dict and type(reports) is dict,"TV SDK evidence required")
    a=metrics.get("compact");r=reports.get("compact:android-tv-legacy-companion")
    require(type(a) is dict and type(r) is dict and type(payload) is bytes and type(a.get("apk_bytes")) is int and a["apk_bytes"]==len(payload) and a.get("apk_sha256")==sha(payload),"exact compact APK bytes required")
    require(r.get("archive_sha256")==a["apk_sha256"] and all(r.get(k) is True for k in ("sdk_signature_verified","alignment_verified")) and all(r.get(k) is False for k in ("device_install_verified","publisher_identity_verified","production_release_qualified","install_authorized")),"SDK QA review required")
    m,s,t,v=(r.get(k) for k in ("metadata","structure","signer","tv_package_metadata"))
    require(all(type(x) is dict for x in (m,s,t,v)),"TV SDK review details required")
    require(m.get("package")==PACKAGE and m.get("declared_target_api")==36 and m.get("minimum_api")==26 and m.get("target_api")==26 and m.get("native_abis")==[] and m.get("metadata_compatible") is True,"exact legacy API review required")
    require(s.get("arch")=="aarch64" and s.get("format")=="apk" and s.get("archive_bytes")==len(payload) and s.get("archive_sha256")==a["apk_sha256"] and s.get("native_abis")==[],"exact ARM64 observation required")
    signer=q.get("signer_certificate_sha256")
    require(type(signer) is str and HEX.fullmatch(signer) and t.get("signer_certificate_sha256")==signer and t.get("single_pinned_signer_observed") is True and t.get("schemes")==["v2"],"exact QA signing evidence required")
    require(v.get("profile")=="android-tv-legacy-companion" and all(v.get(k) is True for k in ("metadata_compatible","leanback_declared","touchscreen_optional","faketouch_optional")) and v.get("banner_dimensions")==[320,180] and v.get("tv_launcher")==PACKAGE+".PackageLab" and all(v.get(k) is False for k in ("native_tv_execution_verified","store_submission_qualified","production_release_qualified","install_authorized")),"exact legacy TV metadata required")
    return validate({"profile":"android-tv-legacy-companion","platform":"android-tv","arch":"arm64-v8a","variant":"development_tv_api26","format":"apk","name":"compact.apk","bytes":len(payload),"sha256":a["apk_sha256"],"receipt_sha256":pin})
