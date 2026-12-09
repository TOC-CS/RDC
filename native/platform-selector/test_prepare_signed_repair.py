"""Bounded installer repair orchestration contracts, synthetic only."""
import hashlib
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import prepare_signed_repair as repair


def sha(data):
    return hashlib.sha256(data).hexdigest()


class RepairTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name).resolve()
        self.original=self.root/"rdc-runtime-fixture-original"/"native"
        self.original.parent.mkdir(mode=0o700)
        self.original.mkdir(mode=0o700)
        self.candidate=self.root/"rdc-runtime-fixture-candidate"/"native"
        self.candidate.parent.mkdir(mode=0o700)
        self.bundle=self.root/"bundle";self.bundle.mkdir()
        self.manifest=self.bundle/"manifest.json";self.manifest.write_bytes(b"manifest")
        self.verifier=self.root/"verifier";self.verifier.write_bytes(b"verifier")
        self.verifier.chmod(0o700)
        self.sig=self.root/"signature";self.sig.write_bytes(b"s"*64)
        self.key=self.root/"key";self.key.write_bytes(b"k"*32)
        self.receipt={"manifest_sha256":sha(b"manifest"),"verifier_sha256":sha(b"verifier"),
                      "review_key_sha256":sha(b"k"*32),"signature_sha256":sha(b"s"*64),
                      "release":{"id":"native","revision":"a"*40},"stage_completed":True}
        self.original_receipt=self.original/"signed-native-stage-receipt.json"
        self.original_receipt.write_bytes(json.dumps(self.receipt).encode());self.original_receipt.chmod(0o600)
        self.before=self.original_receipt.read_bytes()
        self.audit={"scope":"staged_signed_wheel_origin_integrity_audit_development",
            "manifest_sha256":sha(b"manifest"),"signed_stage_receipt_sha256":sha(self.before),
            "host":{"os":"macos","arch":"arm64","version":[26,6,2],"python":[3,14,7]},
            "release":"native","expected_direct_members":3,"expected_direct_bytes":30,
            "matching_direct_members":2,"matching_direct_bytes":20,
            "missing_direct_members":["rdc/missing.py"],"changed_direct_members":[],
            "unexpected_paths":[],"nonregular_paths":[],"missing_generated_records":[],
            "wheel_member_audit_state":"review_required","prior_signature_receipt_bound":True,
            "staged_interpreter_executed":False,"overall_runtime_integrity_verified":False,
            "repair_performed":False,"repair_authorized":False,"install_authorized":False,
            "service_activated":False,"production_release_qualified":False}
        self.events=[]

    def args(self,**changes):
        return dict(original=self.original,candidate=self.candidate,bundle=self.bundle,
                    manifest_pin=sha(b"manifest"),original_receipt_pin=sha(self.before),
                    verifier=self.verifier,verifier_pin=sha(b"verifier"),signature=self.sig,
                    public_key=self.key,key_pin=sha(b"k"*32),**changes)

    def fake_audit(self,dest,manifest,pin,receipt_pin):
        self.events.append(("audit",dest))
        if dest==self.original:return self.audit.copy()
        return {**self.audit,"signed_stage_receipt_sha256":receipt_pin,
                "wheel_member_audit_state":"wheel_members_match","missing_direct_members":[],
                "matching_direct_members":3,"matching_direct_bytes":30}

    def fake_stage(self,**opts):
        self.events.append(("stage",opts["destination"]))
        self.assertFalse(self.candidate.exists())
        self.candidate.mkdir(mode=0o700)
        result={**self.receipt,"stage_completed":True,"service_activated":False,
                "install_authorized":False,"production_release_qualified":False}
        path=self.candidate/"signed-native-stage-receipt.json"
        path.write_bytes(json.dumps(result).encode());path.chmod(0o600)
        return result

    def call(self):
        with patch.object(repair,"audit_stage",side_effect=self.fake_audit), \
             patch.object(repair,"stage_signed",side_effect=self.fake_stage):
            return repair.prepare_repair(**self.args())

    def test_damaged_stage_creates_separate_verified_candidate(self):
        r=self.call()
        self.assertEqual(self.events,[("audit",self.original),("stage",self.candidate),
                                    ("audit",self.candidate),("audit",self.original)])
        self.assertEqual(r["status"],"replacement_staged_pending_activation_review")
        self.assertTrue(r["candidate_staged"])
        self.assertFalse(r["repair_completed"])
        self.assertFalse(r["activation_authorized"])
        self.assertEqual(self.original_receipt.read_bytes(),self.before)
        self.assertTrue((self.candidate/"repair-candidate-receipt.json").is_file())

    def test_matching_audit_does_not_stage(self):
        self.audit.update(wheel_member_audit_state="wheel_members_match",missing_direct_members=[],
                          matching_direct_members=3,matching_direct_bytes=30)
        with patch.object(repair,"audit_stage",return_value=self.audit),patch.object(repair,"stage_signed") as stage:
            r=repair.prepare_repair(**self.args())
            stage.assert_not_called()
        self.assertEqual(r["status"],"no_wheel_replacement_required")
        self.assertFalse(self.candidate.exists())

    def test_existing_candidate_refused_before_audit(self):
        self.candidate.mkdir(mode=0o700)
        marker=self.candidate/"original";marker.write_bytes(b"keep")
        with patch.object(repair,"audit_stage") as audit,patch.object(repair,"stage_signed") as stage:
            with self.assertRaises(ValueError):repair.prepare_repair(**self.args())
            audit.assert_not_called();stage.assert_not_called()
        self.assertEqual(marker.read_bytes(),b"keep")

    def test_overlapping_roots_and_changed_release_refused(self):
        for dest in (self.original,self.original.parent/"other",self.candidate.parent/"other"):
            args=self.args();args["candidate"]=dest
            with patch.object(repair,"audit_stage") as audit:
                with self.assertRaises(ValueError):repair.prepare_repair(**args)
                audit.assert_not_called()

    def test_wrong_prior_receipt_or_changed_signature_refused(self):
        for field in ("original_receipt_pin","key_pin","verifier_pin"):
            args=self.args();args[field]="0"*64
            with patch.object(repair,"audit_stage",return_value=self.audit),patch.object(repair,"stage_signed") as stage:
                with self.assertRaises(ValueError):repair.prepare_repair(**args)
                stage.assert_not_called()
        self.sig.write_bytes(b"x"*64)
        with patch.object(repair,"audit_stage",return_value=self.audit),patch.object(repair,"stage_signed") as stage:
            with self.assertRaises(ValueError):repair.prepare_repair(**self.args())
            stage.assert_not_called()

    def test_failed_candidate_audit_preserves_original_without_success_receipt(self):
        with patch.object(repair,"audit_stage",side_effect=[self.audit,self.audit]), \
             patch.object(repair,"stage_signed",side_effect=self.fake_stage):
            with self.assertRaises(ValueError):repair.prepare_repair(**self.args())
        self.assertTrue(self.candidate.exists())
        self.assertFalse((self.candidate/"repair-candidate-receipt.json").exists())
        self.assertEqual(self.original_receipt.read_bytes(),self.before)

    def test_original_audit_change_refuses_success(self):
        def changed(dest,*args):
            result=self.fake_audit(dest,*args)
            if self.events.count(("audit",self.original))==2:
                result["changed_direct_members"]=["rdc/changed.py"]
            return result
        with patch.object(repair,"audit_stage",side_effect=changed),patch.object(repair,"stage_signed",side_effect=self.fake_stage):
            with self.assertRaises(ValueError):repair.prepare_repair(**self.args())
        self.assertFalse((self.candidate/"repair-candidate-receipt.json").exists())

if __name__=="__main__":unittest.main()
