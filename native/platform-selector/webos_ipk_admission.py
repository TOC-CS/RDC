"""Strict development webOS IPK fixture review. Never extracts or executes."""
import io,json,re,tarfile,zlib
from mobile_package_transport import sha,require,HEX
MAX_IPK=16*1024*1024
MAX_TAR=32*1024*1024
AR_NAMES=("debian-binary","control.tar.gz","data.tar.gz")
CONTROL_KEYS={"Package","Version","Section","Priority","Architecture","Installed-Size","Maintainer","Description","webOS-Package-Format-Version","webOS-Packager-Version"}
APP_KEYS={"id","version","vendor","type","main","title","icon","largeIcon","requiredACG"}

def ar_members(raw):
    require(raw.startswith(b"!<arch>\n"),"IPK archive magic")
    i=8;out={}
    for expected in AR_NAMES:
        require(i+60<=len(raw),"truncated ar header")
        h=raw[i:i+60]
        require(h[58:]==b"`\n","invalid ar header")
        try:n=h[:16].decode("ascii").rstrip(" ").removesuffix("/");size=h[48:58].decode("ascii").strip()
        except UnicodeError:raise ValueError("invalid ar header text") from None
        require(n==expected and re.fullmatch(r"[0-9]{1,10}",size),"unexpected ar member")
        count=int(size);i+=60
        require(0<count<=MAX_IPK and i+count<=len(raw),"ar member bound")
        out[n]=raw[i:i+count];i+=count
        if count%2:
            require(raw[i:i+1]==b"\n","ar alignment");i+=1
    require(i==len(raw) and out["debian-binary"]==b"2.0\n","ar closure or version differs")
    return out

def inflate(raw):
    try:
        d=zlib.decompressobj(31);data=d.decompress(raw,MAX_TAR+1)
        require(len(data)<=MAX_TAR and d.eof and not d.unconsumed_tail and not d.unused_data,"gzip expansion or trailing data")
    except zlib.error:raise ValueError("invalid gzip member") from None
    return data

def tar_members(raw,files,dirs):
    data=inflate(raw);out={};seen=set();writable=[]
    try:
        with tarfile.open(fileobj=io.BytesIO(data),mode="r:") as t:
            for m in t:
                n=m.name
                require(len(seen)<32 and n not in seen and not m.pax_headers and not m.sparse,"unexpected tar metadata or duplicate")
                require(m.mode&~0o777==0,"special permission bits")
                seen.add(n)
                if m.mode&0o022:writable.append(n)
                if m.isdir():
                    require(n in dirs and m.size==0,"unexpected tar directory")
                else:
                    require(m.type in (tarfile.REGTYPE,tarfile.AREGTYPE) and n in files and 0<m.size<=MAX_TAR,"unexpected tar file or type")
                    with t.extractfile(m) as f:out[n]=f.read(m.size+1)
                    require(len(out[n])==m.size,"truncated tar file")
            # tarfile stops at end-of-archive; reject nonzero hidden suffix.
            require(data[t.offset:]==b"\0"*(len(data)-t.offset) and len(data)-t.offset>=1024,"tar end markers or hidden suffix")
    except (tarfile.TarError,OSError,EOFError) as exc:raise ValueError("invalid tar member") from exc
    require(set(out)==set(files),"tar file closure differs")
    return out,writable

def strict_json(raw):
    def unique(pairs):
        q={}
        for k,v in pairs:
            require(k not in q,"duplicate JSON key");q[k]=v
        return q
    require(len(raw)<=65536,"metadata bound")
    try:q=json.loads(raw,object_pairs_hook=unique)
    except (ValueError,UnicodeError,RecursionError) as e:raise ValueError("invalid package metadata") from e
    require(type(q) is dict,"metadata object required")
    return q

def review_ipk(raw,pin,pins,app,version):
    require(type(raw) is bytes and 0<len(raw)<=MAX_IPK and type(pin) is str and HEX.fullmatch(pin) and sha(raw)==pin,"independent IPK pin mismatch")
    require(type(app) is str and re.fullmatch(r"[a-z][a-z0-9]*(?:\.[a-z0-9]+)+",app) and len(app)<=100 and type(version) is str and re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+",version),"invalid fixture identity")
    base="usr/palm/applications/"+app
    pkg="usr/palm/packages/"+app
    names={base+"/"+x for x in ("appinfo.json","app.js","style.css","index.html","icon.png","largeIcon.png")}|{pkg+"/packageinfo.json"}
    require(type(pins) is dict and set(pins)==names,"independent fixture file closure required")
    for v in pins.values():
        require(type(v) is dict and set(v)=={"bytes","sha256"} and type(v["bytes"]) is int and 0<v["bytes"]<=MAX_TAR and type(v["sha256"]) is str and HEX.fullmatch(v["sha256"]),"invalid member pin")
    ar=ar_members(raw)
    c,cw=tar_members(ar["control.tar.gz"],{"control"},set())
    payload,pw=tar_members(ar["data.tar.gz"],names,{"usr","usr/palm","usr/palm/applications","usr/palm/packages",base,pkg})
    require(all(len(p)==pins[n]["bytes"] and sha(p)==pins[n]["sha256"] for n,p in payload.items()),"independent member digest differs")
    control={}
    try:lines=c["control"].decode("utf-8").splitlines()
    except UnicodeError:raise ValueError("invalid control encoding") from None
    for line in lines:
        k,sep,v=line.partition(": ")
        require(bool(sep) and bool(v) and k in CONTROL_KEYS and k not in control,"unexpected control field")
        control[k]=v
    require(all(control.get(k)==v for k,v in {"Package":app,"Version":version,"Architecture":"all","webOS-Package-Format-Version":"2"}.items()),"control identity differs")
    a=strict_json(payload[base+"/appinfo.json"]);p=strict_json(payload[pkg+"/packageinfo.json"])
    require(set(a)<=APP_KEYS and all(a.get(k)==v for k,v in {"id":app,"version":version,"type":"web","main":"index.html","icon":"icon.png","largeIcon":"largeIcon.png","requiredACG":[]}.items()),"application identity, entry or permission policy differs")
    require(p=={"id":app,"version":version,"app":app},"package metadata differs")
    return {"scope":"webos_private_qa_ipk_exact_structure_review","ipk_sha256":pin,"file_count":len(payload),"required_acg":[],"control_scripts_present":False,"group_or_world_writable_archive_entries":["control:"+n for n in cw]+["data:"+n for n in pw],"installed_permissions_verified":False,"publisher_signature_verified":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}
