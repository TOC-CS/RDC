import unittest,json
from release_readiness import review,resolve
from mobile_package_transport import sha
from unified_selected_handoff import request_key
from test_unified_selected_handoff import M

def enc(q):return json.dumps(q,sort_keys=True).encode()
def inputs():
 v={"request":M,"request_sha256":request_key(M),"selected_manifest_sha256":"a"*64,"file_count":1,"payload_bytes":1744,"full_catalog_download":False,"native_install_verified":False,"publisher_identity_verified":False,"production_release_qualified":False,"install_authorized":False,"scope":"unified_private_qa_selected_bytes_verified"}
 u={"results":[{"request":M,"manifest_identical":True,"manifest_bytes":500,"verified":v}],"production_release_qualified":False,"install_authorized":False}
 s={"vendor_wgt_built":False,"vendor_vpkg_built":False,"production_release_qualified":False,"install_authorized":False,"reports":{}}
 for k in ("tizen","vega"):
  s["reports"][k]={"source_archive":f"RDC-{k}-SOURCE-ONLY-NOT-INSTALLABLE.zip","source_archive_bytes":100,"source_archive_sha256":"b"*64,"vendor_package_built":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}
 return {"selected":u,"vendor":s}
def run(q):
 raw={k:enc(v) for k,v in q.items()}
 return review(raw,{k:sha(v) for k,v in raw.items()})
class ReadinessTests(unittest.TestCase):
 def test_exact_route_and_source_only(self):
  r=run(inputs());self.assertEqual(r["selected_qa_routes"],1)
  self.assertEqual(len(r["source_only"]),2)
  self.assertEqual(resolve(r,M)["status"],"private_qa_only")
  self.assertFalse(resolve(r,M)["production_download_available"])
  self.assertEqual(resolve(r,M|{"variant":"other"})["status"],"unqualified")
 def test_no_authority_promotion(self):
  q=inputs();q["selected"]["results"][0]["verified"]["install_authorized"]=True
  with self.assertRaises(ValueError):run(q)
  q=inputs();q["vendor"]["vendor_wgt_built"]=True
  with self.assertRaises(ValueError):run(q)
 def test_wrong_pin(self):
  q=inputs();raw={k:enc(v) for k,v in q.items()}
  with self.assertRaises(ValueError):review(raw,{"selected":"0"*64,"vendor":sha(raw["vendor"])})
 def test_duplicate_route_or_scope_mismatch(self):
  q=inputs();q["selected"]["results"]*=2
  with self.assertRaises(ValueError):run(q)
  q=inputs();q["selected"]["results"][0]["verified"]["request_sha256"]="0"*64
  with self.assertRaises(ValueError):run(q)
 def test_source_is_not_installable(self):
  q=inputs();q["vendor"]["reports"]["tizen"]["source_archive"]="RDC.wgt"
  with self.assertRaises(ValueError):run(q)
