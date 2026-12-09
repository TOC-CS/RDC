"""Independent detached candidate-signature review contracts."""
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

spec = importlib.util.spec_from_file_location("review_signed_catalog", Path(__file__).with_name("review_signed_catalog.py"))
review = importlib.util.module_from_spec(spec)
spec.loader.exec_module(review)
DOMAIN = b"RDC-CANDIDATE-CATALOG-V1\x00"
CATALOG = b'{"schema":1,"entries":[]}'

def sha(data):
    return hashlib.sha256(data).hexdigest()

class SignatureTests(unittest.TestCase):
    def setUp(self):
        self.key = Ed25519PrivateKey.generate()
        self.public = self.key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)
        self.signature = self.key.sign(DOMAIN + CATALOG)
        self.pin = sha(self.public)

    def verify(self, data=CATALOG, signature=None, public=None, pin=None):
        return review.verify_catalog_signature(data, self.signature if signature is None else signature,
            self.public if public is None else public, self.pin if pin is None else pin)

    def test_valid_exact_bytes(self):
        self.assertEqual(self.verify(), sha(CATALOG))

    def test_wrong_domain_and_mutation(self):
        for sig, data in ((self.key.sign(CATALOG), CATALOG), (self.signature, CATALOG+b" "), (bytes([self.signature[0]^1])+self.signature[1:], CATALOG)):
            with self.subTest(data=data), self.assertRaises(ValueError):
                self.verify(data, sig)

    def test_untrusted_key_and_wrong_pin(self):
        other=Ed25519PrivateKey.generate().public_key().public_bytes(Encoding.Raw,PublicFormat.Raw)
        for public,pin in ((other,self.pin),(self.public,"0"*64),(self.public,self.pin.upper())):
            with self.subTest(pin=pin),self.assertRaises(ValueError):
                self.verify(public=public,pin=pin)

    def test_bounds_and_strict_types(self):
        for data,sig,key,pin in ((b"",self.signature,self.public,self.pin),(b"x"*524289,self.signature,self.public,self.pin),
            (CATALOG,self.signature[:-1],self.public,self.pin),(CATALOG,self.signature,self.public[:-1],self.pin),
            (bytearray(CATALOG),self.signature,self.public,self.pin),(CATALOG,self.signature,self.public,True)):
            with self.subTest(),self.assertRaises(ValueError):
                review.verify_catalog_signature(data,sig,key,pin)

class ReviewTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory(prefix="rdc-signed-review-")
        self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name).resolve()
        self.selector=self.root/"selector"
        self.selector.write_bytes(b"synthetic selector test fixture")
        self.selector.chmod(0o700)
        self.catalog=self.root/"catalog.json"
        self.catalog.write_bytes(CATALOG)
        key=Ed25519PrivateKey.generate()
        public=key.public_key().public_bytes(Encoding.Raw,PublicFormat.Raw)
        self.pub=self.root/"public.bin";self.pub.write_bytes(public)
        self.signature=self.root/"signature.bin";self.signature.write_bytes(key.sign(DOMAIN+CATALOG))
        self.packages=self.root/"packages";self.packages.mkdir()
        self.pin=sha(public)
        self.selector_pin=sha(self.selector.read_bytes())

    def call(self, **kw):
        args=dict(selector=self.selector, selector_sha256=self.selector_pin,catalog_path=self.catalog,
            signature_path=self.signature, public_key_path=self.pub,trusted_key_sha256=self.pin,
            packages_root=self.packages,destination=self.root)
        args.update(kw)
        return review.review_signed_catalog(**args)

    def output(self, candidate=True):
        r={"schema":1,"mode":"catalog_review_only","install_authorized":False,
            "catalog_sha256":sha(CATALOG),"entry":None,"reason":"no_compatible_candidate"}
        if candidate:
            r.update(entry={"id":"fixture","files":[{"name":"payload.whl"}]},
              reason="candidate_files_and_receipt_binding_verified",receipt_binding_verified=True,
              qualification_verified=False,release_signature_verified=False,verified_file_count=2)
        return {"host":{"os":"macos","arch":"aarch64"},"review":r}

    @staticmethod
    def proc(d):
        return subprocess.CompletedProcess([],0,json.dumps(d).encode(),b"")

    def test_review_and_no_candidate_keep_no_install_authority(self):
        for candidate in (True,False):
            d=self.output(candidate)
            with patch.object(subprocess,"run",return_value=self.proc(d)) as run:
                result=self.call()
                self.assertEqual(result["host"],d["host"])
                self.assertEqual(result["review"],d["review"])
                self.assertIs(result["signature"]["catalog_signature_verified"],True)
                self.assertIs(result["signature"]["publisher_identity_verified"],False)
                self.assertEqual(result["signature"]["trusted_key_sha256"],self.pin)
                self.assertIs(result["install_authorized"],False)
                self.assertEqual(run.call_args.args[0][0],str(self.selector))
                self.assertEqual(run.call_args.args[0][1:4],["--review-macos",str(self.catalog),sha(CATALOG)])

    def test_signature_or_selector_tamper_prevents_spawn(self):
        with patch.object(subprocess,"run") as run:
            for kw in ({"trusted_key_sha256":"0"*64},{"selector_sha256":"0"*64}):
                with self.subTest(kw=kw),self.assertRaises(ValueError):self.call(**kw)
            self.catalog.write_bytes(CATALOG+b" ")
            with self.assertRaises(ValueError):self.call()
            run.assert_not_called()

    def test_bad_review_flags_and_result_fail_closed(self):
        for field,value in (("schema",True),("mode","install"),("install_authorized",0),
            ("qualification_verified",True),("release_signature_verified",True),("receipt_binding_verified",False),
            ("verified_file_count",True),("verified_file_count",3),("catalog_sha256","0"*64),
            ("reason","no_compatible_candidate")):
            d=self.output();d["review"][field]=value
            with self.subTest(field=field,value=value),patch.object(subprocess,"run",return_value=self.proc(d)):
                with self.assertRaises(ValueError):self.call()

    def test_invalid_child_output(self):
        for proc in (subprocess.CompletedProcess([],1,b"",b""),subprocess.CompletedProcess([],0,b"not json",b""),
            subprocess.CompletedProcess([],0,b"x"*524289,b""),subprocess.CompletedProcess([],0,json.dumps(self.output()).encode(),b"warning")):
            with patch.object(subprocess,"run",return_value=proc), self.assertRaises(ValueError):self.call()
        with patch.object(subprocess,"run",side_effect=subprocess.TimeoutExpired("test",30)),self.assertRaises(ValueError):self.call()

    def test_duplicate_and_nonfinite_child_json_rejected(self):
        normal=json.dumps(self.output()).encode()
        duplicate=b'{"host":{},"host":{},"review":{}}'
        for raw in (duplicate,normal.replace(b'"verified_file_count": 2',b'"verified_file_count": NaN')):
            with patch.object(subprocess,"run",return_value=subprocess.CompletedProcess([],0,raw,b"")), self.assertRaises(ValueError):
                self.call()

    def test_static_paths_and_nonregular_files(self):
        link=self.root/"link"
        link.symlink_to(self.catalog)
        alias=self.root/"alias"
        alias.symlink_to(self.root,target_is_directory=True)
        with patch.object(subprocess,"run") as run:
            for kw in ({"catalog_path":link},{"catalog_path":alias/"catalog.json"},
                       {"catalog_path":Path("catalog.json")},{"catalog_path":self.root/"packages"/".."/"catalog.json"},
                       {"signature_path":self.packages},{"packages_root":alias},{"packages_root":self.root/"missing"},{"destination":self.root/"missing"}):
                with self.subTest(kw=kw),self.assertRaises(ValueError):self.call(**kw)
            run.assert_not_called()

if __name__=="__main__":
    unittest.main()
