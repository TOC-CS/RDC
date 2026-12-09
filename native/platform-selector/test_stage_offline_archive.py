"""Synthetic archive admission tests; no runtime or network execution."""
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import stage_offline_archive as intake


def sha(data):
    return hashlib.sha256(data).hexdigest()


def packed(entries):
    data = io.BytesIO()
    with gzip.GzipFile(fileobj=data, mode="wb", mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w") as archive:
            for name, payload in entries:
                if isinstance(name, tarfile.TarInfo):
                    info = name
                else:
                    info = tarfile.TarInfo(name)
                    info.size = len(payload)
                    info.mode = 0o644
                archive.addfile(info, io.BytesIO(payload))
    return data.getvalue()


class ArchiveIntakeTests(unittest.TestCase):
    def setUp(self):
        self.host = {"os": "macos", "arch": "arm64", "version": [26, 6, 2], "python": [3, 14, 7]}
        self.payload = {name: name.encode() for name in ("base.whl", "base.lock", "native.whl", "native.lock", "shared.whl")}
        self.manifest = {
            "schema": 1, "scope": "offline_runtime_development_candidate",
            "host": self.host,
            "files": [{"name": n, "bytes": len(d), "sha256": sha(d)} for n, d in self.payload.items()],
            "releases": [
                {"id": "baseline", "revision": "a"*40, "wheel": "base.whl", "lock": "base.lock",
                 "files": ["base.whl", "base.lock", "shared.whl"]},
                {"id": "native", "revision": "b"*40, "wheel": "native.whl", "lock": "native.lock",
                 "files": ["native.whl", "native.lock", "shared.whl"]},
            ],
            "publisher_identity_verified": False, "production_release_qualified": False,
        }
        self.raw_manifest = json.dumps(self.manifest).encode()
        here = Path(__file__).parent
        self.entries = [
            ("bundle/manifest.json", self.raw_manifest),
            ("bundle/README.txt", b"Development only."),
            ("bundle/offline_bundle.py", (here/"offline_bundle.py").read_bytes()),
            ("bundle/stage_offline_runtime.py", (here/"stage_offline_runtime.py").read_bytes()),
        ] + [("bundle/files/"+n, d) for n, d in self.payload.items()]

    def inspect(self, entries=None, host=None, release="baseline"):
        raw = packed(self.entries if entries is None else entries)
        return intake.verify_archive_bytes(raw, sha(raw), sha(self.raw_manifest), release, host)

    def test_verified_selection_and_complete_inventory(self):
        files, choice = self.inspect()
        self.assertEqual(set(files), {n for n, _ in self.entries})
        self.assertEqual(choice["release"], self.manifest["releases"][0])
        self.assertIs(choice["production_release_qualified"], False)
        self.assertEqual(self.inspect(release="native")[1]["release"]["id"], "native")

    def test_independent_pins_and_exact_host(self):
        raw = packed(self.entries)
        for ap, mp in [("0"*64, sha(self.raw_manifest)), (sha(raw), "0"*64), (sha(raw).upper(), sha(self.raw_manifest))]:
            with self.subTest(ap=ap, mp=mp), self.assertRaises(ValueError):
                intake.verify_archive_bytes(raw, ap, mp, "baseline", self.host)
        with self.assertRaises(ValueError):
            self.inspect(host={**self.host, "arch": "x86_64"})
        with self.assertRaises(ValueError):
            self.inspect(release="unknown")

    def test_reject_modified_unselected_payload_and_wrappers(self):
        for name in ("bundle/files/native.whl", "bundle/stage_offline_runtime.py", "bundle/offline_bundle.py"):
            with self.subTest(name=name), self.assertRaises(ValueError):
                self.inspect([(n, d+b"!" if n==name else d) for n,d in self.entries])

    def test_reject_missing_extra_duplicate_case_alias_and_traversal(self):
        for entries in (
            self.entries[:-1], self.entries+[("bundle/files/extra.whl", b"x")],
            self.entries+[self.entries[-1]], self.entries+[("bundle/files/BASE.whl", b"x")],
            self.entries+[("bundle/files/../escape.whl", b"x")],
            self.entries+[("/bundle/files/abs.whl", b"x")],
            self.entries+[("bundle//files/extra.whl", b"x")],
        ):
            with self.subTest(count=len(entries)), self.assertRaises(ValueError):
                self.inspect(entries)

    def test_reject_link_directory_and_special_entries(self):
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.DIRTYPE, tarfile.FIFOTYPE):
            link = tarfile.TarInfo("bundle/files/base.whl")
            link.type = kind
            link.linkname = "bundle/files/shared.whl"
            entries = [(link,b"") if n=="bundle/files/base.whl" else (n,d) for n,d in self.entries]
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                self.inspect(entries)

    def test_corrupt_gzip_rejected(self):
        for raw in (b"bad archive", packed(self.entries)[:-8]):
            with self.subTest(size=len(raw)), self.assertRaises(ValueError):
                intake.verify_archive_bytes(raw, sha(raw), sha(self.raw_manifest), "baseline")

    def test_host_mismatch_and_existing_destination_do_not_mutate(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            fixture = root/"rdc-runtime-fixture-intake"
            fixture.mkdir(mode=0o700)
            source = root/"input.tar.gz"
            raw = packed(self.entries)
            source.write_bytes(raw)
            args = (source,sha(raw),sha(self.raw_manifest),"baseline",fixture)
            with patch.object(intake,"actual_host",return_value={**self.host,"arch":"x86_64"}):
                with self.assertRaises(ValueError):
                    intake.stage_archive(*args)
            self.assertEqual(list(fixture.iterdir()), [])
            existing = fixture/"baseline"
            existing.mkdir()
            sentinel = existing/"preserve"
            sentinel.write_bytes(b"original")
            with patch.object(intake,"actual_host",return_value=self.host):
                with self.assertRaises(ValueError):
                    intake.stage_archive(*args)
            self.assertEqual(sentinel.read_bytes(),b"original")
            self.assertEqual(list(fixture.iterdir()),[existing])

    def test_failed_stage_retained_and_no_automatic_reentry(self):
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp).resolve()
            fixture=root/"rdc-runtime-fixture-failed"
            fixture.mkdir(mode=0o700)
            archive=root/"input.tar.gz"
            raw=packed(self.entries)
            archive.write_bytes(raw)
            args=(archive,sha(raw),sha(self.raw_manifest),"baseline",fixture)
            with patch.object(intake,"actual_host",return_value=self.host), patch.object(intake.subprocess,"run",return_value=subprocess.CompletedProcess([],2)) as run:
                with self.assertRaises(ValueError):
                    intake.stage_archive(*args)
                self.assertEqual(run.call_count,1)
                self.assertTrue((fixture/"archive-input-baseline"/"bundle"/"manifest.json").is_file())
                self.assertFalse((fixture/"baseline"/"stage-receipt.json").exists())
                with self.assertRaises(ValueError):
                    intake.stage_archive(*args)
                self.assertEqual(run.call_count,1)


    def test_exact_long_pax_payload_name_is_supported(self):
        # The existing Linux wheel filename is longer than a classic tar
        # name field. Python tarfile encodes it using PAX path metadata.
        long_name = "websockets-17.4-cp314-cp314-manylinux1_x86_64.manylinux_2_28_x86_64.manylinux_2_5_x86_64.whl"
        payload = b"pinned long-name wheel"
        self.manifest["files"].append({"name": long_name, "bytes": len(payload), "sha256": sha(payload)})
        self.manifest["releases"][0]["files"].append(long_name)
        self.raw_manifest = json.dumps(self.manifest).encode()
        entries = [(n,self.raw_manifest if n=="bundle/manifest.json" else d) for n,d in self.entries]
        entries.append(("bundle/files/"+long_name,payload))
        files, choice = self.inspect(entries)
        self.assertEqual(files["bundle/files/"+long_name], payload)
        self.assertIn(long_name,choice["release"]["files"])

    def test_pax_metadata_other_than_exact_safe_path_rejected(self):
        for headers in (
            {"mtime":"1.5"},
            {"path":"bundle/files/base.whl","size":"8"},
            {"path":"bundle/files/../base.whl"},
            {"path":"/bundle/files/base.whl"},
            {"path":"bundle/files/BASE.whl"},
            {"path":"bundle/files/shared.whl"},
        ):
            member=tarfile.TarInfo("bundle/files/base.whl")
            data=self.payload["base.whl"]
            member.size=len(data)
            member.pax_headers=headers
            entries=[(member,d) if n=="bundle/files/base.whl" else (n,d) for n,d in self.entries]
            with self.subTest(headers=headers),self.assertRaises(ValueError):
                self.inspect(entries)
