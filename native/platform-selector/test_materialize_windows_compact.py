"""Portable private fixture materialization tests. No actual signature trust."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import hashlib
import json

import test_review_windows_compact_endpoint as fixture
import review_windows_compact_endpoint as endpoint
import materialize_windows_compact as material
import project_windows_compact as c

class MaterializeTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory();self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name).resolve()
        self.f=fixture.EndpointTests()
        self.f.setUp();self.addCleanup(self.f.doCleanups)
        self.raw,self.desc=self.f.archive()
        self.archive=self.root/"compact.zip";self.archive.write_bytes(self.raw)
        self.report,self.runtime,self.wheels=endpoint.review_content(self.raw,self.desc)
        self.report.update(signed_archive_verified=True,scope="windows_x64_signed_compact_endpoint_development_review")
        self.review=patch.object(material,"review_signed_compact",return_value=(self.report,self.runtime,self.wheels))
        self.mock=self.review.start();self.addCleanup(self.review.stop)
        self.dest=self.root/"rdc-runtime-fixture-test";self.dest.mkdir(mode=0o700)

    def call(self):
        return material.materialize(fixture_root=self.dest,archive=self.archive)

    def test_materialization_exact_no_catalog_or_execution(self):
        result=self.call();target=self.dest/"baseline"
        self.assertTrue(result["materialization_completed"])
        self.assertFalse(result["native_windows_execution_verified"])
        self.assertFalse(result["install_authorized"])
        self.assertEqual((target/"runtime"/c.EMBEDDED_PIP).read_bytes(),self.f.pip)
        self.assertEqual((target/"verified-files"/c.PIP_NAME.removeprefix("payload/files/")).read_bytes(),self.f.pip)
        self.assertEqual(len(list((target/"verified-files").glob("*.whl"))),32)
        self.assertEqual((target/"verified-files"/Path(c.qa.LOCK_NAME).name).read_bytes(),self.f.payload[c.qa.LOCK_NAME])
        self.assertEqual(set(p.name for p in target.iterdir()),{"runtime","verified-files","metadata",material.RECEIPT})
        self.assertEqual(json.loads((target/material.RECEIPT).read_bytes()),result)
        self.assertEqual(self.archive.read_bytes(),self.raw)

    def test_reentry_and_wrong_root_refused(self):
        self.call();before=(self.dest/"baseline"/material.RECEIPT).read_bytes()
        with self.assertRaises(ValueError):self.call()
        self.assertEqual((self.dest/"baseline"/material.RECEIPT).read_bytes(),before)
        self.dest=self.root/"wrong-root";self.dest.mkdir(mode=0o700)
        with self.assertRaises(ValueError):self.call()
        self.assertFalse(list(self.dest.iterdir()))

    def test_authentication_failure_and_changed_input_fail_before_writes(self):
        self.mock.side_effect=ValueError("signature refused")
        with self.assertRaises(ValueError):self.call()
        self.assertFalse(list(self.dest.iterdir()))
        self.mock.side_effect=None
        self.archive.write_bytes(self.raw+b"x")
        with self.assertRaises(ValueError):self.call()
        self.assertFalse(list(self.dest.iterdir()))

    def test_write_failure_never_publishes_completed_receipt(self):
        original=material.write_new
        def fail(path,raw):
            if path.name=="python.exe":raise OSError("fixture write failure")
            return original(path,raw)
        with patch.object(material,"write_new",side_effect=fail):
            with self.assertRaises(OSError):self.call()
        self.assertFalse((self.dest/"baseline"/material.RECEIPT).exists())
        with self.assertRaises(ValueError):self.call()

if __name__=="__main__":unittest.main()
