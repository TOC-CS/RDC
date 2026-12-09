"""Package-only TV handoff, grounded in the existing planning catalogue.

All inputs are from a separately authorized reviewer, not raw device or user
messages. This module checks consistency, not reviewer identity or permission
provenance. It never opens a URL or authorizes an installation.
"""
import hashlib
import hmac
import json
from pathlib import Path
import re
from urllib.parse import urlsplit

CATALOGUE=Path(__file__).resolve().parent/"plans/unified-device-packaging-v1/installer-coverage-inventory.json"
DIRECT=frozenset(("fire-os-companion","android-tv-legacy-companion"))
HEX=re.compile(r"[0-9a-f]{64}")
IDENT=re.compile(r"[A-Za-z0-9_]+(?:\.[A-Za-z0-9_]+)+")
VERSION=re.compile(r"[A-Za-z0-9][A-Za-z0-9.+_-]{0,63}")
TARGET_VALUE=re.compile(r"[A-Za-z0-9][A-Za-z0-9 ._+-]{0,127}")
HOST=re.compile(r"(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,63}")
PATH=re.compile(r"/(?:[A-Za-z0-9_-][A-Za-z0-9._-]*/)*[A-Za-z0-9_-][A-Za-z0-9._-]*\.apk")
REQUIRED=frozenset(("approved","https_url","sha256","bytes","signer_sha256","package_id","version","target","model","os","abi"))

def require(condition,message):
    if not condition:raise ValueError(message)

def matches(pattern,value):
    return type(value) is str and pattern.fullmatch(value) is not None

def row_for(profile):
    require(type(profile) is str,"invalid TV profile")
    catalogue=json.loads(CATALOGUE.read_text(encoding="utf-8"))
    rows=[r for r in catalogue["device_profiles"] if r["family_id"]=="DEV-03" and r["profile_id"]==profile]
    require(len(rows)==1,"unknown or ambiguous TV delivery profile")
    row=rows[0]
    require(row["release_qualified"] is False and row["install_authorized"] is False,"catalogue release state requires reviewed integration")
    return row

def plan_delivery(profile,*,direct_release=None,developer_test=False,release_pin=None,
                  observed_platform_permission=False,owner_approved=False,
                  target_model=None,target_os=None,target_abi=None):
    row=row_for(profile)
    require(type(developer_test) is bool and type(observed_platform_permission) is bool and type(owner_approved) is bool,
            "explicit boolean observations required")
    disposition=row["disposition"]
    route={"adapter_only":"controller_or_bridge_package_only","restricted":"restricted_pending_platform_review","dev_test_only":"developer_review_only"}.get(disposition)
    if disposition=="companion_setup_required":
        require(profile in DIRECT|{"android-tv-play-companion","vega-tv-companion","samsung-tizen-companion","lg-webos-companion","apple-tv-companion"},"unreviewed companion")
        route="approved_direct_apk_pending" if profile=="android-tv-legacy-companion" else "official_store"
    require(route is not None,"unreviewed disposition")
    require(not developer_test or disposition=="dev_test_only","separate developer-test profile required")
    result={"profile":profile,"route":route,"direct_download_enabled":False,
            "requires_user_confirmation":True,"install_authorized":False,
            "production_download_available":False,"full_catalog_download":False}
    if direct_release is None:
        require(release_pin is None,"release pin without manifest")
        return result
    require(profile in DIRECT and disposition=="companion_setup_required" and "apk" in row["package_formats"] and not developer_test,
            "direct APK route forbidden for this profile")
    require(type(direct_release) is dict and set(direct_release)==REQUIRED,"exact reviewed release manifest required")
    r=direct_release
    require(r["approved"] is True and r["target"]==profile,"release approval or profile differs")
    require(matches(HEX,release_pin) and observed_platform_permission is True and owner_approved is True,
            "independent manifest pin and explicit permission observations required")
    for key,observed in (("model",target_model),("os",target_os),("abi",target_abi)):
        require(matches(TARGET_VALUE,r[key]) and type(observed) is str and r[key]==observed,"observed target differs")
    require(r["abi"] in ("arm64-v8a","armeabi-v7a","x86","x86_64","abi-independent"),"unreviewed APK ABI")
    require(matches(HEX,r["sha256"]) and matches(HEX,r["signer_sha256"]),"exact artifact and signer pins required")
    require(type(r["bytes"]) is int and 1024<=r["bytes"]<=512*1024*1024,"bounded artifact size required")
    require(matches(IDENT,r["package_id"]) and matches(VERSION,r["version"]),"invalid package identity or version")
    url=r["https_url"]
    require(type(url) is str and 0<len(url)<=2048 and url.isascii() and all(33<=ord(c)<=126 for c in url),"invalid URL bytes")
    try:
        u=urlsplit(url)
        require(u.scheme=="https" and matches(HOST,u.hostname) and u.netloc==u.hostname and u.port is None
                and not u.query and not u.fragment and matches(PATH,u.path) and url=="https://"+u.hostname+u.path,
                "canonical HTTPS artifact URL required")
    except (ValueError,TypeError) as exc:raise ValueError("invalid reviewed artifact URL") from exc
    manifest=json.dumps(r,sort_keys=True,separators=(",",":"),ensure_ascii=True).encode()
    require(hmac.compare_digest(hashlib.sha256(manifest).hexdigest(),release_pin),"reviewed manifest pin differs")
    result.update(route="direct_https_downloader",direct_download_enabled=True,
                  artifact={k:r[k] for k in sorted(REQUIRED-{"approved","target"})},
                  release_manifest_sha256=release_pin)
    return result
