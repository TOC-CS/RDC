"""Private package review projection; no network, release or installation authority."""
import android_build5
import json
import re
from mobile_package_transport import sha,require,HEX,MAX_ARCHIVE

ABIS={"arm64-v8a","armeabi-v7a","x86_64","x86"}
FIELDS={"profile","platform","arch","variant","format","name","bytes","sha256","receipt_sha256"}
MAX_MANIFEST=65536
NAME=re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,127}")
EXT={"ipk":".ipk","tvos_qa_zip":".zip","ipa":".ipa","apks":".apks","apk":".apk","aab":".aab"}

def canonical(x):return json.dumps(x,sort_keys=True,separators=(",",":"),ensure_ascii=True).encode()
def load(raw,pin):
    require(type(raw) is bytes and 0<len(raw)<=MAX_MANIFEST and type(pin) is str and HEX.fullmatch(pin) and sha(raw)==pin,"independent manifest pin differs")
    def unique(pairs):
        obj={}
        for k,v in pairs:
            require(k not in obj,"duplicate JSON key")
            obj[k]=v
        return obj
    try:q=json.loads(raw,object_pairs_hook=unique)
    except (ValueError,UnicodeError,RecursionError) as exc:raise ValueError("invalid review manifest") from exc
    require(type(q) is dict and canonical(q)==raw,"canonical manifest required")
    return q

def key(r):return tuple(r[k] for k in ("profile","platform","arch","variant"))
def validate(r):
    require(type(r) is dict and set(r)==FIELDS,"exact QA artifact record required")
    require(all(type(r[k]) is str for k in FIELDS-{"bytes"}),"invalid QA artifact fields")
    p,platform,arch,v=key(r);f=r["format"]
    allowed=(
      (p=="lg-webos-dev-test" and platform=="webos" and arch=="all" and v=="development" and f=="ipk")
      or (p=="apple-tv-companion" and platform=="tvos" and arch=="arm64" and v in ("device","simulator") and f=="tvos_qa_zip")
      or (p=="mobile-existing-companion" and platform in ("ios","ipados") and arch=="arm64" and v=="device" and f=="ipa")
      or (p=="mobile-existing-companion" and platform=="android" and f=="apk" and (arch,v) in (("arm64-v8a","development_mobile_api26"),("armeabi-v7a","development_mobile_api28"),("x86_64","development_mobile_api36")))
      or (v.startswith("build5_") and android_build5.reviewed_entry(r))
      or (p=="android-tv-play-companion" and platform=="android-tv" and arch=="multi" and v=="store_submission" and f=="aab")
      or (p=="android-tv-play-companion" and platform=="android-tv" and arch in ABIS and v=="selected_splits_api36" and f=="apks")
      or (p=="fire-os-companion" and platform=="fire-os" and f=="apk" and
          ((arch=="armeabi-v7a" and v in ("development_api25","development_api28"))
           or (arch=="arm64-v8a" and v in tuple(f"development_api{i}" for i in range(29,37)))))
      or (p=="android-tv-legacy-companion" and platform=="android-tv" and arch=="arm64-v8a" and v in ("extract_compressed_api36","map_stored_api36","development_tv_api26") and f=="apk")
    )
    require(allowed,"unreviewed QA route")
    require(NAME.fullmatch(r["name"]) and r["name"].endswith(EXT[f]) and ".." not in r["name"],"unsafe artifact name")
    require(type(r["bytes"]) is int and 0<r["bytes"]<=MAX_ARCHIVE,"artifact size bound")
    require(HEX.fullmatch(r["sha256"]) and HEX.fullmatch(r["receipt_sha256"]),"artifact and receipt pins required")
    return r

def project(raw,pin,*,profile,platform,arch,variant):
    q=load(raw,pin)
    require(set(q)=={"schema","scope","entries"} and type(q["schema"]) is int and q["schema"]==1 and q["scope"]=="private_mobile_tv_qa_catalogue","invalid central QA catalogue")
    require(type(q["entries"]) is list and 0<len(q["entries"])<=32,"QA catalogue bound")
    entries=[validate(r) for r in q["entries"]];keys=[key(r) for r in entries]
    require(len(set(keys))==len(keys),"ambiguous QA target")
    selected=[r for r in entries if key(r)==(profile,platform,arch,variant)]
    require(len(selected)==1,"no exact QA target")
    return canonical({"schema":1,"scope":"single_private_development_artifact_review","artifact":selected[0],
                      "full_catalog_download":False,"production_release_qualified":False,"install_authorized":False})

def verify_selected(raw,pin,payload,*,profile,platform,arch,variant):
    q=load(raw,pin)
    require(set(q)=={"schema","scope","artifact","full_catalog_download","production_release_qualified","install_authorized"}
            and type(q["schema"]) is int and q["schema"]==1 and q["scope"]=="single_private_development_artifact_review"
            and all(q[k] is False for k in ("full_catalog_download","production_release_qualified","install_authorized")),"invalid selected QA manifest")
    r=validate(q["artifact"])
    require(key(r)==(profile,platform,arch,variant),"selected QA target differs")
    require(type(payload) is bytes and len(payload)==r["bytes"] and sha(payload)==r["sha256"],"selected artifact bytes differ")
    return {"scope":"selected_qa_artifact_bytes_verified","artifact_count":1,"artifact_sha256":r["sha256"],
            "artifact_bytes":r["bytes"],"full_catalog_download":False,"publisher_identity_verified":False,
            "production_release_qualified":False,"install_authorized":False}
