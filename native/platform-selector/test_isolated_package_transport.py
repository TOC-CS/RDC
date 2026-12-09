import socket,threading,unittest
from isolated_package_transport import Source,Receiver,receive_range,send_range
from mobile_tv_selected_handoff import canonical,sha
from test_unified_selected_handoff import D,M,catalogs
from test_desktop_selected_handoff import PAYLOADS
from test_mobile_tv_selected_handoff import PAYLOAD
from unified_selected_handoff import select

def fixture(req=M,payloads=None):
 c=catalogs();m=select(req,c,{k:sha(v) for k,v in c.items()})
 return m,Source(req,m,sha(m),payloads if payloads is not None else {"fixture.ipk":PAYLOAD}),Receiver(req,m,sha(m))
def exchange(src,receiver,name,length,cut=None,corrupt=False):
 ask=receiver.request(name,length)
 a,b=socket.socketpair()
 a.settimeout(3);b.settimeout(3)
 errors=[]
 def worker():
  try:
   data=src.range(ask)
   if corrupt:data=bytes([data[0]^1])+data[1:]
   send_range(a,data if cut is None else data[:cut])
  except BaseException as e:errors.append(e)
  finally:a.close()
 t=threading.Thread(target=worker);t.start()
 try:
  receiver.accept(ask,receive_range(b,ask["length"]))
 finally:b.close();t.join(4)
 if errors:raise errors[0]
class TransportTests(unittest.TestCase):
 def test_complete_and_resume(self):
  m,s,r=fixture()
  exchange(s,r,"fixture.ipk",3)
  self.assertEqual(r.offset("fixture.ipk"),3)
  with self.assertRaises(ValueError):r.finish()
  with self.assertRaises(ValueError):exchange(s,r,"fixture.ipk",4,cut=2)
  self.assertEqual(r.offset("fixture.ipk"),3)
  exchange(s,r,"fixture.ipk",len(PAYLOAD)-3)
  self.assertEqual(r.finish()["file_count"],1)
 def test_wrong_range_and_prefix(self):
  m,s,r=fixture()
  ask=r.request("fixture.ipk",3)
  for patch in ({"name":"catalog.json"},{"offset":1},{"length":0},{"prefix_sha256":"0"*64},{"manifest_sha256":"0"*64}):
   with self.subTest(patch=patch),self.assertRaises(ValueError):s.range(ask|patch)
 def test_corrupt_complete_payload_never_verified(self):
  m,s,r=fixture()
  with self.assertRaises(ValueError):exchange(s,r,"fixture.ipk",len(PAYLOAD),corrupt=True)
  self.assertEqual(r.offset("fixture.ipk"),0)
  with self.assertRaises(ValueError):r.finish()
 def test_extra_bytes_and_replay(self):
  m,s,r=fixture();a,b=socket.socketpair()
  try:
   send_range(a,b"extra")
   with self.assertRaises(ValueError):receive_range(b,3)
  finally:a.close();b.close()
  ask=r.request("fixture.ipk",3);r.accept(ask,s.range(ask))
  with self.assertRaises(ValueError):r.accept(ask,b"abc")
 def test_desktop_all_required_files(self):
  m,s,r=fixture(D,PAYLOADS)
  for n,p in PAYLOADS.items():exchange(s,r,n,len(p))
  self.assertEqual(r.finish()["file_count"],5)
  self.assertFalse(r.finish()["install_authorized"])
