"""Exercise the unified selector against an extracted, reviewed build 5 catalogue."""
import json
from pathlib import Path
import sys
import unittest

import android_build5 as build
from mobile_tv_selected_handoff import canonical, sha, validate
from unified_selected_handoff import select, verify


class Catalogue(unittest.TestCase):
    def test_selected_package(self):
        source = (root / "manifest.json").read_bytes()
        rows = build.entries(source)
        self.assertEqual(len(rows), 6)
        self.assertTrue(build.matches_release("org.tocministries.rdc.mobile", 5, "0.1.4",
                                             sha((root / "TOC-Ministries-Android.der").read_bytes())))
        with self.assertRaises(ValueError):
            build.entries(source + b" ")
        # The unified selector checks both catalogue digests but reads only mobile.
        catalogues = {"desktop": b"{}", "mobile_tv": canonical({
            "schema": 1, "scope": "private_mobile_tv_qa_catalogue", "entries": rows})}
        pins = {key: sha(value) for key, value in catalogues.items()}
        for row in rows:
            with self.subTest(arch=row["arch"], variant=row["variant"]):
                req = build.request(row["arch"], 26, row["variant"].removeprefix("build5_"))
                manifest = select(req, catalogues, pins)
                self.assertEqual(json.loads(manifest)["artifact"], row)
                name = row["name"]
                apk = (root / name).read_bytes()
                result = verify(req, manifest, sha(manifest), {name: apk})
                self.assertEqual(result["file_count"], 1)
                self.assertFalse(result["install_authorized"])
                self.assertFalse(result["native_install_verified"])
                for payload in ({name: apk[:-1]}, {name: apk, "extra.apk": apk}):
                    with self.assertRaises(ValueError):
                        verify(req, manifest, sha(manifest), payload)
                for change in ({"sha256": "0"*64}, {"name": "MobileLab.apk"},
                               {"receipt_sha256": "0"*64}, {"bytes": len(apk)+1}):
                    with self.assertRaises(ValueError):
                        validate(row | change)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("Pass the extracted android-build-5 directory")
    root = Path(sys.argv.pop())
    unittest.main(verbosity=2)
