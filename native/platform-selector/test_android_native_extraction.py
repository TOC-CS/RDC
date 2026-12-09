import io,unittest,zipfile
from android_native_extraction import review_extraction, parse_extraction
NS="http://schemas.android.com/apk/res/android:extractNativeLibs(0x010104ea)="
MEM="lib/arm64-v8a/libcore.so"
def tree(value=None,extra=""):
 return "N: android=http://schemas.android.com/apk/res/android (line=1)\n  E: manifest (line=1)\n      E: application (line=2)\n"+("        A: "+NS+value+"\n" if value is not None else "")+extra+"          E: activity (line=3)\n"
def apk(mode=None):
 f=io.BytesIO()
 with zipfile.ZipFile(f,"w") as z:
  z.writestr("AndroidManifest.xml",b"fixture")
  if mode is not None:z.writestr(MEM,b"x"*2048,compress_type=mode)
 return f.getvalue()
class ExtractionTests(unittest.TestCase):
 def test_explicit_true_compressed(self):
  r=review_extraction(tree("true"),apk(zipfile.ZIP_DEFLATED),[MEM])
  self.assertEqual(r["status"],"explicit_extraction_candidate")
  self.assertEqual(r["potential_extracted_library_bytes"],2048)
  self.assertFalse(r["runtime_extraction_verified"])
 def test_false_stored_and_compressed_refusal(self):
  r=review_extraction(tree("false"),apk(zipfile.ZIP_STORED),[MEM])
  self.assertEqual(r["status"],"explicit_direct_mapping_candidate")
  self.assertEqual(r["potential_extracted_library_bytes"],0)
  with self.assertRaises(ValueError):review_extraction(tree("false"),apk(zipfile.ZIP_DEFLATED),[MEM])
 def test_missing_policy_is_held(self):
  for mode in (zipfile.ZIP_STORED,zipfile.ZIP_DEFLATED):
   r=review_extraction(tree(),apk(mode),[MEM])
   self.assertEqual(r["status"],"held_missing_explicit_extraction_policy")
   self.assertIsNone(r["potential_extracted_library_bytes"])
 def test_no_native_and_inventory(self):
  self.assertEqual(review_extraction(tree(),apk(),[])["status"],"not_applicable_no_packaged_native_libraries")
  with self.assertRaises(ValueError):review_extraction(tree("true"),apk(zipfile.ZIP_STORED),[])
 def test_nested_attribute_duplicate_and_malformed(self):
  self.assertIsNone(parse_extraction(tree(extra="          E: service (line=3)\n            A: "+NS+"true\n")))
  for raw in (tree("true","        A: "+NS+"false\n"),tree("@0x7f000000"),tree("true")+"      E: application (line=5)\n","not xmltree"):
   with self.subTest(raw=raw),self.assertRaises(ValueError):parse_extraction(raw)
