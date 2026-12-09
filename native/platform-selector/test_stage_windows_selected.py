"""Portable contracts only; no Win32 execution or native installation claim."""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import project_windows_selected as project
import stage_windows_selected as intake
import windows_offline_qa as qa


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


class IntakeTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="rdc-windows-signed-intake-")
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name).resolve()
        self.archive = self.root / "selected.zip"
        self.archive.write_bytes(b"synthetic selected zip")
        self.exe = self.root / "reviewer"
        self.exe.write_bytes(b"independently pinned synthetic verifier")
        self.exe.chmod(0o700)
        self.signature = self.root / "descriptor.sig"
        self.signature.write_bytes(b"s"*64)
        self.key = self.root / "review-public.bin"
        self.key.write_bytes(b"k"*32)
        self.descriptor = self.root / "descriptor.json"
        self.doc = project.descriptor_for(self.archive.read_bytes(), b"selected manifest")
        self.descriptor.write_bytes(project.canonical(self.doc))
        self.pins = dict(descriptor_pin=sha(self.descriptor.read_bytes()),
                         key_pin=sha(self.key.read_bytes()), verifier_pin=sha(self.exe.read_bytes()))
        self.review = {
            "scope":"windows_x64_signed_archive_development_review",
            "target_os":"windows","target_arch":"x86_64","intended_python":[3,14,10],
            "descriptor_sha256":self.pins["descriptor_pin"],"trusted_key_sha256":self.pins["key_pin"],
            "archive_sha256":self.doc["archive_sha256"],"archive_bytes":self.doc["archive_bytes"],
            "selected_manifest_sha256":self.doc["manifest_sha256"],
            "runtime_source_revision":self.doc["runtime_source_revision"],
            "source_archive_sha256":qa.ARCHIVE_SHA,"source_manifest_sha256":qa.MANIFEST_SHA,
            "declared_archive_members":37,"declared_locked_distributions":32,"declared_runtime_members":2208,
            "signature_verified_under_pinned_key":True,"archive_digest_verified":True,
            "native_windows_host_observed":False,"native_execution_verified":False,
            "python_requirement_observed":False,"inner_archive_inventory_verified":False,
            "publisher_identity_verified":False,"production_release_qualified":False,"install_authorized":False,
        }
        self.events = []
        self.entries = {f"member-{i}":b"x" for i in range(37)}
        self.runtime = {f"file-{i}":b"y" for i in range(2208)}
        self.locked = {f"package-{i}":{"version":"1","sha256":"a"*64} for i in range(32)}

    def options(self):
        return dict(archive=self.archive,descriptor=self.descriptor,signature=self.signature,
                    public_key=self.key,verifier=self.exe,**self.pins)

    def verifier(self,*args,**kwargs):
        self.events.append("signature")
        self.assertIn("--archive",args[0])
        return subprocess.CompletedProcess(args[0],0,json.dumps(self.review).encode(),b"")

    def inner(self,raw,desc):
        self.events.append("inventory")
        self.assertEqual(self.events,["signature","inventory"])
        self.assertEqual(raw,self.archive.read_bytes())
        self.assertEqual(desc,self.doc)
        return self.entries,self.runtime,self.locked

    def checked(self,**overrides):
        args={**self.options(),**overrides}
        with patch.object(intake.subprocess,"run",side_effect=self.verifier), \
             patch.object(project,"review_projected",side_effect=self.inner):
            return intake.review_signed(**args)

    def test_signed_archive_and_inner_inventory_checked_in_order(self):
        result,entries,runtime,locked=self.checked()
        self.assertEqual(self.events,["signature","inventory"])
        self.assertEqual((len(entries),len(runtime),len(locked)),(37,2208,32))
        self.assertTrue(result["signed_archive_verified"])
        self.assertTrue(result["inner_archive_inventory_verified"])
        self.assertFalse(result["native_windows_execution_verified"])
        self.assertFalse(result["install_authorized"])
        self.assertEqual(result["archive_sha256"],self.doc["archive_sha256"])

    def test_independent_verifier_descriptor_key_pins_are_mandatory(self):
        for field in self.pins:
            with self.subTest(field=field), \
                 patch.object(intake.subprocess,"run") as runner, \
                 patch.object(project,"review_projected") as inner:
                with self.assertRaises(ValueError):
                    intake.review_signed(**{**self.options(),field:"0"*64})
                runner.assert_not_called();inner.assert_not_called()

    def test_signature_failure_prevents_inner_archive_access(self):
        with patch.object(intake.subprocess,"run",return_value=subprocess.CompletedProcess([],2,b"",b"rejected")), \
             patch.object(project,"review_projected") as inner:
            with self.assertRaises(ValueError):intake.review_signed(**self.options())
            inner.assert_not_called()

    def test_exact_typed_verifier_report_is_required(self):
        original=self.review.copy()
        for field,value in (("archive_digest_verified",False),("declared_archive_members",37.0),
                            ("install_authorized",True),("archive_bytes",True),
                            ("trusted_key_sha256","0"*64),("inner_archive_inventory_verified",True)):
            self.review={**original,field:value};self.events=[]
            with self.subTest(field=field),patch.object(project,"review_projected") as inner, \
                 patch.object(intake.subprocess,"run",side_effect=self.verifier):
                with self.assertRaises(ValueError):intake.review_signed(**self.options())
                inner.assert_not_called()

    def test_inner_review_failure_is_not_success(self):
        with patch.object(intake.subprocess,"run",side_effect=self.verifier), \
             patch.object(project,"review_projected",side_effect=ValueError("wrong inner lock")):
            with self.assertRaises(ValueError):intake.review_signed(**self.options())

    def test_nonwindows_stage_refuses_without_reading_or_running_inputs(self):
        with patch.object(intake.sys,"platform","darwin"),patch.object(intake,"review_signed") as review:
            with self.assertRaises(ValueError):
                intake.native_stage(**self.options(),runtime_root=self.root/"missing-runtime",
                                    fixture_root=self.root/"missing-fixture",acknowledged=True)
            review.assert_not_called()

    def test_windows_stage_requires_external_review_acknowledgment(self):
        with patch.object(intake.sys,"platform","win32"),patch.object(qa,"non_elevated_windows") as guard:
            with self.assertRaises(ValueError):
                intake.native_stage(**self.options(),runtime_root=self.root/"missing-runtime",
                                    fixture_root=self.root/"missing-fixture",acknowledged=False)
            guard.assert_not_called()

    def test_isolated_cli_loads_only_reviewed_helpers(self):
        import sys
        source = Path(intake.__file__).resolve()
        run = subprocess.run([sys.executable,"-I","-B",str(source),"--help"],
                             capture_output=True,timeout=30)
        self.assertEqual(run.returncode,0,run.stderr)
        self.assertIn(b"--descriptor-sha256",run.stdout)
        other = self.root/"isolated"
        other.mkdir()
        for name in ("stage_windows_selected.py","windows_offline_qa.py","project_windows_selected.py"):
            data=(source.parent/name).read_bytes()
            if name=="project_windows_selected.py":
                data+=b"\n# changed helper"
            (other/name).write_bytes(data)
        run=subprocess.run([sys.executable,"-I","-B",str(other/source.name),"--help"],
                           capture_output=True,timeout=30)
        self.assertEqual(run.returncode,2,run.stderr)
        self.assertEqual(run.stdout,b"")
        self.assertIn(b"isolated helper digest mismatch",run.stderr)

    def test_receipt_publication_refuses_existing_result(self):
        destination=self.root/"private-stage"
        destination.mkdir()
        intake.publish_receipt(destination,{"status":"original"})
        result=destination/intake.RECEIPT
        original=result.read_bytes()
        with self.assertRaises(FileExistsError):
            intake.publish_receipt(destination,{"status":"replacement"})
        self.assertEqual(result.read_bytes(),original)
        self.assertEqual(list(destination.iterdir()),[result])

    def test_symlinked_verifier_is_rejected_before_execution(self):
        link=self.root/"linked-verifier";link.symlink_to(self.exe)
        with patch.object(intake.subprocess,"run") as runner:
            with self.assertRaises(ValueError):intake.review_signed(**{**self.options(),"verifier":link})
            runner.assert_not_called()


if __name__=="__main__":
    unittest.main()
