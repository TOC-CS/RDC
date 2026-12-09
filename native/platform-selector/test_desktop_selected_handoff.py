import unittest,json
from desktop_selected_handoff import project,verify_selected
from mobile_package_transport import sha

def raw(q):return json.dumps(q,sort_keys=True,separators=(",",":")).encode()
def row(role,name,data):return {"role":role,"name":name,"bytes":len(data),"sha256":sha(data)}
PAYLOADS={"runtime.zip":b"runtime","descriptor.json":b"descriptor","descriptor.sig":b"s"*64,"public.bin":b"k"*32,"verifier.zip":b"kit"}
ROLES=dict(zip(("runtime","descriptor","signature","review_key","verifier_kit"),PAYLOADS))
def win():
 return {"target":"windows-x64","variant":"compact_v2_qa","receipt_sha256":"a"*64,"files":[row(role,n,PAYLOADS[n]) for role,n in ROLES.items()]}
def mac():
 return {"target":"macos-arm64","variant":"offline_qa","receipt_sha256":"b"*64,"files":[row("intake_kit","mac.zip",b"mac")]}
def select(entries,target="windows-x64",variant="compact_v2_qa"):
 c=raw({"schema":1,"scope":"private_desktop_qa_catalogue","entries":entries})
 return project(c,sha(c),target=target,variant=variant)
class DesktopTests(unittest.TestCase):
 def test_exact_closure(self):
  m=select([win(),mac()])
  self.assertNotIn(b"mac.zip",m)
  r=verify_selected(m,sha(m),PAYLOADS,target="windows-x64",variant="compact_v2_qa")
  self.assertEqual(r["file_count"],5);self.assertFalse(r["install_authorized"])
 def test_missing_and_extra_files(self):
  m=select([win()])
  for p in (dict(list(PAYLOADS.items())[:-1]),PAYLOADS|{"catalog.json":b"extra"},PAYLOADS|{"runtime.zip":b"bad"}):
   with self.subTest(p=p.keys()),self.assertRaises(ValueError):verify_selected(m,sha(m),p,target="windows-x64",variant="compact_v2_qa")
 def test_bad_roles_and_aliases(self):
  for change in ({"role":"intake_kit"},{"name":"../runtime.zip"},{"name":"RUNTIME.ZIP"},{"bytes":True},{"sha256":"z"*64}):
   q=win();q["files"][1].update(change)
   with self.subTest(change=change),self.assertRaises(ValueError):select([q])
 def test_no_implicit_fallback(self):
  for rows,target,variant in (([win(),win()],"windows-x64","compact_v2_qa"),([win()],"windows-arm64","compact_v2_qa"),([mac()],"macos-arm64","other")):
   with self.assertRaises(ValueError):select(rows,target,variant)
 def test_review_pin_and_authority(self):
  m=select([win()])
  with self.assertRaises(ValueError):verify_selected(m,"0"*64,PAYLOADS,target="windows-x64",variant="compact_v2_qa")
  q=json.loads(m);q["install_authorized"]=True;m=raw(q)
  with self.assertRaises(ValueError):verify_selected(m,sha(m),PAYLOADS,target="windows-x64",variant="compact_v2_qa")
