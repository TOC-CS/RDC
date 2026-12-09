"""Test first: pinned same-release repair candidate consumption, no activation."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import review_signed_repair as review

def sha(raw):
    return hashlib.sha256(raw).hexdigest()

class RepairReviewTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.original = self.root / "rdc-runtime-fixture-original" / "native"
        self.candidate = self.root / "rdc-runtime-fixture-candidate" / "native"
        for path in (self.original, self.candidate):
            path.parent.mkdir(mode=0o700)
            path.mkdir(mode=0o700)
        self.manifest = self.root / "manifest.json"
        self.manifest.write_bytes(b"selected manifest")
        self.mp = sha(self.manifest.read_bytes())
        self.release = {"id":"native","revision":"a"*40}
        self.host = {"os":"macos","arch":"arm64","python":[3,14,7]}
        common = {"scope":"native_signed_offline_development_stage",
                  "manifest_sha256":self.mp,"release":self.release,"host":self.host,
                  "stage_completed":True,"native_payload_review_verified":True,
                  "verifier_sha256":"b"*64,"signature_sha256":"c"*64,
                  "review_key_sha256":"d"*64,"publisher_identity_verified":False,
                  "production_release_qualified":False,"install_authorized":False,
                  "service_activated":False}
        self.opath = self.original / "signed-native-stage-receipt.json"
        self.cpath = self.candidate / "signed-native-stage-receipt.json"
        self.op = self.put(self.opath,{**common,"stage_receipt_sha256":"1"*64})
        self.cp = self.put(self.cpath,{**common,"stage_receipt_sha256":"2"*64})
        self.before = self.audit(self.op,True)
        self.after = self.audit(self.cp,False)
        self.rpath = self.candidate / "repair-candidate-receipt.json"
        self.prepared = {"scope":"same_release_signed_repair_candidate_development",
                         "status":"replacement_staged_pending_activation_review",
                         "manifest_sha256":self.mp,"release":self.release,
                         "original_signed_stage_receipt_sha256":self.op,
                         "candidate_signed_stage_receipt_sha256":self.cp,
                         "original_audit":self.before,"candidate_audit":self.after,
                         "candidate_staged":True,"original_audit_unchanged":True,
                         **{k:False for k in ("repair_completed","activation_authorized",
                             "original_runtime_executed","state_migration_performed",
                             "ownership_changed","service_activated","install_authorized",
                             "production_release_qualified")}}
        self.rp = self.put(self.rpath,self.prepared)

    def put(self,path,obj):
        raw = json.dumps(obj,sort_keys=True).encode()
        path.write_bytes(raw)
        path.chmod(0o600)
        return sha(raw)

    def audit(self,pin,damaged):
        return {"scope":"staged_signed_wheel_origin_integrity_audit_development",
                "manifest_sha256":self.mp,"signed_stage_receipt_sha256":pin,
                "host":self.host,"release":"native","expected_direct_members":3,
                "expected_direct_bytes":30,"matching_direct_members":2 if damaged else 3,
                "matching_direct_bytes":20 if damaged else 30,
                "missing_direct_members":["rdc/missing.py"] if damaged else [],
                "changed_direct_members":[],"unexpected_paths":[],"nonregular_paths":[],
                "missing_generated_records":[],
                "wheel_member_audit_state":"review_required" if damaged else "wheel_members_match",
                "prior_signature_receipt_bound":True,
                **{k:False for k in ("staged_interpreter_executed",
                     "generated_and_interpreter_bytes_fully_verified","runtime_health_verified",
                     "overall_runtime_integrity_verified","repair_performed","repair_authorized",
                     "install_authorized","service_activated","production_release_qualified")}}

    def args(self,**changes):
        return {**dict(original=self.original,candidate=self.candidate,manifest=self.manifest,
            manifest_pin=self.mp,original_receipt_pin=self.op,candidate_receipt_pin=self.cp,
            repair_receipt_pin=self.rp),**changes}

    def test_exact_receipts_and_fresh_audits_pass_read_only(self):
        snapshot={p:p.read_bytes() for p in (self.opath,self.cpath,self.rpath,self.manifest)}
        with patch.object(review,"audit_stage",side_effect=[self.before,self.after]) as audit:
            result=review.review_repair(**self.args())
        self.assertEqual([x.args[0] for x in audit.call_args_list],[self.original,self.candidate])
        self.assertTrue(result["wheel_origin_revalidated"])
        self.assertEqual(result["candidate_signed_stage_receipt_sha256"],self.cp)
        self.assertTrue(result["original_remains_damaged"])
        for k in ("activation_authorized","runtime_health_verified","overall_runtime_integrity_verified",
                  "service_activated","repair_completed","install_authorized","production_release_qualified"):
            self.assertIs(result[k],False)
        self.assertEqual(snapshot,{p:p.read_bytes() for p in snapshot})

    def test_bad_independent_pins_refused_before_audit(self):
        for field in ("manifest_pin","original_receipt_pin","candidate_receipt_pin","repair_receipt_pin"):
            with self.subTest(field=field),patch.object(review,"audit_stage") as audit:
                with self.assertRaises(ValueError):review.review_repair(**self.args(**{field:"0"*64}))
                audit.assert_not_called()

    def test_new_candidate_damage_and_original_change_refused(self):
        altered={**self.after,"matching_direct_members":2,"matching_direct_bytes":20,
                 "changed_direct_members":["rdc/altered.py"],"wheel_member_audit_state":"review_required"}
        for original,candidate in ((self.before,altered),
                ({**self.before,"missing_direct_members":["rdc/other.py"]},self.after),
                (self.after,self.after)):
            with self.subTest(original=original["missing_direct_members"]), \
                 patch.object(review,"audit_stage",side_effect=[original,candidate]):
                with self.assertRaises(ValueError):review.review_repair(**self.args())

    def test_forged_authority_or_unbound_candidate_refused(self):
        for change in ({"activation_authorized":True},
                       {"candidate_signed_stage_receipt_sha256":"f"*64},
                       {"candidate_staged":False},
                       {"candidate_audit":{**self.after,"runtime_health_verified":True}},
                       {"unknown":True}):
            pin=self.put(self.rpath,{**self.prepared,**change})
            with self.subTest(change=list(change)),patch.object(review,"audit_stage") as audit:
                with self.assertRaises(ValueError):
                    review.review_repair(**self.args(repair_receipt_pin=pin))
                audit.assert_not_called()

    def test_different_release_identity_and_same_path_refused(self):
        for changes in ({"candidate":self.original},{"original":self.candidate},
                        {"candidate":self.candidate.parent/"other"}):
            with patch.object(review,"audit_stage") as audit:
                with self.assertRaises((OSError,ValueError)):review.review_repair(**self.args(**changes))
                audit.assert_not_called()

    def test_changed_receipt_during_review_refused(self):
        def mutate(*args):
            if args[0]==self.original:return self.before
            self.rpath.write_bytes(b"modified during read")
            return self.after
        with patch.object(review,"audit_stage",side_effect=mutate):
            with self.assertRaises(ValueError):review.review_repair(**self.args())

    def test_nonprivate_or_symlink_receipt_refused(self):
        self.rpath.chmod(0o644)
        with patch.object(review,"audit_stage") as audit:
            with self.assertRaises(ValueError):review.review_repair(**self.args())
            audit.assert_not_called()
        self.rpath.unlink()
        self.rpath.symlink_to(self.opath)
        with patch.object(review,"audit_stage") as audit:
            with self.assertRaises(ValueError):review.review_repair(**self.args())
            audit.assert_not_called()

if __name__=="__main__":unittest.main()
