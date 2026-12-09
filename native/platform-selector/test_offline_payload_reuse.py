"""Independent missing-only delivery and endpoint assembly contracts."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest

from offline_payload_reuse import plan_reuse, assemble_bundle
from project_offline_release import project_release, requested_payloads
import test_project_offline_release as projection_tests


def sha(data):
    return hashlib.sha256(data).hexdigest()


class ReuseTests(unittest.TestCase):
    def setUp(self):
        # Reuse the existing synthetic two-release archive input.
        fixture = projection_tests.ProjectionTests()
        fixture.setUp()
        self.host = fixture.host
        self.archive, self.report = project_release(
            fixture.archive, sha(fixture.archive), sha(fixture.manifest), "native", self.host)
        from stage_offline_archive import verify_archive_bytes
        entries, self.chosen = verify_archive_bytes(
            self.archive, self.report["archive_sha256"], self.report["manifest_sha256"], "native", self.host)
        self.manifest = entries["bundle/manifest.json"]
        self.pin = sha(self.manifest)
        self.payload = {s["name"]: entries["bundle/files/"+s["name"]] for s in self.chosen["files"]}
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name).resolve()
        self.cache = root/"cache"
        self.delivery = root/"delivery"
        self.fixture = root/"rdc-runtime-fixture-reuse"
        for path in (self.cache, self.delivery, self.fixture):
            path.mkdir(mode=0o700)
        (self.cache/"shared.whl").write_bytes(self.payload["shared.whl"])
        (self.cache/"unrelated.whl").write_bytes(b"not selected")

    def plan(self, raw=None, pin=None, host=None):
        return plan_reuse(self.manifest if raw is None else raw, self.pin if pin is None else pin,
                          "native", self.host if host is None else host, self.cache)

    def serve(self, request):
        return requested_payloads(self.archive, self.report["archive_sha256"], self.pin,
                                  "native", self.host, request)

    def deliver(self):
        plan = self.plan()
        for name, data in self.serve(plan["request"]).items():
            (self.delivery/name).write_bytes(data)
        return plan

    def assemble(self):
        return assemble_bundle(self.manifest, self.pin, "native", self.host,
                               self.cache, self.delivery, self.fixture)

    def test_exact_missing_request_and_selected_only_assembly(self):
        plan = self.deliver()
        self.assertEqual(plan["reuse_file_count"], 1)
        self.assertEqual(plan["missing_file_count"], 2)
        self.assertEqual({s["name"] for s in plan["request"]["files"]}, {"other.whl","other.lock"})
        self.assertEqual(plan["request"]["manifest_sha256"], self.pin)
        self.assertNotIn("unrelated.whl", json.dumps(plan))
        result = self.assemble()
        bundle = self.fixture/"reuse-input-native"/"bundle"
        self.assertEqual(set(x.name for x in bundle.iterdir()), {"manifest.json","files"})
        self.assertEqual((bundle/"manifest.json").read_bytes(), self.manifest)
        self.assertEqual({p.name:p.read_bytes() for p in (bundle/"files").iterdir()},self.payload)
        self.assertEqual(result["verified_payload_files"], 3)
        self.assertEqual(result["reused_payload_files"], 1)
        self.assertEqual(result["delivered_payload_files"], 2)
        self.assertFalse(result["stage_completed"])
        self.assertFalse(result["install_authorized"])
        self.assertFalse(result["production_release_qualified"])
        self.assertEqual((self.cache/"shared.whl").read_bytes(),self.payload["shared.whl"])
        self.assertEqual({p.name for p in self.delivery.iterdir()},{"other.whl","other.lock"})

    def test_bad_cache_bytes_and_symlinks_are_missing_not_trusted(self):
        (self.cache/"shared.whl").write_bytes(b"corrupt")
        self.assertEqual(self.plan()["missing_file_count"],3)
        (self.cache/"shared.whl").unlink()
        outside = self.cache.parent/"outside"
        outside.write_bytes(self.payload["shared.whl"])
        (self.cache/"shared.whl").symlink_to(outside)
        self.assertEqual(self.plan()["missing_file_count"],3)
        self.assertEqual(outside.read_bytes(),self.payload["shared.whl"])

    def test_stale_cache_after_plan_rejected_before_mutation(self):
        self.deliver()
        (self.cache/"shared.whl").write_bytes(b"changed")
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertEqual(list(self.fixture.iterdir()),[])

    def test_wrong_or_extra_delivery_rejected_before_mutation(self):
        self.deliver()
        (self.delivery/"other.whl").write_bytes(b"wrong")
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertEqual(list(self.fixture.iterdir()),[])
        (self.delivery/"other.whl").write_bytes(self.payload["other.whl"])
        (self.delivery/"unrelated.whl").write_bytes(b"extra")
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertEqual(list(self.fixture.iterdir()),[])

    def test_request_is_bound_to_exact_selected_manifest_and_specs(self):
        plan = self.plan()
        request = plan["request"]
        for bad in ({**request,"manifest_sha256":"0"*64},
                    {**request,"release":"baseline"},
                    {**request,"files":request["files"]+[request["files"][0]]},
                    {**request,"files":[{**request["files"][0],"name":"../outside.whl"}]},
                    {**request,"files":[{**request["files"][0],"bytes":True}]},
                    {**request,"files":[{**request["files"][0],"sha256":"0"*64}]},
                    {**request,"extra":"catalog"}):
            with self.subTest(bad=bad),self.assertRaises(ValueError):
                self.serve(bad)

    def test_wrong_host_pin_and_multi_release_manifest_rejected(self):
        with self.assertRaises(ValueError): self.plan(pin="0"*64)
        with self.assertRaises(ValueError): self.plan(host={**self.host,"arch":"x86_64"})
        fixture=projection_tests.ProjectionTests();fixture.setUp()
        with self.assertRaises(ValueError):
            self.plan(raw=fixture.manifest,pin=sha(fixture.manifest))

    def test_no_clobber_or_symlink_delivery(self):
        self.deliver()
        outside=self.delivery.parent/"outside"
        outside.write_bytes(self.payload["other.whl"])
        (self.delivery/"other.whl").unlink()
        (self.delivery/"other.whl").symlink_to(outside)
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertEqual(list(self.fixture.iterdir()),[])
        (self.delivery/"other.whl").unlink()
        (self.delivery/"other.whl").write_bytes(self.payload["other.whl"])
        self.assemble()
        original=(self.fixture/"reuse-input-native"/"bundle"/"manifest.json").read_bytes()
        with self.assertRaises(ValueError):
            self.assemble()
        self.assertEqual((self.fixture/"reuse-input-native"/"bundle"/"manifest.json").read_bytes(),original)

    def test_full_cache_needs_no_delivery_and_no_unselected_files(self):
        for name,data in self.payload.items():
            (self.cache/name).write_bytes(data)
        plan=self.plan()
        self.assertEqual(plan["request"]["files"],[])
        self.assertEqual(self.serve(plan["request"]),{})
        result=self.assemble()
        self.assertEqual(result["delivered_payload_files"],0)
        self.assertEqual(result["reused_payload_files"],3)
