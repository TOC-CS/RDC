"""Compact Windows projection contracts, portable and fixture-only."""
import io
import unittest
import zipfile

import project_windows_compact as compact


class CompactTests(unittest.TestCase):
    def setUp(self):
        self.runtime = {
            "python.exe": b"python",
            "python314.dll": b"dll",
            "LICENSE.txt": b"license",
            "Lib/venv/__init__.py": b"venv",
            compact.EMBEDDED_PIP: b"exact bootstrap",
            "Doc/html/license.html": b"documentation license",
            "Doc/html/copyright.html": b"documentation copyright",
            "Doc/html/index.html": b"manual",
            "Doc/html/_images/demo.png": b"manual image",
            "Doc/other-resource": b"retain unclassified resource",
            "include/Python.h": b"header",
            "DLLs/_socket.pyd": b"socket",
        }

    def test_documentation_projection_preserves_all_other_exact_bytes(self):
        result = compact.runtime_subset(self.runtime)
        self.assertEqual(set(self.runtime) - set(result),
                         {"Doc/html/index.html", "Doc/html/_images/demo.png"})
        self.assertEqual(result, {n: v for n, v in self.runtime.items()
                                 if n not in {"Doc/html/index.html", "Doc/html/_images/demo.png"}})
        self.assertIn("LICENSE.txt", result)
        self.assertIn("Doc/html/license.html", result)
        self.assertIn("Doc/html/copyright.html", result)
        self.assertIn("include/Python.h", result)

    def test_required_components_and_unsafe_paths_refused(self):
        for name in compact.REQUIRED_RUNTIME:
            with self.subTest(name=name), self.assertRaises(ValueError):
                compact.runtime_subset({n:v for n,v in self.runtime.items() if n != name})
        for name in ("Doc/html/../escape", "DLLs/CON", "lib/venv/__init__.py"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                compact.runtime_subset({**self.runtime, name:b"bad"})

    def test_bootstrap_reuse_requires_exact_duplicate(self):
        self.assertEqual(compact.embedded_bootstrap(self.runtime,
                         {compact.PIP_NAME:b"exact bootstrap"}), b"exact bootstrap")
        for payload in ({}, {compact.PIP_NAME:b"changed"}):
            with self.assertRaises(ValueError):
                compact.embedded_bootstrap(self.runtime,payload)

    def test_fast_zip_preserves_payload_and_is_deterministic(self):
        entries={"runtime/compact.zip":b"a"*4096,
                 "payload/files/fixture.whl":b"b"*2048,"manifest.json":b"{}"}
        raw=compact.encode_zip(entries,fast=True)
        self.assertEqual(raw,compact.encode_zip(dict(reversed(list(entries.items()))),fast=True))
        with zipfile.ZipFile(io.BytesIO(raw)) as z:
            self.assertEqual({i.filename:z.read(i) for i in z.infolist()},entries)
            self.assertEqual(z.getinfo("runtime/compact.zip").compress_type,zipfile.ZIP_STORED)
            self.assertEqual(z.getinfo("payload/files/fixture.whl").compress_type,zipfile.ZIP_STORED)
            self.assertEqual(z.getinfo("manifest.json").compress_type,zipfile.ZIP_DEFLATED)

    def test_wrong_outer_inventory_or_bootstrap_duplication_refused(self):
        data={"runtime/compact.zip":b"x","payload/files/fixture.whl":b"y"}
        with self.assertRaises(ValueError):
            compact.encode_zip({**data,"../bad":b"z"},fast=True)
        with self.assertRaises(ValueError):
            compact.encode_zip({"manifest.json":b""},fast=True)
        with self.assertRaises(ValueError):
            compact.encode_zip({"Lib/a":b"a","lib/b":b"b"},fast=True)


if __name__ == "__main__":
    unittest.main()
