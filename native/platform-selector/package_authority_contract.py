"""Synthetic installer policy contract for review by the Core authority owner.

Only a trusted host can supply live authenticated evidence and owner approval.
This process-local QA guard does not authenticate, grant, persist, dispatch or
install anything. Confirmed receipts attest local byte preparation only.
A real sender must revalidate at dispatch and use Core durable receipt ownership.
"""
from dataclasses import dataclass
import re
import threading
from isolated_package_transport import Source,records
from unified_selected_handoff import request_key
from mobile_package_transport import require,sha,HEX
from mobile_tv_selected_handoff import canonical

ORIGINAL=re.compile(r"[0-9a-f]{32}")
MAX_ORIGINALS=4096

@dataclass(frozen=True)
class Scope:
    requester:str
    target:str
    peer:str
    channel:str
    authority:str
    generation:int
    request_sha256:str
    manifest_sha256:str
    expires_ns:int

@dataclass(frozen=True)
class Live:
    scope:Scope
    package_read_approved:bool

def validate_scope(s):
    require(type(s) is Scope,"exact QA scope required")
    for name in ("requester","target","peer","channel","authority","request_sha256","manifest_sha256"):
        v=getattr(s,name)
        require(type(v) is str and HEX.fullmatch(v) and v!="0"*64,"invalid scope binding")
    require(s.requester!=s.target and type(s.generation) is int and s.generation>0 and type(s.expires_ns) is int and s.expires_ns>0,"invalid scope generation or expiry")

class ScopedSource:
    def __init__(self,request,manifest,pin,source,scope,observe,clock,*,capacity=MAX_ORIGINALS):
        validate_scope(scope)
        expected=records(request,manifest,pin)
        require(type(source) is Source and source._pin==pin and source._files==expected,"source closure differs")
        require(scope.request_sha256==request_key(request) and scope.manifest_sha256==pin,"scope selected package differs")
        require(callable(observe) and callable(clock) and type(capacity) is int and 1<=capacity<=MAX_ORIGINALS,"invalid QA host contract")
        self._scope=scope;self._source=source;self._observe=observe;self._clock=clock
        self._capacity=capacity;self._receipts={};self._lock=threading.Lock()

    def _validate_live(self):
        live=self._observe()
        require(type(live) is Live and live.package_read_approved is True,"live package read approval absent")
        validate_scope(live.scope)
        require(live.scope==self._scope,"live selected package or route scope differs")
        now=self._clock()
        require(type(now) is int and 0<=now<self._scope.expires_ns,"package read scope expired")

    def receipt(self,original):
        with self._lock:
            row=self._receipts.get(original)
            return None if row is None else dict(row)

    def read(self,original,ask):
        require(type(original) is str and ORIGINAL.fullmatch(original) and original!="0"*32,"invalid original")
        require(self._lock.acquire(blocking=False),"QA source already in use")
        try:
            require(original not in self._receipts and len(self._receipts)<self._capacity,"original consumed or receipt capacity reached")
            self._validate_live()
            receipt={"scope":"qa_local_byte_preparation_only","state":"pending","request_sha256":self._scope.request_sha256,
                     "manifest_sha256":self._scope.manifest_sha256,"range_sha256":None,"bytes":0,
                     "install_authorized":False,"delivery_confirmed":False}
            self._receipts[original]=receipt
            try:
                data=self._source.range(ask)
                self._validate_live()
                receipt.update(state="confirmed",range_sha256=sha(canonical(ask)),bytes=len(data))
                return data
            except BaseException:
                receipt.update(state="withheld",range_sha256=None,bytes=0)
                raise
        finally:self._lock.release()
