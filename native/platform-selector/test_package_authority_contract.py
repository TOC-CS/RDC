import unittest
from dataclasses import replace
from package_authority_contract import Scope, Live, ScopedSource
from test_isolated_package_transport import fixture
from test_unified_selected_handoff import M
from unified_selected_handoff import request_key
from mobile_package_transport import sha

class AuthorityTests(unittest.TestCase):
 def setUp(self):
  m,s,r=fixture();self.source=s;self.receiver=r
  self.scope=Scope(requester="1"*64,target="2"*64,peer="3"*64,channel="4"*64,authority="5"*64,generation=7,request_sha256=request_key(M),manifest_sha256=sha(m),expires_ns=1000)
  self.live=Live(self.scope,True);self.now=10
  self.guard=ScopedSource(M,m,sha(m),s,self.scope,lambda:self.live,lambda:self.now,capacity=3)
 def ask(self):return self.receiver.request("fixture.ipk",3)
 def test_exact_delivery_receipt_and_replay(self):
  ask=self.ask();data=self.guard.read("1"*32,ask)
  self.assertEqual(data,self.source.range(ask))
  receipt=self.guard.receipt("1"*32)
  self.assertEqual(receipt["state"],"confirmed")
  self.assertFalse(receipt["install_authorized"])
  with self.assertRaises(ValueError):self.guard.read("1"*32,ask)
 def test_live_scope_changes_and_revocation(self):
  for key,value in (("target","6"*64),("requester","6"*64),("peer","6"*64),("channel","6"*64),("generation",8),("manifest_sha256","6"*64),("request_sha256","6"*64),("authority","6"*64)):
   with self.subTest(key=key):
    self.live=Live(replace(self.scope,**{key:value}),True)
    with self.assertRaises(ValueError):self.guard.read("1"*32,self.ask())
  self.live=Live(self.scope,False)
  with self.assertRaises(ValueError):self.guard.read("1"*32,self.ask())
  self.assertIsNone(self.guard.receipt("1"*32))
 def test_expiry_no_delivery(self):
  self.now=1000
  with self.assertRaises(ValueError):self.guard.read("1"*32,self.ask())
 def test_authority_revoked_during_source_read(self):
  original=self.source.range
  def revoked(ask):
   data=original(ask);self.live=Live(self.scope,False);return data
  self.source.range=revoked
  with self.assertRaises(ValueError):self.guard.read("2"*32,self.ask())
  self.assertEqual(self.guard.receipt("2"*32)["state"],"withheld")
  self.live=Live(self.scope,True)
  with self.assertRaises(ValueError):self.guard.read("2"*32,self.ask())
 def test_capacity_and_bad_manifest(self):
  for i in range(1,4):self.guard.read(str(i)*32,self.ask())
  with self.assertRaises(ValueError):self.guard.read("4"*32,self.ask())
  self.assertIsNone(self.guard.receipt("4"*32))
 def test_wrong_range_is_consumed_without_data(self):
  with self.assertRaises(ValueError):self.guard.read("1"*32,self.ask()|{"manifest_sha256":"a"*64})
  self.assertEqual(self.guard.receipt("1"*32)["state"],"withheld")
