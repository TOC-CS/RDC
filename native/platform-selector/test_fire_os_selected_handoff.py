import unittest
from mobile_tv_selected_handoff import validate
from fire_os_selected_handoff import entries, resolve
from mobile_package_transport import sha
from test_mobile_tv_selected_handoff import entry
import json

def receipt():
 p=b"qa apk"
 pin=sha(p);signer="b"*64
 rows=[]
 for api,arch in [(25,"armv7"),(28,"armv7"),(29,"aarch64"),(30,"aarch64"),(31,"aarch64"),(32,"aarch64"),(33,"aarch64"),(34,"aarch64"),(35,"aarch64"),(36,"aarch64")]:
  r={"sdk_signature_verified":True,"alignment_verified":True,"archive_sha256":pin,"device_install_verified":False,"production_release_qualified":False,"publisher_identity_verified":False,"install_authorized":False,"metadata":{"minimum_api":22,"declared_target_api":36,"target_api":api,"native_abis":[],"package":"org.tocministries.rdc.firepackagelab","metadata_compatible":True},"signer":{"signer_certificate_sha256":signer,"single_pinned_signer_observed":True,"schemes":["v2"]},"structure":{"archive_bytes":len(p),"archive_sha256":pin,"native_abis":[],"arch":arch,"format":"apk"},"tv_package_metadata":{"metadata_compatible":True,"native_tv_execution_verified":False,"install_authorized":False,"production_release_qualified":False,"profile":"fire-os-companion"}}
  rows.append({"api":api,"arch":arch,"review":r})
 q={"artifact":"compact.apk","artifact_sha256":pin,"artifact_bytes":len(p),"qa_signer_sha256":signer,"minimum_api":22,"target_api":36,"reports":rows,"legacy_api22":{"status":"held","sdk_signature_verified":True,"rdc_modern_signature_gate_passed":False},"production_release_qualified":False,"install_authorized":False,"native_fire_os_execution_verified":False,"store_submission_qualified":False,"private_key_persisted":False}
 return q,p

def run(q,p):
 raw=json.dumps(q,sort_keys=True).encode()
 return entries(raw,sha(raw),p)

class FireTests(unittest.TestCase):
 def test_exact_reviewed_routes(self):
  q,p=receipt();rows=run(q,p);self.assertEqual(len(rows),10)
  for r in rows:validate(r)
  self.assertEqual(resolve(rows,25,"armeabi-v7a")["status"],"private_qa_only")
  self.assertEqual(resolve(rows,36,"arm64-v8a")["status"],"private_qa_only")
  for api,arch in [(22,"armeabi-v7a"),(26,"armeabi-v7a"),(25,"arm64-v8a"),(36,"armeabi-v7a"),(37,"arm64-v8a")]:
   self.assertEqual(resolve(rows,api,arch)["status"],"unqualified")
 def test_invalid_scope(self):
  q,p=receipt();q["legacy_api22"]["status"]="passed"
  with self.assertRaises(ValueError):run(q,p)
  q,p=receipt();q["reports"][0]["review"]["sdk_signature_verified"]=False
  with self.assertRaises(ValueError):run(q,p)
 def test_exact_bytes_and_unique_api(self):
  q,p=receipt()
  with self.assertRaises(ValueError):run(q,p+b"x")
  q["reports"].append(q["reports"][0])
  with self.assertRaises(ValueError):run(q,p)
 def test_reject_unreviewed_route_and_legacy(self):
  for api,arch in [(22,"armeabi-v7a"),(25,"arm64-v8a"),(26,"arm64-v8a"),(36,"armeabi-v7a")]:
   with self.assertRaises(ValueError):validate(entry("fire-os-companion","fire-os",arch,f"development_api{api}","apk","qa.apk"))
 def test_never_publish_or_install(self):
  q,p=receipt();r=resolve(run(q,p),36,"arm64-v8a")
  self.assertFalse(r["install_authorized"]);self.assertFalse(r["production_download_available"])
