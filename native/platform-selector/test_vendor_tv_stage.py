import unittest,io,zipfile
from vendor_tv_stage import review_tizen_source,review_vega_stage
from mobile_package_transport import sha

CONFIG=b"""<widget xmlns="http://www.w3.org/ns/widgets" xmlns:tizen="http://tizen.org/ns/widgets" id="https://example.org/qa" version="1.0.0" viewmodes="maximized"><tizen:application id="rdcqalab01.PackageLab" package="rdcqalab01" required_version="5.0"/><content src="index.html"/><icon src="icon.png"/><name>Package QA</name><tizen:profile name="tv-samsung"/></widget>"""
def pins(rows):return {n:sha(v) for n,v in rows.items()}
class VendorTests(unittest.TestCase):
 def setUp(self):
  self.t={"config.xml":CONFIG,"index.html":b"<html/>","icon.png":b"icon"}
  self.v={"manifest.toml":b'[package]\nid="org.example.qa"\ntitle="QA"\n',"assets/raw/app.json":b"{}","lib/libcore.so":b"fixture"}
 def test_tizen_exact_tv_profile(self):
  r=review_tizen_source(self.t,pins(self.t),"rdcqalab01.PackageLab","1.0.0")
  self.assertEqual(r["profile"],"tv-samsung")
  self.assertFalse(r["vendor_package_built"])
  self.assertFalse(r["install_authorized"])
 def test_tizen_rejects_wrong_profile_permissions_or_entrypoint(self):
  for raw in (CONFIG.replace(b"tv-samsung",b"wearable"),CONFIG.replace(b"index.html",b"https://example.org"),CONFIG.replace(b"</widget>",b'<tizen:privilege name="http://tizen.org/privilege/internet"/></widget>'),b"<!DOCTYPE widget>"+CONFIG):
   rows=self.t|{"config.xml":raw}
   with self.subTest(raw=raw),self.assertRaises(ValueError):review_tizen_source(rows,pins(rows),"rdcqalab01.PackageLab","1.0.0")
  for extra in ("author-signature.xml","signature1.xml","catalog.json","../bad"):
   rows=self.t|{extra:b"bad"}
   with self.assertRaises(ValueError):review_tizen_source(rows,pins(rows),"rdcqalab01.PackageLab","1.0.0")
 def test_vega_stage_only(self):
  q=review_vega_stage(self.v,pins(self.v),"org.example.qa")
  self.assertEqual(q["member_count"],3)
  self.assertFalse(q["vendor_package_built"])
  self.assertFalse(q["strict_abi_verified"])
 def test_vega_no_silent_filter_or_collision(self):
  for name in ("catalog.json","lib/libcore.a","lib/libcore.so.debug","bin/libcore.dylib","bundle/main.bundle.map","assets/asset-index.bin","docs/notes.txt","lib/a/libcore.so","shared/lib/libcore.so","../bad"):
   rows=self.v|{name:b"bad"}
   with self.subTest(name=name),self.assertRaises(ValueError):review_vega_stage(rows,pins(rows),"org.example.qa")
 def test_independent_pins_and_identity(self):
  with self.assertRaises(ValueError):review_tizen_source(self.t,pins(self.t)|{"index.html":"0"*64},"rdcqalab01.PackageLab","1.0.0")
  with self.assertRaises(ValueError):review_vega_stage(self.v,pins(self.v),"org.other.qa")
