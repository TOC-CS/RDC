"""Missing-only delivery tests, no network or native staging."""
import copy
import hashlib
import io
import json
from pathlib import Path
import stat
import tempfile
import unittest
import zipfile

from offline_delivery import decode_request, encode_response, decode_response
from offline_payload_reuse import plan_reuse, receive_delivery, assemble_bundle
from project_offline_release import project_release, build_delivery_response
import test_project_offline_release as projection


def sha(data):
    return hashlib.sha256(data).hexdigest()


def make_zip(entries):
    b = io.BytesIO()
    with zipfile.ZipFile(b,"w",compression=zipfile.ZIP_STORED) as z:
        for name,data in entries:
            if isinstance(name,str):
                m=zipfile.ZipInfo(name,date_time=(1980,1,1,0,0,0))
                m.create_system=3
                m.external_attr=(stat.S_IFREG|0o600)<<16
            else:
                m=name
            z.writestr(m,data)
    return b.getvalue()


class DeliveryTests(unittest.TestCase):
    def setUp(self):
        fixture=projection.ProjectionTests()
        fixture.setUp()
        self.host=fixture.host
        self.target,self.report=project_release(fixture.archive,sha(fixture.archive),
              sha(fixture.manifest),"native",self.host)
        from stage_offline_archive import verify_archive_bytes
        entries,chosen=verify_archive_bytes(self.target,self.report["archive_sha256"],
              self.report["manifest_sha256"],"native",self.host)
        self.manifest=entries["bundle/manifest.json"]
        self.pin=sha(self.manifest)
        self.payload={s["name"]:entries["bundle/files/"+s["name"]] for s in chosen["files"]}
        self.temp=tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name).resolve()
        self.cache=self.root/"cache"
        self.cache.mkdir(mode=0o700)
        self.delivery=self.root/"delivery"
        self.fixture=self.root/"rdc-runtime-fixture-reuse"
        self.fixture.mkdir(mode=0o700)
        (self.cache/"shared.whl").write_bytes(self.payload["shared.whl"])

    def request(self):
        return plan_reuse(self.manifest,self.pin,"native",self.host,self.cache)["request"]

    def serve(self,req=None):
        if req is None: req=self.request()
        raw=json.dumps(req).encode() if isinstance(req,dict) else req
        return build_delivery_response(self.target,self.report["archive_sha256"],self.pin,
                                       "native",self.host,raw)

    def receive(self,response,**kwargs):
        return receive_delivery(kwargs.get("manifest",self.manifest),kwargs.get("pin",self.pin),
                  "native",kwargs.get("host",self.host),self.cache,response,self.delivery)

    def entries(self,response):
        with zipfile.ZipFile(io.BytesIO(response)) as z:
            return [(m.filename,z.read(m)) for m in z.infolist()]

    def test_exact_deterministic_missing_only_response_and_assembly(self):
        request=self.request()
        raw=self.serve(request)
        self.assertEqual(raw,self.serve(request))
        self.assertEqual(decode_response(raw,request),{"other.whl":self.payload["other.whl"],
                                                       "other.lock":self.payload["other.lock"]})
        self.assertEqual({n for n,_ in self.entries(raw)},{"request.json","payload/other.whl","payload/other.lock"})
        receipt=self.receive(raw)
        self.assertEqual(receipt["delivered_payload_files"],2)
        self.assertEqual(receipt["response_sha256"],sha(raw))
        self.assertEqual({p.name:p.read_bytes() for p in self.delivery.iterdir()},decode_response(raw,request))
        self.assertFalse(receipt["install_authorized"])
        result=assemble_bundle(self.manifest,self.pin,"native",self.host,self.cache,self.delivery,self.fixture)
        self.assertEqual(result["verified_payload_files"],3)
        self.assertEqual(result["reused_payload_files"],1)

    def test_bad_request_json_is_rejected_centrally(self):
        request=json.dumps(self.request()).encode()
        for raw in (b"",b"[]",b"{",b'{"release":"native","release":"baseline"}',
                    b'{"x":NaN}',b" "*65537,request+b"{}",
                    b'{"files":[{"bytes":1,"bytes":2}]}'):
            with self.subTest(raw=raw[:80]),self.assertRaises(ValueError):
                decode_request(raw)
        for changed in ({**self.request(),"manifest_sha256":"0"*64},
                        {**self.request(),"release":"baseline"},
                        {**self.request(),"files":[{**self.request()["files"][0],"name":"../escape.whl"}]}):
            with self.subTest(changed=changed),self.assertRaises(ValueError):
                self.serve(changed)

    def test_tampered_extra_missing_and_duplicate_members_rejected(self):
        raw=self.serve()
        rows=self.entries(raw)
        cases=[
            rows+[("payload/unrelated.whl",b"extra")],
            rows+[rows[-1]],
            rows[:-1],
            [(n,v+b"!" if n=="payload/other.whl" else v) for n,v in rows],
            [(n,b"{}" if n=="request.json" else v) for n,v in rows],
            [(n.upper() if n=="payload/other.whl" else n,v) for n,v in rows],
            rows+[("../outside",b"unsafe")],
        ]
        import warnings
        for items in cases:
            with warnings.catch_warnings():
                warnings.simplefilter("ignore",UserWarning)
                bad=make_zip(items)
            with self.subTest(items=[n for n,_ in items]),self.assertRaises(ValueError):
                self.receive(bad)
            self.assertFalse(self.delivery.exists())

    def test_symlink_nonregular_and_trailing_bytes_rejected(self):
        raw=self.serve()
        rows=self.entries(raw)
        symlink=zipfile.ZipInfo("payload/other.whl")
        symlink.create_system=3
        symlink.external_attr=(stat.S_IFLNK|0o777)<<16
        items=[(symlink if n=="payload/other.whl" else n,v) for n,v in rows]
        for bad in (make_zip(items),raw+b"extra catalog",b"not zip",raw[:-5]):
            with self.subTest(size=len(bad)),self.assertRaises(ValueError):
                self.receive(bad)
            self.assertFalse(self.delivery.exists())

    def test_recompute_cache_and_host_before_delivery(self):
        raw=self.serve()
        with self.assertRaises(ValueError):
            self.receive(raw,pin="0"*64)
        with self.assertRaises(ValueError):
            self.receive(raw,host={**self.host,"arch":"x86_64"})
        (self.cache/"shared.whl").write_bytes(b"corrupt")
        with self.assertRaises(ValueError):
            self.receive(raw)
        self.assertFalse(self.delivery.exists())
        new=self.serve()
        self.assertEqual(self.receive(new)["delivered_payload_files"],3)

    def test_no_clobber_or_overlapping_input_directory(self):
        raw=self.serve()
        with self.assertRaises(ValueError):
            receive_delivery(self.manifest,self.pin,"native",self.host,self.cache,
                             raw,self.cache/"delivery")
        self.assertFalse((self.cache/"delivery").exists())
        self.receive(raw)
        before={p.name:p.read_bytes() for p in self.delivery.iterdir()}
        with self.assertRaises(ValueError):
            self.receive(raw)
        self.assertEqual(before,{p.name:p.read_bytes() for p in self.delivery.iterdir()})

    def test_full_cache_needs_no_payload_and_stale_excess_rejected(self):
        raw=self.serve()
        for name,data in self.payload.items():
            (self.cache/name).write_bytes(data)
        with self.assertRaises(ValueError):
            self.receive(raw)
        req=self.request()
        self.assertEqual(req["files"],[])
        empty=self.serve(req)
        self.assertEqual(decode_response(empty,req),{})
        self.assertEqual(self.receive(empty)["delivered_payload_files"],0)
        self.assertEqual(list(self.delivery.iterdir()),[])
