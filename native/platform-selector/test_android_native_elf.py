import io,struct,unittest,zipfile
from android_native_elf import review_elf, review_apk_libraries

def elf(machine=183,alignment=16384,offset=0):
 ident=b"\x7fELF"+bytes([2,1,1])+bytes(9)
 head=struct.pack("<HHIQQQIHHHHHH",3,machine,1,0,64,0,0,64,56,1,0,0,0)
 ph=struct.pack("<IIQQQQQQ",1,5,offset,0,0,120,120,alignment)
 return ident+head+ph

def archive(entries):
 f=io.BytesIO()
 with zipfile.ZipFile(f,"w") as z:
  z.writestr("AndroidManifest.xml",b"fixture")
  z.writestr("classes.dex",b"fixture")
  for n,v in entries.items():z.writestr(n,v)
 return f.getvalue()

class NativeTests(unittest.TestCase):
 def test_alignment_and_machine(self):
  self.assertEqual(review_elf(elf(),"arm64-v8a")["minimum_load_alignment"],16384)
  self.assertEqual(review_elf(elf(62),"x86_64")["elf_class"],64)
  for raw in (elf(alignment=4096),elf(machine=62),elf(alignment=24576),elf(offset=1),elf()[:-1],b"not ELF"):
   with self.subTest(raw=raw[:20]),self.assertRaises(ValueError):review_elf(raw,"arm64-v8a")
 def test_exact_target_native_inventory(self):
  q=review_apk_libraries(archive({"lib/arm64-v8a/libcore.so":elf()}),["arm64-v8a"])
  self.assertEqual(q["native_library_count"],1)
  self.assertFalse(q["runtime_page_size_compatibility_verified"])
  for name in ("lib/x86_64/libcore.so","lib/arm64-v8a/nested/libcore.so","lib/arm64-v8a/not-library"):
   with self.subTest(name=name),self.assertRaises(ValueError):review_apk_libraries(archive({name:elf()}),["arm64-v8a"])
 def test_no_native_libraries_is_not_full_compatibility(self):
  q=review_apk_libraries(archive({}),[])
  self.assertEqual(q["status"],"not_applicable_no_packaged_native_libraries")
  self.assertFalse(q["runtime_page_size_compatibility_verified"])
  with self.assertRaises(ValueError):review_apk_libraries(archive({}),["arm64-v8a"])
