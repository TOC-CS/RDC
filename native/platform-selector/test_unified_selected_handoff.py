import unittest,json
from unified_selected_handoff import select,verify,request_key
from mobile_tv_selected_handoff import canonical,sha
from test_desktop_selected_handoff import win,PAYLOADS
from test_mobile_tv_selected_handoff import entry,PAYLOAD

D={"kind":"desktop","target":"windows-x64","variant":"compact_v2_qa"}
M={"kind":"mobile_tv","profile":"lg-webos-dev-test","platform":"webos","arch":"all","variant":"development"}
def catalogs():
 return {"desktop":canonical({"schema":1,"scope":"private_desktop_qa_catalogue","entries":[win()]}),
         "mobile_tv":canonical({"schema":1,"scope":"private_mobile_tv_qa_catalogue","entries":[entry()]})}
def choose(request):
 c=catalogs()
 return select(request,c,{k:sha(v) for k,v in c.items()})

class UnifiedTests(unittest.TestCase):
 def test_both_routes(self):
  for q,payloads,count in ((D,PAYLOADS,5),(M,{"fixture.ipk":PAYLOAD},1)):
   raw=choose(q);r=verify(q,raw,sha(raw),payloads)
   self.assertEqual(r["file_count"],count)
   self.assertEqual(r["request"],q)
   self.assertFalse(r["install_authorized"])
   self.assertFalse(r["full_catalog_download"])
   self.assertNotIn(b'"entries"',raw)
 def test_no_route_inference(self):
  for q in (D|{"kind":"mobile_tv"},M|{"target":"windows-x64"},M|{"arch":"ARM64"},D|{"variant":"latest"},D|{"kind":"other"},M|{"arch":None}):
   with self.subTest(q=q),self.assertRaises(ValueError):choose(q)
 def test_exact_request_and_selected_pin(self):
  raw=choose(D)
  for req,pin,payloads in ((M,sha(raw),PAYLOADS),(D,"0"*64,PAYLOADS),(D,sha(raw),PAYLOADS|{"extra.zip":b"x"})):
   with self.subTest(req=req),self.assertRaises(ValueError):verify(req,raw,pin,payloads)
  raw=choose(M)
  with self.assertRaises(ValueError):verify(M,raw,sha(raw),{"wrong.ipk":PAYLOAD})
 def test_catalogue_pair_is_independent(self):
  c=catalogs();pins={k:sha(v) for k,v in c.items()}
  with self.assertRaises(ValueError):select(D,c,pins|{"desktop":"0"*64})
  with self.assertRaises(ValueError):select(D,c,{"desktop":pins["desktop"]})
 def test_mobile_manifest_cannot_be_used_as_desktop(self):
  raw=choose(M)
  with self.assertRaises(ValueError):verify(D,raw,sha(raw),{"fixture.ipk":PAYLOAD})
 def test_request_key_deterministic(self):
  self.assertEqual(request_key(M),request_key(dict(reversed(list(M.items())))))
  self.assertNotEqual(request_key(M),request_key(D))
