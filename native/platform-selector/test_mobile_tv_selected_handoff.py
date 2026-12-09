import unittest,json
from mobile_tv_selected_handoff import project,verify_selected
from mobile_package_transport import sha

def canonical(x):return json.dumps(x,sort_keys=True,separators=(",",":")).encode()
PAYLOAD=b"private qa fixture"
def entry(profile="lg-webos-dev-test",platform="webos",arch="all",variant="development",fmt="ipk",name="fixture.ipk"):
 return {"profile":profile,"platform":platform,"arch":arch,"variant":variant,"format":fmt,"name":name,"bytes":len(PAYLOAD),"sha256":sha(PAYLOAD),"receipt_sha256":"a"*64}
def select(entries,**kw):
 raw=canonical({"schema":1,"scope":"private_mobile_tv_qa_catalogue","entries":entries})
 return project(raw,sha(raw),**({"profile":"lg-webos-dev-test","platform":"webos","arch":"all","variant":"development"}|kw))
class HandoffTests(unittest.TestCase):
 def test_single_manifest_no_catalogue(self):
  raw=select([entry(),entry("apple-tv-companion","tvos","arm64","simulator","tvos_qa_zip","sim.zip")])
  self.assertNotIn(b"sim.zip",raw)
  q=verify_selected(raw,sha(raw),PAYLOAD,profile="lg-webos-dev-test",platform="webos",arch="all",variant="development")
  self.assertFalse(q["install_authorized"]);self.assertFalse(q["production_release_qualified"])
 def test_no_fallback_or_duplicate(self):
  with self.assertRaises(ValueError):select([entry()],arch="arm64")
  with self.assertRaises(ValueError):select([entry(),entry()])
  with self.assertRaises(ValueError):select([entry("vega-tv-companion","vega","arm64","development","vpkg","x.vpkg")])
 def test_forbidden_routes(self):
  for row in (entry("android-tv-play-companion","android-tv","arm64-v8a","direct","apk","x.apk"),entry("android-tv-play-companion","android-tv","arm64-v8a","store_submission","aab","x.aab"),entry("apple-tv-companion","tvos","arm64","device","tvos_qa_zip","../x.zip")):
   with self.subTest(row=row),self.assertRaises(ValueError):select([row],profile=row["profile"],platform=row["platform"],arch=row["arch"],variant=row["variant"])
 def test_wrong_artifact_and_target(self):
  raw=select([entry()])
  for pin,payload,profile in (("0"*64,PAYLOAD,"lg-webos-dev-test"),(sha(raw),b"bad","lg-webos-dev-test"),(sha(raw),PAYLOAD,"lg-webos-companion")):
   with self.assertRaises(ValueError):verify_selected(raw,pin,payload,profile=profile,platform="webos",arch="all",variant="development")
 def test_no_release_authority_injected(self):
  with self.assertRaises(ValueError):select([entry()|{"install_authorized":True}])
