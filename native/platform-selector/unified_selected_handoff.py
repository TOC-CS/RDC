"""Unified private QA package selection boundary, not a transport or installer.

Preserve the existing exact selected-manifest schemas. Only the central side
needs the two catalogue inputs; endpoints receive one selected manifest and
its file closure. Independent pins must come from a trusted review channel.
No claim of publisher identity, compatibility, runtime or release authority.
"""
import re
import desktop_selected_handoff as desktop
import mobile_tv_selected_handoff as mobile
from mobile_package_transport import require,sha,HEX

ROUTES={"desktop":("target","variant"),"mobile_tv":("profile","platform","arch","variant")}
TOKEN=re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,127}")

def request_key(request):
    require(type(request) is dict and type(request.get("kind")) is str and request["kind"] in ROUTES,"explicit package route required")
    fields=ROUTES[request["kind"]]
    require(set(request)=={"kind",*fields} and all(type(request[k]) is str and TOKEN.fullmatch(request[k]) for k in fields),"exact package target fields required")
    return sha(mobile.canonical(request))

def _target(request):
    request_key(request)
    return {k:request[k] for k in ROUTES[request["kind"]]}

def select(request,catalogues,pins):
    target=_target(request)
    require(type(catalogues) is dict and type(pins) is dict and set(catalogues)==set(pins)==set(ROUTES),"both independent central catalogue references required")
    require(all(type(pins[k]) is str and HEX.fullmatch(pins[k]) for k in ROUTES),"independent catalogue pins required")
    kind=request["kind"]
    # Both catalogue byte pins are checked, but only the requested schema is
    # interpreted. The nonselected catalogue is never included in the result.
    for k in ROUTES:
        require(type(catalogues[k]) is bytes and 0<len(catalogues[k])<=mobile.MAX_MANIFEST and sha(catalogues[k])==pins[k],"central catalogue bytes differ")
    implementation=desktop if kind=="desktop" else mobile
    return implementation.project(catalogues[kind],pins[kind],**target)

def verify(request,manifest,pin,payloads):
    target=_target(request)
    require(type(payloads) is dict,"exact named payload closure required")
    if request["kind"]=="desktop":
        r=desktop.verify_selected(manifest,pin,payloads,**target)
        count=r["file_count"];size=r["payload_bytes"]
    else:
        q=mobile.load(manifest,pin)
        require(type(q.get("artifact")) is dict and type(q["artifact"].get("name")) is str,"selected mobile artifact required")
        name=q["artifact"]["name"]
        require(set(payloads)=={name},"mobile payload closure differs")
        r=mobile.verify_selected(manifest,pin,payloads[name],**target)
        count=r["artifact_count"];size=r["artifact_bytes"]
    return {"scope":"unified_private_qa_selected_bytes_verified","request":dict(request),
            "request_sha256":request_key(request),"selected_manifest_sha256":pin,
            "file_count":count,"payload_bytes":size,"full_catalog_download":False,
            "publisher_identity_verified":False,"native_install_verified":False,
            "production_release_qualified":False,"install_authorized":False}
