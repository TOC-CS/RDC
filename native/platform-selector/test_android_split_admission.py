import io,unittest,zipfile
from android_split_admission import review_selected_apk_set
from mobile_package_transport import sha
from test_android_native_elf import elf

ABI="arm64-v8a"
LIB="lib/"+ABI+"/libcore.so"
DEX=b"test fixture dex"
NATIVE=elf()
def zip_bytes(rows):
 f=io.BytesIO()
 with zipfile.ZipFile(f,"w") as z:
  for n,data in rows.items():
   if isinstance(data,tuple):z.writestr(n,data[0],compress_type=data[1])
   else:z.writestr(n,data)
 return f.getvalue()
def child(rows):
 return zip_bytes({"AndroidManifest.xml":b"fixture",**rows})
def fixture():
 return {"toc.pb":b"fixture","splits/base-master.apk":child({"classes.dex":DEX}),"splits/base-arm64_v8a.apk":child({LIB:NATIVE}),"splits/base-xhdpi.apk":child({"res/icon.png":b"test"})}
def check(rows,pin=None):
 raw=zip_bytes(rows)
 return review_selected_apk_set(raw,sha(raw) if pin is None else pin,ABI,{"classes.dex":sha(DEX)},{LIB:sha(NATIVE)})

class SplitTests(unittest.TestCase):
 def test_exact_selected_set(self):
  q=check(fixture())
  self.assertEqual(q["apk_count"],3)
  self.assertEqual(q["native_abis"],[ABI])
  self.assertFalse(q["signature_verified"])
  self.assertFalse(q["install_authorized"])
 def test_reject_wrong_pin_extra_and_missing_base(self):
  with self.assertRaises(ValueError):check(fixture(),"0"*64)
  for name in ("universal.apk","catalog.json","splits/feature-master.apk","splits/base-x86.apk"):
   with self.subTest(name=name),self.assertRaises(ValueError):check(fixture()|{name:child({})})
  rows=fixture();del rows["splits/base-master.apk"]
  with self.assertRaises(ValueError):check(rows)
 def test_reject_wrong_native_missing_native_and_compressed(self):
  for libs in ({LIB:elf(62)},{LIB:(NATIVE,zipfile.ZIP_DEFLATED)},{"lib/x86_64/libcore.so":elf(62)},{},{LIB:NATIVE,"lib/"+ABI+"/other.so":NATIVE}):
   with self.subTest(libs=libs.keys()),self.assertRaises(ValueError):check(fixture()|{"splits/base-arm64_v8a.apk":child(libs)})
 def test_reject_duplicate_code_and_extra_abi(self):
  for extra in ({"classes.dex":DEX},{"classes2.dex":DEX},{LIB:NATIVE},{"lib/armeabi-v7a/libcore.so":NATIVE}):
   with self.subTest(extra=extra.keys()),self.assertRaises(ValueError):check(fixture()|{"splits/base-xhdpi.apk":child(extra)})
 def test_reject_missing_manifest(self):
  with self.assertRaises(ValueError):check(fixture()|{"splits/base-xhdpi.apk":zip_bytes({"res/icon.png":b"test"})})
