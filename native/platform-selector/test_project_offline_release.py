"""Target-only delivery contracts. No native install or network operation."""
import hashlib
import json
import tempfile
import unittest
from pathlib import Path

from project_offline_release import project_release, publish_new
from stage_offline_archive import verify_archive_bytes
from test_stage_offline_archive import packed


def sha(data):
    return hashlib.sha256(data).hexdigest()


class ProjectionTests(unittest.TestCase):
    def setUp(self):
        self.host = {"os": "macos", "arch": "arm64", "version": [26, 6, 2], "python": [3, 14, 7]}
        self.files = {"base.whl": b"baseline wheel", "base.lock": b"baseline lock",
                      "other.whl": b"unselected wheel", "other.lock": b"unselected lock",
                      "shared.whl": b"shared dependency"}
        self.doc = {
            "schema": 1, "scope": "offline_runtime_development_candidate",
            "host": self.host,
            "files": [{"name": n, "bytes": len(v), "sha256": sha(v)} for n, v in self.files.items()],
            "releases": [
                {"id": "baseline", "revision": "a"*40, "wheel": "base.whl", "lock": "base.lock",
                 "files": ["shared.whl", "base.whl", "base.lock"]},
                {"id": "native", "revision": "b"*40, "wheel": "other.whl", "lock": "other.lock",
                 "files": ["shared.whl", "other.whl", "other.lock"]},
            ],
            "publisher_identity_verified": False, "production_release_qualified": False,
        }
        self.manifest = json.dumps(self.doc).encode()
        root = Path(__file__).parent
        self.entries = [
            ("bundle/manifest.json", self.manifest),
            ("bundle/README.txt", b"Original engineering notes about both variants and unselected wheel."),
            ("bundle/offline_bundle.py", (root/"offline_bundle.py").read_bytes()),
            ("bundle/stage_offline_runtime.py", (root/"stage_offline_runtime.py").read_bytes()),
        ] + [("bundle/files/"+n, v) for n, v in self.files.items()]
        self.archive = packed(self.entries)

    def project(self, release="baseline", host=None, raw=None, pin=None, manifest_pin=None):
        data = self.archive if raw is None else raw
        return project_release(data, sha(data) if pin is None else pin,
                               sha(self.manifest) if manifest_pin is None else manifest_pin,
                               release, self.host if host is None else host)

    def test_exact_selected_release_and_payload_only(self):
        for rid in ("baseline", "native"):
            artifact, result = self.project(rid)
            entries, selected = verify_archive_bytes(artifact, result["archive_sha256"],
                                                    result["manifest_sha256"], rid, self.host)
            release = next(r for r in self.doc["releases"] if r["id"] == rid)
            self.assertEqual(selected["release"], release)
            self.assertEqual(set(entries), {"bundle/manifest.json", "bundle/README.txt",
                                            "bundle/offline_bundle.py", "bundle/stage_offline_runtime.py"}
                             | {"bundle/files/"+n for n in release["files"]})
            projected = json.loads(entries["bundle/manifest.json"])
            self.assertEqual(projected["releases"], [release])
            self.assertEqual({r["name"] for r in projected["files"]}, set(release["files"]))
            for n in release["files"]:
                self.assertEqual(entries["bundle/files/"+n], self.files[n])
            for n in ("bundle/offline_bundle.py", "bundle/stage_offline_runtime.py"):
                self.assertEqual(entries[n], dict(self.entries)[n])
            self.assertNotIn(b"Original engineering notes", entries["bundle/README.txt"])
            self.assertFalse(result["full_catalog_included"])
            self.assertFalse(result["install_authorized"])
            self.assertFalse(result["production_release_qualified"])
            self.assertEqual(result["selected_payload_files"], 3)
            self.assertEqual(result["excluded_payload_files"], 2)

    def test_deterministic_output_and_pin_separation(self):
        a, r = self.project()
        b, s = self.project()
        self.assertEqual(a, b)
        self.assertEqual(r, s)
        self.assertNotEqual(r["archive_sha256"], sha(self.archive))
        self.assertNotEqual(r["manifest_sha256"], sha(self.manifest))
        self.assertEqual(r["source_archive_sha256"], sha(self.archive))
        self.assertEqual(r["source_manifest_sha256"], sha(self.manifest))
        self.assertEqual(r["archive_sha256"], sha(a))

    def test_explicit_fast_compression_preserves_exact_tar_and_manifest(self):
        import gzip
        legacy, prior = self.project("native")
        fast, report = project_release(self.archive, sha(self.archive),
            sha(self.manifest), "native", self.host, compression_level=1)
        self.assertEqual(gzip.decompress(fast), gzip.decompress(legacy))
        self.assertEqual(report["manifest_sha256"], prior["manifest_sha256"])
        self.assertEqual(report["compression_level"], 1)
        self.assertFalse(report["full_catalog_included"])
        for invalid in (0, 10, True, "1"):
            with self.subTest(level=invalid), self.assertRaises(ValueError):
                project_release(self.archive, sha(self.archive), sha(self.manifest),
                    "native", self.host, compression_level=invalid)

    def test_wrong_target_release_and_source_pins_rejected(self):
        for kwargs in ({"host": {**self.host, "arch": "x86_64"}},
                       {"release": "missing"}, {"pin": "0"*64}, {"manifest_pin": "0"*64}):
            with self.subTest(kwargs=kwargs), self.assertRaises(ValueError):
                self.project(**kwargs)

    def test_tampered_unselected_payload_rejected(self):
        raw = packed([(n, v+b"!" if n=="bundle/files/other.whl" else v) for n, v in self.entries])
        with self.assertRaises(ValueError):
            self.project(raw=raw)

    def test_no_catalog_or_unexpected_member_in_source(self):
        raw = packed(self.entries+[("bundle/catalog.json", b"full catalog")])
        with self.assertRaises(ValueError):
            self.project(raw=raw)

    def test_publication_no_overwrite(self):
        artifact, _ = self.project()
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            path = root/"selected.tar.gz"
            publish_new(path, artifact)
            self.assertEqual(path.read_bytes(), artifact)
            with self.assertRaises((ValueError, FileExistsError)):
                publish_new(path, b"other")
            self.assertEqual(path.read_bytes(), artifact)
            self.assertEqual(list(root.iterdir()), [path])
