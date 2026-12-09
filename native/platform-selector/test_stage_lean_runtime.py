"""Opt-in lean staging contracts, no installation or network in unit tests."""
import hashlib
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
import stage_lean_runtime as lean

class LeanTests(unittest.TestCase):
    def test_bootstrap_and_locked_commands_never_compile_bytecode(self):
        py=Path("/private/fixture/venv/bin/python")
        wheel=Path("/private/verified/pip-26.2.1-py3-none-any.whl")
        files=Path("/private/fixture/verified-files")
        lock=wheel.parent/"bootstrap.lock"
        args=lean.bootstrap_command(py,wheel,lock)
        self.assertEqual(args[:3],[str(py),"-I","-B"])
        for flag in ("--no-compile","--no-index","--no-deps","--require-hashes","--no-cache-dir","--only-binary=:all:"):
            self.assertIn(flag,args)
        self.assertEqual(args[args.index("--find-links")+1],str(wheel.parent))
        self.assertEqual(args[-2:],["-r",str(lock)])
        self.assertEqual(args.count(str(wheel)),1)
        self.assertEqual(lean.bootstrap_requirement(wheel,"a"*64),
                         "pip==26.2.1 --hash=sha256:"+"a"*64)
        with self.assertRaises(ValueError):
            lean.bootstrap_requirement(wheel,"not-a-digest")
        args=lean.install_command(py,files,files/"native.lock")
        self.assertEqual(args[:3],[str(py),"-I","-B"])
        for flag in ("--no-compile","--no-index","--require-hashes","--no-cache-dir","--only-binary=:all:"):
            self.assertIn(flag,args)
        self.assertNotIn("--no-deps",args)

    def test_bootstrap_pin_and_name_fail_closed(self):
        with tempfile.TemporaryDirectory() as root:
            path=Path(root).resolve()/"pip-26.2.1-py3-none-any.whl"
            raw=b"synthetic pip wheel"
            path.write_bytes(raw)
            pin=hashlib.sha256(raw).hexdigest()
            self.assertEqual(lean.verify_bootstrap(path,pin),raw)
            with self.assertRaises(ValueError):
                lean.verify_bootstrap(path,"0"*64)
            renamed=path.with_name("other.whl");renamed.write_bytes(raw)
            with self.assertRaises(ValueError):
                lean.verify_bootstrap(renamed,pin)

    def test_bytecode_inventory_does_not_follow_links(self):
        with tempfile.TemporaryDirectory() as root:
            path=Path(root).resolve()
            cache=path/"package"/"__pycache__";cache.mkdir(parents=True)
            (cache/"module.cpython-314.pyc").write_bytes(b"123456")
            (cache/"other.txt").write_bytes(b"other")
            (path/"link.pyc").symlink_to(cache/"module.cpython-314.pyc")
            self.assertEqual(lean.bytecode_inventory(path),{"files":1,"bytes":6})

    def test_bytecode_inventory_catches_flat_legacy_pyc(self):
        with tempfile.TemporaryDirectory() as root:
            site = Path(root).resolve()
            (site / "legacy.pyc").write_bytes(b"abc")
            cache = site / "package" / "__pycache__"
            cache.mkdir(parents=True)
            (cache / "module.cpython-314.pyc").write_bytes(b"xyz12")
            self.assertEqual(lean.bytecode_inventory(site), {"files": 2, "bytes": 8})

    def test_wrong_manifest_pin_never_creates_stage(self):
        with tempfile.TemporaryDirectory() as root:
            path=Path(root).resolve();bundle=path/"bundle";bundle.mkdir()
            (bundle/"files").mkdir();(bundle/"manifest.json").write_text("{}")
            parent=path/"rdc-runtime-fixture-lean";parent.mkdir(mode=0o700)
            dest=parent/"native"
            with patch.object(lean,"actual_host",return_value={"os":"macos","arch":"arm64","version":[26,6,2],"python":[3,14,7]}):
                with self.assertRaises(ValueError):
                    lean.stage_lean(bundle=bundle,manifest_pin="0"*64,release_id="native",
                        destination=dest,verifier=path/"verifier",verifier_pin="1"*64,
                        signature=path/"signature",public_key=path/"key",key_pin="2"*64,
                        bootstrap_wheel=path/"pip.whl",bootstrap_pin="3"*64,base_python_pin="4"*64)
            self.assertFalse(dest.exists())

if __name__=="__main__":unittest.main()
