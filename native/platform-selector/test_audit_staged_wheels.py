"""Read-only audit contracts. Synthetic fixtures do not establish native installation."""
import hashlib
import io
import json
import os
from pathlib import Path
import stat
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import audit_staged_wheels as audit


def sha(data):
    return hashlib.sha256(data).hexdigest()


def wheel(entries):
    out=io.BytesIO()
    with zipfile.ZipFile(out,"w") as z:
        for name,data in entries:
            z.writestr(name,data)
    return out.getvalue()


class WheelAuditTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name).resolve()
        self.site=self.root/"site-packages";self.site.mkdir()
        self.wheel="rdc_agent_workspace-0.1.0a8-py3-none-any.whl"
        self.dist="rdc_agent_workspace-0.1.0a8.dist-info"
        self.original=[("rdc/__init__.py",b"original"),("rdc/native.so",b"native bytes"),
                       (self.dist+"/METADATA",b"Name: rdc-agent-workspace\nVersion: 0.1.0a8\n"),
                       (self.dist+"/RECORD",b"wheel record")]
        self.raw=wheel(self.original)
        for n,data in self.original:
            f=self.site/n;f.parent.mkdir(parents=True,exist_ok=True);f.write_bytes(data)
        (self.site/self.dist/"RECORD").write_bytes(b"rewritten record")
        (self.site/self.dist/"INSTALLER").write_bytes(b"pip\n")
        (self.site/"rdc/__pycache__").mkdir()
        (self.site/"rdc/__pycache__/__init__.cpython-314.pyc").write_bytes(b"generated")
        (self.site/"pip").mkdir()
        (self.site/"pip/__init__.py").write_bytes(b"unpinned bootstrap")
    def test_exact_direct_members_and_explicit_exclusions(self):
        expected,records=audit.wheel_members({self.wheel:self.raw})
        r=audit.inspect_site(self.site,expected,records,unpinned_pip=True)
        self.assertEqual(r["expected_direct_members"],3)
        self.assertEqual(r["matching_direct_members"],3)
        self.assertEqual(r["missing_direct_members"],[])
        self.assertEqual(r["changed_direct_members"],[])
        self.assertEqual(r["unexpected_paths"],[])
        self.assertEqual(r["unverified_generated_record_files"],1)
        self.assertEqual(r["unverified_bytecode_files"],1)
        self.assertEqual(r["unverified_bootstrap_pip_files"],1)
        self.assertEqual(r["wheel_member_audit_state"],"wheel_members_match")
    def test_missing_and_same_size_changed_file_are_reported_without_repair(self):
        expected,records=audit.wheel_members({self.wheel:self.raw})
        (self.site/"rdc/__init__.py").write_bytes(b"modified")
        (self.site/"rdc/native.so").unlink()
        r=audit.inspect_site(self.site,expected,records,unpinned_pip=True)
        self.assertEqual(r["missing_direct_members"],["rdc/native.so"])
        self.assertEqual(r["changed_direct_members"],["rdc/__init__.py"])
        self.assertEqual(r["wheel_member_audit_state"],"review_required")
        self.assertEqual((self.site/"rdc/__init__.py").read_bytes(),b"modified")
        self.assertFalse((self.site/"rdc/native.so").exists())
    def test_extra_import_hook_and_symlink_are_reported(self):
        expected,records=audit.wheel_members({self.wheel:self.raw})
        (self.site/"extra.pth").write_bytes(b"unexpected")
        (self.site/"rdc/native.so").unlink()
        (self.site/"rdc/native.so").symlink_to(self.site/"rdc/__init__.py")
        r=audit.inspect_site(self.site,expected,records,unpinned_pip=True)
        self.assertEqual(r["changed_direct_members"],["rdc/native.so"])
        self.assertIn("extra.pth",r["unexpected_paths"])
        self.assertIn("rdc/native.so",r["nonregular_paths"])
        self.assertEqual(r["wheel_member_audit_state"],"review_required")
    def test_unpinned_pip_is_never_counted_as_verified(self):
        expected,records=audit.wheel_members({self.wheel:self.raw})
        r=audit.inspect_site(self.site,expected,records,unpinned_pip=False)
        self.assertIn("pip/__init__.py",r["unexpected_paths"])
        self.assertEqual(r["unverified_bootstrap_pip_files"],0)
    def test_missing_rewritten_record_requires_review(self):
        expected,records=audit.wheel_members({self.wheel:self.raw})
        (self.site/self.dist/"RECORD").unlink()
        r=audit.inspect_site(self.site,expected,records,unpinned_pip=True)
        self.assertIn(self.dist+"/RECORD",r["missing_generated_records"])
        self.assertEqual(r["wheel_member_audit_state"],"review_required")
    def test_wheel_traversal_alias_collision_and_relocation_fail_closed(self):
        for entries in [
            [("../bad.py",b"x")],[("rdc/x.py",b"x"),("RDC/y.py",b"y")],
            [("rdc/x.py",b"x"),("rdc/x.py/y.py",b"y")],
            [("pkg-1.data/scripts/example",b"x")],
        ]:
            with self.subTest(entries=entries),self.assertRaises(ValueError):
                audit.wheel_members({self.wheel:wheel(entries)})
        with self.assertRaises(ValueError):
            audit.wheel_members({self.wheel:self.raw,"other.whl":self.raw})
    def test_signed_receipt_wrong_pin_rejected_before_payload_review(self):
        stage=self.root/"rdc-runtime-fixture-audit"/"native"
        stage.parent.mkdir(mode=0o700);stage.mkdir(mode=0o700)
        (stage/"signed-native-stage-receipt.json").write_bytes(b"{}")
        (stage/"signed-native-stage-receipt.json").chmod(0o600)
        with patch.object(audit,"wheel_members") as members:
            with self.assertRaises(ValueError):
                audit.audit_stage(stage,self.root/"absent.json","1"*64,"0"*64)
            members.assert_not_called()


if __name__=="__main__":
    unittest.main()
