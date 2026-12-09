import unittest
from test_release_readiness import inputs,run
class VegaBuildReadinessTests(unittest.TestCase):
 def fixture(self):
  q=inputs()
  q["vega_build"]={"scope":"vega_unsigned_vendor_template_qa","sdk_version":"2.0.15159","architecture":"aarch64","artifact_sha256":"c"*64,"artifact_bytes":27778,"strict_validation_passed":True,"bundle_entries":["bundle/index.bundle","bundle/index.hermes.bundle"],"publisher_signature_verified":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}
  return q
 def test_record_qa_build_without_promoting_release(self):
  r=run(self.fixture())
  self.assertEqual(r["vendor_build_qa"]["vega"]["status"],"unsigned_qa_build")
  self.assertFalse(r["production_download_available"])
  self.assertFalse(r["install_authorized"])
  self.assertEqual(r["production_qualified_routes"],0)
  self.assertFalse(r["source_only"]["vega"]["native_package_available"])
 def test_reject_incomplete_bundle(self):
  q=self.fixture();q["vega_build"]["bundle_entries"]=["bundle/index.bundle"]
  with self.assertRaises(ValueError):run(q)
 def test_reject_authority_claim(self):
  q=self.fixture();q["vega_build"]["publisher_signature_verified"]=True
  with self.assertRaises(ValueError):run(q)
 def test_reject_wrong_scope(self):
  q=self.fixture();q["vega_build"]["scope"]="production"
  with self.assertRaises(ValueError):run(q)
 def test_legacy_input_stays_compatible(self):
  self.assertEqual(run(inputs())["vendor_build_qa"],{})
