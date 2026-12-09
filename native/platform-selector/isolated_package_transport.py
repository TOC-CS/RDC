"""Private QA range transfer primitives; no listener, authentication or installer.

Caller supplies a separately pinned selected manifest and an authorized channel.
Source owns immutable verified payload bytes. Receiver commits complete ranges
only; interrupted ranges are discarded. Final whole-file digest is authoritative.
In-memory staging only: no persistent crash recovery or live gateway protocol.
"""
import hashlib
import unified_selected_handoff as unified
from mobile_tv_selected_handoff import load,sha,require,HEX

MAX_RANGE=4*1024*1024
FIELDS={"manifest_sha256","name","offset","length","prefix_sha256"}

def records(request,manifest,pin):
    unified.request_key(request)
    q=load(manifest,pin)
    if request["kind"]=="desktop":
        import desktop_selected_handoff as desktop
        require(q.get("scope")=="single_desktop_qa_file_closure","desktop selected manifest required")
        row=desktop.check(q.get("selected"))
        require((row["target"],row["variant"])==(request["target"],request["variant"]),"desktop target differs")
        files=row["files"]
        required={"schema","scope","selected","full_catalog_download","production_release_qualified","install_authorized"}
    else:
        import mobile_tv_selected_handoff as mobile
        require(q.get("scope")=="single_private_development_artifact_review","mobile selected manifest required")
        row=mobile.validate(q.get("artifact"))
        require(mobile.key(row)==tuple(request[k] for k in ("profile","platform","arch","variant")),"mobile target differs")
        files=[row]
        required={"schema","scope","artifact","full_catalog_download","production_release_qualified","install_authorized"}
    require(set(q)==required and type(q["schema"]) is int and q["schema"]==1 and all(q[k] is False for k in ("full_catalog_download","production_release_qualified","install_authorized")),"invalid selected authority or schema")
    return {r["name"]:r for r in files}

def check_range(ask,pin,files):
    require(type(ask) is dict and set(ask)==FIELDS and ask["manifest_sha256"]==pin,"range manifest differs")
    n=ask["name"];o=ask["offset"];l=ask["length"]
    require(type(n) is str and n in files and type(o) is int and type(l) is int and 0<=o<files[n]["bytes"] and 0<l<=MAX_RANGE and o+l<=files[n]["bytes"],"invalid selected range")
    require(type(ask["prefix_sha256"]) is str and HEX.fullmatch(ask["prefix_sha256"]),"prefix pin required")
    return n,o,l

class Source:
    def __init__(self,request,manifest,pin,payloads):
        unified.verify(request,manifest,pin,payloads)
        self._files=records(request,manifest,pin);self._pin=pin
        self._payloads=dict(payloads)
    def range(self,ask):
        n,o,l=check_range(ask,self._pin,self._files)
        data=self._payloads[n]
        require(hashlib.sha256(memoryview(data)[:o]).hexdigest()==ask["prefix_sha256"],"resume prefix differs")
        return data[o:o+l]

class Receiver:
    def __init__(self,request,manifest,pin):
        self._request=dict(request);self._manifest=manifest;self._pin=pin
        self._files=records(request,manifest,pin)
        self._staged={n:bytearray() for n in self._files}
    def offset(self,name):
        require(type(name) is str and name in self._files,"unexpected selected filename")
        return len(self._staged[name])
    def request(self,name,length):
        ask={"manifest_sha256":self._pin,"name":name,"offset":self.offset(name),"length":length,
             "prefix_sha256":hashlib.sha256(self._staged[name]).hexdigest()}
        check_range(ask,self._pin,self._files)
        return ask
    def accept(self,ask,data):
        n,o,l=check_range(ask,self._pin,self._files)
        require(ask==self.request(n,l) and type(data) is bytes and len(data)==l,"unexpected range response")
        buf=self._staged[n]
        if o+l==self._files[n]["bytes"]:
            digest=hashlib.sha256(buf);digest.update(data)
            require(digest.hexdigest()==self._files[n]["sha256"],"completed file digest differs")
        buf.extend(data)
    def finish(self):
        return unified.verify(self._request,self._manifest,self._pin,{n:bytes(p) for n,p in self._staged.items()})

def send_range(sock,data):
    require(type(data) is bytes and 0<len(data)<=MAX_RANGE,"range response size differs")
    import socket
    sock.sendall(data);sock.shutdown(socket.SHUT_WR)

def receive_range(sock,length):
    require(type(length) is int and 0<length<=MAX_RANGE,"range receive bound")
    data=bytearray()
    while len(data)<length:
        p=sock.recv(min(65536,length-len(data)))
        require(bool(p),"interrupted range")
        data.extend(p)
    require(sock.recv(1)==b"","unexpected trailing range bytes")
    return bytes(data)
