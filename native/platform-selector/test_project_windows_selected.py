"""Selected Windows package projection: portable synthetic tests only."""
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

import project_windows_selected as selected
import windows_offline_qa as qa

def sha(data):return hashlib.sha256(data).hexdigest()

class ProjectionTests(unittest.TestCase):
    def setUp(self):
        self.t=tempfile.TemporaryDirectory()
        self.addCleanup(self.t.cleanup)
        self.root=Path(self.t.name).resolve()
        self.entries={qa.RUNTIME_NAME:b"runtime",qa.LOCK_NAME:b"lock",
                      "payload/windows_host_probe.py":b"probe",
                      "payload/planned-targets.json":b"central only",
                      "evidence/provenance.json":b"central evidence",
                      "README.txt":b"old readme","manifest.json":b"original"}
        for i in range(32):
            self.entries[f"payload/files/example_{i}-1.0-py3-none-any.whl"]=f"wheel-{i}".encode()
        self.locked={f"pkg{i}":{"version":"1","sha256":"a"*64} for i in range(32)}
        self.runtime={f"file{i}":b"r" for i in range(2208)}
        self.runtime.update({"python.exe":b"exe"})
        self.runtime.pop("file0")
        self.original=sha(self.entries["manifest.json"])
        self.source=qa.ARCHIVE_SHA
        self.src=self.root/"source.zip"
        self.src.write_bytes(b"placeholder")
    def project(self):
        with patch.object(qa,"review_payload",return_value=(self.entries,self.runtime,self.locked)):
            return selected.project(self.src)
    def test_projection_excludes_catalog_and_provenance(self):
        a,desc=self.project()
        b,desc2=self.project()
        self.assertEqual(a,b);self.assertEqual(desc,desc2)
        entries=qa.zip_inventory(a)
        self.assertEqual(len(entries),37)
        self.assertNotIn("payload/planned-targets.json",entries)
        self.assertFalse(any(n.startswith("evidence/") for n in entries))
        for n,d in self.entries.items():
            if n.startswith("payload/files/") or n in (qa.RUNTIME_NAME,"payload/windows_host_probe.py"):
                self.assertEqual(entries[n],d)
        self.assertEqual(desc["archive_sha256"],sha(a))
        self.assertEqual(desc["manifest_sha256"],sha(entries["manifest.json"]))
        self.assertEqual(desc["archive_bytes"],len(a))
        self.assertFalse(desc["native_execution_verified"])
        self.assertFalse(desc["install_authorized"])
    def test_source_review_failure_prevents_projection(self):
        with patch.object(qa,"review_payload",side_effect=ValueError("source rejected")):
            with self.assertRaises(ValueError):selected.project(self.src)
    def test_refuse_extra_or_missing_required_payload(self):
        for change in (lambda e:e.pop(qa.RUNTIME_NAME),
                       lambda e:e.update({"payload/files/unapproved.json":b"x"}),
                       lambda e:e.update({"payload/files/other-1.0-py3-none-any.whl":b"x"})):
            old=dict(self.entries)
            change(self.entries)
            with self.assertRaises(ValueError):self.project()
            self.entries=old
    def test_wrong_archive_pin_and_changed_member_rejected(self):
        raw,desc=self.project()
        with self.assertRaises(ValueError):selected.review_projected(raw,{**desc,"archive_sha256":"0"*64})
        entries=qa.zip_inventory(raw)
        entries[qa.LOCK_NAME]+=b"x"
        changed=selected.encode_zip(entries)
        changed_desc={**desc,"archive_sha256":sha(changed),"archive_bytes":len(changed)}
        with self.assertRaises(ValueError):selected.review_projected(changed,changed_desc)
    def test_no_catalog_even_with_recomputed_outer_digest(self):
        raw,desc=self.project()
        entries=qa.zip_inventory(raw)
        entries["payload/planned-targets.json"]=b"extra"
        changed=selected.encode_zip(entries)
        with self.assertRaises(ValueError):
            selected.review_projected(changed,{**desc,"archive_sha256":sha(changed),"archive_bytes":len(changed)})
    def test_exclusive_publication(self):
        target=self.root/"out.zip"
        selected.publish_new(target,b"one")
        with self.assertRaises(FileExistsError):selected.publish_new(target,b"two")
        self.assertEqual(target.read_bytes(),b"one")

if __name__=="__main__":unittest.main()
