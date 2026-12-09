"""Exact private desktop QA file closure, not release or install authorization."""
from mobile_tv_selected_handoff import canonical,load,NAME
from mobile_package_transport import require,sha,HEX,MAX_ARCHIVE

RULES={("windows-x64","compact_v2_qa"):{"runtime":".zip","descriptor":".json","signature":".sig","review_key":".bin","verifier_kit":".zip"},
       **{(t,"offline_qa"):{"intake_kit":".zip"} for t in ("macos-arm64","macos-x64","linux-x64")}}

def check(r):
    require(type(r) is dict and set(r)=={"target","variant","receipt_sha256","files"},"exact desktop record required")
    require(all(type(r[k]) is str for k in ("target","variant","receipt_sha256")) and HEX.fullmatch(r["receipt_sha256"]),"reviewed desktop identity required")
    rule=RULES.get((r["target"],r["variant"]))
    require(rule is not None and type(r["files"]) is list and len(r["files"])==len(rule),"unreviewed desktop closure")
    seen=set();roles=set()
    for f in r["files"]:
        require(type(f) is dict and set(f)=={"role","name","bytes","sha256"},"exact file record required")
        role,n=f["role"],f["name"]
        require(type(role) is str and role in rule and role not in roles,"unexpected desktop file role")
        require(type(n) is str and NAME.fullmatch(n) and ".." not in n and n.endswith(rule[role]) and n.casefold() not in seen,"unsafe or duplicate desktop filename")
        require(type(f["bytes"]) is int and 0<f["bytes"]<=MAX_ARCHIVE and type(f["sha256"]) is str and HEX.fullmatch(f["sha256"]),"invalid desktop file pin")
        if role=="signature":require(f["bytes"]==64,"detached signature length")
        if role=="review_key":require(f["bytes"]==32,"review key length")
        seen.add(n.casefold());roles.add(role)
    require(roles==set(rule) and sum(f["bytes"] for f in r["files"])<=MAX_ARCHIVE,"desktop closure size or roles differ")
    return r

def project(raw,pin,*,target,variant):
    q=load(raw,pin)
    require(set(q)=={"schema","scope","entries"} and type(q["schema"]) is int and q["schema"]==1 and q["scope"]=="private_desktop_qa_catalogue","desktop catalogue schema differs")
    require(type(q["entries"]) is list and 0<len(q["entries"])<=16,"desktop catalogue bound")
    rows=[check(r) for r in q["entries"]]
    keys=[(r["target"],r["variant"]) for r in rows]
    require(len(keys)==len(set(keys)),"ambiguous desktop target")
    selected=[r for r in rows if (r["target"],r["variant"])==(target,variant)]
    require(len(selected)==1,"no exact desktop target")
    return canonical({"schema":1,"scope":"single_desktop_qa_file_closure","selected":selected[0],
                      "full_catalog_download":False,"production_release_qualified":False,"install_authorized":False})

def verify_selected(raw,pin,payloads,*,target,variant):
    q=load(raw,pin)
    require(set(q)=={"schema","scope","selected","full_catalog_download","production_release_qualified","install_authorized"} and type(q["schema"]) is int and q["schema"]==1 and q["scope"]=="single_desktop_qa_file_closure"
            and all(q[k] is False for k in ("full_catalog_download","production_release_qualified","install_authorized")),"desktop selected scope differs")
    r=check(q["selected"]);require((r["target"],r["variant"])==(target,variant),"desktop target differs")
    require(type(payloads) is dict and set(payloads)=={f["name"] for f in r["files"]},"desktop file closure differs")
    for f in r["files"]:
        p=payloads[f["name"]]
        require(type(p) is bytes and len(p)==f["bytes"] and sha(p)==f["sha256"],"desktop file bytes differ")
    return {"scope":"desktop_qa_file_closure_bytes_verified","file_count":len(r["files"]),
            "payload_bytes":sum(f["bytes"] for f in r["files"]),"full_catalog_download":False,
            "publisher_identity_verified":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}
