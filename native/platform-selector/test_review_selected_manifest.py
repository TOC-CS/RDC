"""Exact selected-manifest trust boundary; ephemeral test keys only."""
import hashlib
import json
import unittest
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat
from review_selected_manifest import review_manifest
from project_offline_release import project_release
from stage_offline_archive import verify_archive_bytes
import test_project_offline_release as projection

DOMAIN=b"RDC-SELECTED-MANIFEST-V1\x00"

def sha(data):
    return hashlib.sha256(data).hexdigest()

class SelectedTrustTests(unittest.TestCase):
    def setUp(self):
        f=projection.ProjectionTests()
        f.setUp()
        self.host=f.host
        self.source_manifest=f.manifest
        raw,r=project_release(f.archive,sha(f.archive),sha(f.manifest),"native",self.host)
        entries,_=verify_archive_bytes(raw,r["archive_sha256"],r["manifest_sha256"],"native",self.host)
        self.raw=entries["bundle/manifest.json"]
        self.pin=sha(self.raw)
        self.key=Ed25519PrivateKey.generate()
        self.public=self.key.public_key().public_bytes(Encoding.Raw,PublicFormat.Raw)
        self.key_pin=sha(self.public)
        self.signature=self.key.sign(DOMAIN+self.raw)

    def review(self, **changes):
        args={"raw":self.raw,"pin":self.pin,"release":"native","host":self.host,
              "signature":self.signature,"public_key":self.public,"trusted_key_sha256":self.key_pin}
        return review_manifest(**{**args,**changes})

    def test_exact_signed_selected_manifest(self):
        r=self.review()
        self.assertEqual(r["manifest_sha256"],self.pin)
        self.assertEqual(r["trusted_key_sha256"],self.key_pin)
        self.assertTrue(r["signature_verified_under_pinned_key"])
        self.assertFalse(r["publisher_identity_verified"])
        self.assertFalse(r["install_authorized"])
        self.assertFalse(r["production_release_qualified"])

    def test_wrong_signature_domain_or_changed_bytes_rejected(self):
        for changed in (
            {"signature":self.key.sign(b"RDC-CANDIDATE-CATALOG-V1\x00"+self.raw)},
            {"signature":self.key.sign(self.raw)},
            {"signature":bytes([self.signature[0]^1])+self.signature[1:]},
            {"raw":self.raw+b" ","pin":sha(self.raw+b" ")},
        ):
            with self.subTest(changed=list(changed)),self.assertRaises(ValueError):
                self.review(**changed)

    def test_wrong_key_and_independent_manifest_pin_rejected(self):
        other=Ed25519PrivateKey.generate()
        public=other.public_key().public_bytes(Encoding.Raw,PublicFormat.Raw)
        for changed in (
            {"public_key":public,"signature":other.sign(DOMAIN+self.raw)},
            {"trusted_key_sha256":"0"*64},
            {"trusted_key_sha256":self.key_pin.upper()},
            {"pin":"0"*64},
            {"signature":self.signature[:-1]},
            {"public_key":self.public+b"x"},
        ):
            with self.subTest(changed=list(changed)),self.assertRaises(ValueError):
                self.review(**changed)

    def test_signed_but_wrong_host_release_or_multi_release_rejected(self):
        for changed in (
            {"host":{**self.host,"arch":"x86_64"}},
            {"release":"baseline"},
            {"raw":self.source_manifest,"pin":sha(self.source_manifest),
             "signature":self.key.sign(DOMAIN+self.source_manifest)},
            {"raw":b'{"schema":1,"schema":1}',"pin":sha(b'{"schema":1,"schema":1}'),
             "signature":self.key.sign(DOMAIN+b'{"schema":1,"schema":1}')},
        ):
            with self.subTest(changed=list(changed)),self.assertRaises(ValueError):
                self.review(**changed)

    def test_partial_signature_options_fail_closed(self):
        from pathlib import Path
        import tempfile
        from review_selected_manifest import load_review_inputs
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp).resolve()
            sig=root/"sig";sig.write_bytes(self.signature)
            pub=root/"pub";pub.write_bytes(self.public)
            self.assertIsNone(load_review_inputs(None,None,None))
            for args in ((sig,None,None),(sig,pub,None),(None,pub,self.key_pin),(None,None,self.key_pin)):
                with self.assertRaises(ValueError):
                    load_review_inputs(*args)
            self.assertEqual(load_review_inputs(sig,pub,self.key_pin),
              {"signature":self.signature,"public_key":self.public,"trusted_key_sha256":self.key_pin})

    def test_central_delivery_checks_signed_selected_bytes(self):
        from project_offline_release import build_delivery_response
        from offline_delivery import decode_response
        f=projection.ProjectionTests();f.setUp()
        artifact,r=project_release(f.archive,sha(f.archive),sha(f.manifest),"native",self.host)
        entries,chosen=verify_archive_bytes(artifact,r["archive_sha256"],r["manifest_sha256"],"native",self.host)
        self.assertEqual(entries["bundle/manifest.json"],self.raw)
        request={"manifest_sha256":self.pin,"release":"native","files":[chosen["files"][0]]}
        raw=json.dumps(request).encode()
        opts={"signature":self.signature,"public_key":self.public,"trusted_key_sha256":self.key_pin}
        response=build_delivery_response(artifact,r["archive_sha256"],self.pin,"native",self.host,raw,review_inputs=opts)
        self.assertEqual(set(decode_response(response,request)),{request["files"][0]["name"]})
        with self.assertRaises(ValueError):
            build_delivery_response(artifact,r["archive_sha256"],self.pin,"native",self.host,raw,
                                    review_inputs={**opts,"signature":b"\x00"*64})
