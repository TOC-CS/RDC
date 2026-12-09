"""Installer QA bounded request/response stream frames, no pairing authority.

A caller must supply a mutually authenticated, authorized ordered stream,
with deadlines and independent selected-manifest pins. This module neither
opens sockets nor authenticates peers. It does not alter the Core wire
protocol; the candidate frames require Core owner review before integration.
"""
import struct
from isolated_package_transport import FIELDS,MAX_RANGE
from mobile_tv_selected_handoff import canonical,load,sha,require,HEX

REQ=b"RDP1"
RESP=b"RDR1"
MAX_REQUEST=4096

def exact(stream,length):
    out=bytearray()
    while len(out)<length:
        data=stream.read(length-len(out))
        require(type(data) is bytes and 0<len(data)<=length-len(out),"truncated package frame")
        out.extend(data)
    return bytes(out)

def request_bytes(ask):
    require(type(ask) is dict and set(ask)==FIELDS,"exact package range fields required")
    require(type(ask["name"]) is str and 0<len(ask["name"])<=128 and
            type(ask["offset"]) is int and ask["offset"]>=0 and
            type(ask["length"]) is int and 0<ask["length"]<=MAX_RANGE and
            all(type(ask[k]) is str and HEX.fullmatch(ask[k]) for k in ("manifest_sha256","prefix_sha256")),"invalid range request fields")
    raw=canonical(ask);require(0<len(raw)<=MAX_REQUEST,"range request frame bound")
    return raw

def encode_request(ask):
    raw=request_bytes(ask)
    return REQ+struct.pack(">I",len(raw))+raw

def read_request(stream):
    head=exact(stream,8)
    require(head[:4]==REQ,"range request frame type differs")
    length=struct.unpack(">I",head[4:])[0];require(0<length<=MAX_REQUEST,"range request frame bound")
    raw=exact(stream,length);ask=load(raw,sha(raw))
    require(request_bytes(ask)==raw,"range request canonical bytes differ")
    return ask

def encode_response(ask,data):
    raw=request_bytes(ask)
    require(type(data) is bytes and len(data)==ask["length"],"range response length differs")
    return RESP+bytes.fromhex(sha(raw))+struct.pack(">I",len(data))+data

def read_response(stream,ask):
    raw=request_bytes(ask);head=exact(stream,40)
    require(head[:4]==RESP and head[4:36]==bytes.fromhex(sha(raw)),"range response request binding differs")
    length=struct.unpack(">I",head[36:])[0];require(length==ask["length"],"range response length differs")
    return exact(stream,length)
