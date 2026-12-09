import unittest,io,zipfile
from vendor_tv_admission import review_wgt,vega_preflight
from test_vendor_tv_stage import CONFIG,pins
from mobile_package_transport import sha
APP="rdcqalab01.PackageLab"
PKG="org.example.qa"
SIG=b'<Signature xmlns="http://www.w3.org/2000/09/xmldsig#"><SignedInfo/><SignatureValue>fixture</SignatureValue></Signature>'
def zip_bytes(rows):
 f=io.BytesIO()
 with zipfile.ZipFile(f,"w",zipfile.ZIP_DEFLATED) as z:
  for n,v in rows.items():z.writestr(n,v)
 return f.getvalue()
class VendorAdmissionTests(unittest.TestCase):
 def setUp(self):
  self.source={"config.xml":CONFIG,"index.html":b"<html/>","icon.png":b"icon"}
  self.rows=self.source|{"author-signature.xml":SIG,"signature1.xml":SIG}
  self.v={"manifest.toml":b'[package]\nid="org.example.qa"\ntitle="QA"\n',"assets/raw/app.json":b"{}"}
 def check(self,rows):
  raw=zip_bytes(rows);return review_wgt(raw,sha(raw),pins(self.source),APP,"1.0.0")
 def test_wgt_structure_not_signature_authentication(self):
  r=self.check(self.rows);self.assertEqual(r["payload_files"],3)
  self.assertFalse(r["publisher_signature_verified"]);self.assertFalse(r["install_authorized"])
 def test_wgt_reject_unsigned_extra_and_changed_payload(self):
  for rows in (self.source,self.rows|{"extra.js":b"x"},self.rows|{"index.html":b"changed"},self.rows|{"author-signature.xml":b"<!DOCTYPE Signature>"+SIG}):
   with self.assertRaises(ValueError):self.check(rows)
 def test_vega_old_source_held(self):
  r=vega_preflight(self.v,pins(self.v),PKG)
  self.assertEqual(r["missing_required_sections"],["schema-version","os.version","components"])
  self.assertFalse(r["ready_for_vendor_validation"])
 def test_vega_schema_and_component_checks(self):
  m=b'schema-version=1\n[package]\nid="org.example.qa"\ntitle="QA"\n[os.version]\nmin="1.2"\ntarget="2.0"\n[[components.interactive]]\nid="org.example.qa.main"\ncategories=["com.amazon.category.main"]\nlaunch-type="singleton"\n'
  r=vega_preflight({"manifest.toml":m},pins({"manifest.toml":m}),PKG)
  self.assertEqual(r["missing_required_sections"],[])
  self.assertFalse(r["ready_for_vendor_validation"])
  self.assertIn("runtime_payload_missing",r["blockers"])
  for bad in (m.replace(b"schema-version=1",b"schema-version=2"),m.replace(b"org.example.qa.main",b"other.main"),m.replace(b'min="1.2"',b'min="3.0"')):
   rows={"manifest.toml":bad}
   with self.assertRaises(ValueError):vega_preflight(rows,pins(rows),PKG)
