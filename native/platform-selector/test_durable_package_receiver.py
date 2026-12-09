import os,tempfile,unittest,pathlib
from durable_package_receiver import DurableReceiver
from test_isolated_package_transport import fixture
from test_unified_selected_handoff import M
from test_mobile_tv_selected_handoff import PAYLOAD
from mobile_package_transport import sha

class DurableTests(unittest.TestCase):
 def setUp(self):
  self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup)
  self.root=pathlib.Path(self.tmp.name)/"rdc-resume-fixture-test";self.root.mkdir(mode=0o700)
  self.m,self.s,_=fixture()
 def open(self,create=False):
  return DurableReceiver(self.root,M,self.m,sha(self.m),create=create)
 def test_reopen_and_finish(self):
  with self.open(True) as r:
   a=r.request("fixture.ipk",3);r.accept(a,self.s.range(a))
  with self.open() as r:
   self.assertEqual(r.offset("fixture.ipk"),3)
   with self.assertRaises(ValueError):r.finish()
   a=r.request("fixture.ipk",len(PAYLOAD)-3);r.accept(a,self.s.range(a))
   self.assertEqual(r.finish()["file_count"],1)
   self.assertFalse(r.finish()["install_authorized"])
 def test_tail_rollback(self):
  with self.open(True) as r:
   a=r.request("fixture.ipk",3);r.accept(a,self.s.range(a))
  with (self.root/"part-000").open("ab") as f:f.write(b"tail")
  with self.open() as r:
   self.assertEqual(r.offset("fixture.ipk"),3)
  self.assertEqual((self.root/"part-000").read_bytes(),PAYLOAD[:3])
 def test_corrupt_committed_prefix_refused(self):
  with self.open(True) as r:
   a=r.request("fixture.ipk",3);r.accept(a,self.s.range(a))
  (self.root/"part-000").write_bytes(b"bad")
  with self.assertRaises(ValueError):self.open()
 def test_exclusive_writer_and_recreate(self):
  with self.open(True):
   with self.assertRaises(ValueError):self.open()
  with self.assertRaises(ValueError):self.open(True)
 def test_wrong_manifest_and_symlink(self):
  with self.open(True):pass
  with self.assertRaises(ValueError):DurableReceiver(self.root,M,self.m,"0"*64)
  p=self.root/"part-000";p.unlink();p.symlink_to("/dev/null")
  with self.assertRaises(ValueError):self.open()
 def test_corrupt_final_not_committed(self):
  with self.open(True) as r:
   a=r.request("fixture.ipk",len(PAYLOAD))
   with self.assertRaises(ValueError):r.accept(a,b"x"*len(PAYLOAD))
   self.assertEqual(r.offset("fixture.ipk"),0)
 def test_unexpected_files_refused(self):
  with self.open(True):pass
  (self.root/"unrelated").write_bytes(b"x")
  with self.assertRaises(ValueError):self.open()
