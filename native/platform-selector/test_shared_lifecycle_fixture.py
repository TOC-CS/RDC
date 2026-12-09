"""Real durable transaction, replay and ownership tests of the Rust core."""
import copy
import hashlib
import json
import multiprocessing
import os
from pathlib import Path
import tempfile
import unittest

from shared_lifecycle_fixture import FixtureRegistry

def release(c):
    return {"revision":c*40,"artifact_sha256":c*64,
            "target_id":"macos-x86-64-compat","protocol_major":2}

def request(state,action):
    return {"instance_id":state["instance_id"],"expected_generation":state["generation"],"action":action}

def worker(root,selector,pin,operation,req,crash_phase=None):
    def interrupt(phase):
        if phase==crash_phase:os._exit(77)
    try:
        registry=FixtureRegistry(Path(root),Path(selector),pin)
        registry.apply(operation,req,_fault=interrupt if crash_phase else None)
    except ValueError:
        os._exit(23)

class RegistryTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory(prefix="rdc-lifecycle-test-")
        self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name).resolve()/"rdc-lifecycle-fixture-unit"
        self.selector=Path(os.environ["RDC_TEST_SELECTOR"])
        self.pin=os.environ["RDC_TEST_SELECTOR_SHA256"]
        self.registry=FixtureRegistry.create(self.root,self.selector,self.pin,"fixture-unit")
        self.seq=0

    def apply(self, action):
        self.seq+=1
        req=request(self.registry.state(),action)
        result=self.registry.apply(f"op-setup-{self.seq}",req)
        for key in ("install_authorized","pairing_authorized","operation_authorized"):
            self.assertIs(result["result"][key],False)
        return result

    def setup_release(self):
        r=release("a")
        self.apply({"kind":"stage","stage_id":"initial","candidate":r,"consumer":"standalone"})
        self.apply({"kind":"record_health","stage_id":"initial","candidate":r,"receipt_sha256":"e"*64})
        self.apply({"kind":"activate","stage_id":"initial","candidate":r,"receipt_sha256":"e"*64})
        return r

    def spawn(self,op,req,phase=None):
        ctx=multiprocessing.get_context("spawn")
        child=ctx.Process(target=worker,args=(str(self.root),str(self.selector),self.pin,op,req,phase))
        child.start()
        self.addCleanup(lambda: child.terminate() if child.is_alive() else None)
        return child

    def joined(self,child,expected):
        child.join(20)
        self.assertFalse(child.is_alive())
        self.assertEqual(child.exitcode,expected)

    def test_reopen_exact_original_and_conflicting_id(self):
        r=self.setup_release()
        req=request(self.registry.state(),{"kind":"adopt","consumer":"equip-production","release":r})
        original=self.registry.apply("op-adopt-original",req)
        self.apply({"kind":"adopt","consumer":"equip-digital","release":r})
        reopened=FixtureRegistry(self.root,self.selector,self.pin)
        before=reopened.state();count=reopened.operation_count()
        self.assertEqual(reopened.recover("op-adopt-original"),original)
        self.assertEqual(reopened.apply("op-adopt-original",req),original)
        self.assertEqual(reopened.state(),before);self.assertEqual(reopened.operation_count(),count)
        different=copy.deepcopy(req);different["action"]["consumer"]="equip-technology"
        with self.assertRaises(ValueError):reopened.apply("op-adopt-original",different)
        self.assertEqual(reopened.state(),before)
        self.assertIsNone(reopened.recover("op-unknown"))

    def test_process_exit_before_commit_has_no_partial_effect(self):
        r=self.setup_release()
        before=self.registry.state();count=self.registry.operation_count()
        req=request(before,{"kind":"stage","stage_id":"candidate","candidate":release("b"),"consumer":"equip-production"})
        child=self.spawn("op-interrupt-before",req,"before_commit")
        self.joined(child,77)
        reopened=FixtureRegistry(self.root,self.selector,self.pin)
        self.assertEqual(reopened.state(),before)
        self.assertEqual(reopened.operation_count(),count)
        self.assertIsNone(reopened.recover("op-interrupt-before"))
        self.assertEqual(reopened.state()["active"],r)

    def test_process_exit_after_commit_returns_original_not_duplicate_effect(self):
        r=self.setup_release()
        before=self.registry.state();count=self.registry.operation_count()
        req=request(before,{"kind":"adopt","consumer":"equip-production","release":r})
        child=self.spawn("op-interrupt-after",req,"after_commit")
        self.joined(child,77)
        reopened=FixtureRegistry(self.root,self.selector,self.pin)
        original=reopened.recover("op-interrupt-after")
        self.assertIsNotNone(original)
        self.assertEqual(original["state"]["generation"],before["generation"]+1)
        self.assertEqual(original["state"]["owners"],["equip-production","standalone"])
        self.assertEqual(reopened.apply("op-interrupt-after",req),original)
        self.assertEqual(reopened.operation_count(),count+1)
        self.assertEqual(reopened.state(),original["state"])

    def test_concurrent_adoptions_use_generation_fence(self):
        r=self.setup_release()
        before=self.registry.state();count=self.registry.operation_count()
        jobs=[]
        for owner in ("equip-production","equip-digital"):
            op="op-race-"+owner
            req=request(before,{"kind":"adopt","consumer":owner,"release":r})
            jobs.append((owner,op,self.spawn(op,req)))
        for _,_,child in jobs:
            child.join(20);self.assertFalse(child.is_alive())
        self.assertEqual(sorted(c.exitcode for _,_,c in jobs),[0,23])
        self.assertEqual(self.registry.operation_count(),count+1)
        self.assertEqual(self.registry.state()["generation"],before["generation"]+1)
        winner=next(owner for owner,op,c in jobs if c.exitcode==0)
        loser=next(owner for owner,op,c in jobs if c.exitcode==23)
        self.assertEqual(self.registry.state()["owners"],sorted([winner,"standalone"]))
        self.apply({"kind":"adopt","consumer":loser,"release":r})
        self.assertEqual(self.registry.state()["owners"],sorted([winner,loser,"standalone"]))

    def test_stage_upgrade_rollback_and_last_reference_keep_data(self):
        base=self.setup_release()
        self.apply({"kind":"adopt","consumer":"equip-ministry","release":base})
        sentinel=self.root/"synthetic-owner-state";sentinel.write_bytes(b"preserve this fixture")
        candidate=release("b")
        self.apply({"kind":"stage","stage_id":"upgrade","candidate":candidate,"consumer":"equip-production"})
        self.assertEqual(self.registry.state()["active"],base)
        self.apply({"kind":"record_health","stage_id":"upgrade","candidate":candidate,"receipt_sha256":"f"*64})
        self.apply({"kind":"activate","stage_id":"upgrade","candidate":candidate,"receipt_sha256":"f"*64})
        self.apply({"kind":"rollback","expected_active":candidate,"expected_previous":base})
        self.assertEqual(self.registry.state()["active"],base)
        self.assertEqual(self.registry.state()["owners"],["equip-ministry","equip-production","standalone"])
        for owner in ("equip-ministry","equip-production","standalone"):
            result=self.apply({"kind":"detach","consumer":owner})
        self.assertEqual(result["result"]["effect"],"explicit_removal_review_required")
        self.assertEqual(self.registry.state()["active"],base)
        self.assertEqual(self.registry.state()["previous"],candidate)
        self.assertEqual(sentinel.read_bytes(),b"preserve this fixture")

    def test_reopen_requires_original_selector_pin(self):
        before=self.registry.state()
        with self.assertRaises(ValueError):
            FixtureRegistry(self.root,self.selector,"0"*64)
        self.assertEqual(self.registry.state(),before)

    def test_request_is_snapshotted_before_evaluation(self):
        from unittest.mock import patch
        r=self.setup_release()
        req=request(self.registry.state(),{"kind":"adopt","consumer":"equip-production","release":r})
        snapshot=copy.deepcopy(req)
        evaluate=self.registry._transition
        def mutate_caller(state, observed):
            req["action"]["consumer"]="equip-other"
            return evaluate(state,observed)
        with patch.object(self.registry,"_transition",side_effect=mutate_caller):
            receipt=self.registry.apply("op-request-snapshot",req)
        self.assertEqual(receipt["state"]["owners"],["equip-production","standalone"])
        self.assertEqual(self.registry.apply("op-request-snapshot",snapshot),receipt)
        with self.assertRaises(ValueError):
            self.registry.apply("op-request-snapshot",req)

    def test_invalid_scope_paths_and_pin(self):
        with self.assertRaises(ValueError):
            FixtureRegistry.create(self.root,self.selector,self.pin,"fixture-other")
        ordinary=self.root.parent/"actual-installation";ordinary.mkdir()
        with self.assertRaises(ValueError):
            FixtureRegistry(ordinary,self.selector,self.pin)
        with self.assertRaises(ValueError):
            FixtureRegistry.create(self.root.parent/"rdc-lifecycle-fixture-bad",self.selector,"0"*64,"fixture-other")
        before=self.registry.state()
        with self.assertRaises(ValueError):
            self.registry.apply("op-bad-scope",{"instance_id":"production","expected_generation":0,
                "action":{"kind":"stage","stage_id":"a","candidate":release("a"),"consumer":"standalone"}})
        self.assertEqual(self.registry.state(),before)


    def test_repair_transition_durable_recovery_and_safe_rollback(self):
        prior={**release("b"),"signed_stage_receipt_sha256":"1"*64}
        damaged={**release("a"),"signed_stage_receipt_sha256":"2"*64}
        candidate={**release("a"),"signed_stage_receipt_sha256":"3"*64}
        for stage_id,r,owner in (("initial",prior,"standalone"),
                                 ("upgrade",damaged,"equip-production")):
            self.apply({"kind":"stage","stage_id":stage_id,"candidate":r,"consumer":owner})
            self.apply({"kind":"record_health","stage_id":stage_id,"candidate":r,"receipt_sha256":"e"*64})
            self.apply({"kind":"activate","stage_id":stage_id,"candidate":r,"receipt_sha256":"e"*64})
        self.apply({"kind":"adopt","consumer":"equip-digital","release":damaged})
        owners=self.registry.state()["owners"]
        sentinel=self.root/"synthetic-owner-state"
        sentinel.write_bytes(b"preserve owner fixture")
        action={"kind":"stage_repair","stage_id":"repair","expected_active":damaged,
                "candidate":candidate,"consumer":"standalone","repair_readback_sha256":"9"*64}
        req=request(self.registry.state(),action)
        receipt=self.registry.apply("op-stage-repair",req)
        self.assertEqual(receipt["result"]["effect"],"repair_staged_fixture")
        reopened=FixtureRegistry(self.root,self.selector,self.pin)
        count=reopened.operation_count()
        self.assertEqual(reopened.recover("op-stage-repair"),receipt)
        self.assertEqual(reopened.apply("op-stage-repair",req),receipt)
        self.assertEqual(reopened.operation_count(),count)
        self.assertEqual(reopened.state()["active"],damaged)
        self.assertEqual(reopened.state()["previous"],prior)
        for action in (
            {"kind":"activate","stage_id":"repair","candidate":candidate,"receipt_sha256":"f"*64},
            {"kind":"record_health","stage_id":"repair","candidate":candidate,"receipt_sha256":"9"*64},
        ):
            before=reopened.state()
            with self.assertRaises(ValueError):
                reopened.apply("op-repair-rejected-"+action["kind"],request(before,action))
            self.assertEqual(reopened.state(),before)
            self.assertEqual(reopened.operation_count(),count)
        self.apply({"kind":"record_health","stage_id":"repair","candidate":candidate,"receipt_sha256":"f"*64})
        activation=request(self.registry.state(),{"kind":"activate","stage_id":"repair",
            "candidate":candidate,"receipt_sha256":"f"*64})
        before=self.registry.state();count=self.registry.operation_count()
        self.joined(self.spawn("op-repair-interrupted-before",activation,"before_commit"),77)
        reopened=FixtureRegistry(self.root,self.selector,self.pin)
        self.assertIsNone(reopened.recover("op-repair-interrupted-before"))
        self.assertEqual(reopened.state(),before)
        self.assertEqual(reopened.operation_count(),count)
        self.joined(self.spawn("op-repair-selected",activation,"after_commit"),77)
        reopened=FixtureRegistry(self.root,self.selector,self.pin)
        selected=reopened.recover("op-repair-selected")
        self.assertEqual(selected["result"]["effect"],"repair_selected_fixture")
        self.assertEqual(reopened.apply("op-repair-selected",activation),selected)
        self.assertEqual(reopened.operation_count(),count+1)
        self.assertEqual(reopened.state()["active"],candidate)
        self.assertEqual(reopened.state()["previous"],prior)
        self.assertEqual(reopened.state()["owners"],owners)
        before=reopened.state()
        with self.assertRaises(ValueError):
            reopened.apply("op-unsafe-rollback",request(before,{"kind":"rollback",
                "expected_active":candidate,"expected_previous":damaged}))
        self.assertEqual(reopened.state(),before)
        rolled=self.apply({"kind":"rollback","expected_active":candidate,"expected_previous":prior})
        self.assertEqual(rolled["state"]["active"],prior)
        self.assertEqual(rolled["state"]["previous"],candidate)
        self.assertEqual(rolled["state"]["owners"],owners)
        self.assertEqual(sentinel.read_bytes(),b"preserve owner fixture")

if __name__=="__main__":
    unittest.main()
