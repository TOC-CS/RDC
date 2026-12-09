"""First-install bootstrap inventory tests, no runtime execution."""
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
import zipfile

from first_install_review import read_bootstrap

def sha(data):return hashlib.sha256(data).hexdigest()

class BootstrapTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name).resolve()
        self.host={"os":"macos","arch":"arm64","version":[26,6,2],"python":[3,14,7]}
        (self.root/"files").mkdir()
        (self.root/"helpers").mkdir()
        self.doc={"schema":1,"scope":"selected_manifest_verifier_bootstrap_development","host":self.host,
                  "wheels":[],"helpers":[]}
        for name,version in (("cryptography","50.0.2"),("cffi","2.1.1"),("pycparser","3.12")):
            fn=f"{name}-{version}-py3-none-any.whl"
            out=io.BytesIO()
            with zipfile.ZipFile(out,"w") as z:
                z.writestr(f"{name}-{version}.dist-info/METADATA",f"Name: {name}\nVersion: {version}\n")
            data=out.getvalue();(self.root/"files"/fn).write_bytes(data)
            self.doc["wheels"].append({"name":fn,"distribution":name,"version":version,
                                      "bytes":len(data),"sha256":sha(data)})
        for name in ("offline_bundle.py","stage_offline_runtime.py","offline_payload_reuse.py","review_selected_manifest.py"):
            data=Path(__file__).with_name(name).read_bytes()
            (self.root/"helpers"/name).write_bytes(data)
            self.doc["helpers"].append({"name":name,"bytes":len(data),"sha256":sha(data)})
        self.raw=json.dumps(self.doc).encode()
        (self.root/"bootstrap.json").write_bytes(self.raw)
        self.pin=sha(self.raw)

    def rewrite(self):
        data=json.dumps(self.doc).encode()
        (self.root/"bootstrap.json").write_bytes(data)
        return sha(data)

    def test_exact_minimal_bootstrap(self):
        result=read_bootstrap(self.root,self.pin,self.host)
        self.assertEqual(result["host"],self.host)
        self.assertEqual(set(result["versions"]),{"cryptography","cffi","pycparser"})
        self.assertEqual(len(result["wheels"]),3)
        self.assertEqual(len(result["helpers"]),4)

    def test_wrong_pin_and_wrong_host(self):
        with self.assertRaises(ValueError):read_bootstrap(self.root,"0"*64,self.host)
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.pin,{**self.host,"arch":"x86_64"})

    def test_tampered_dependency_and_helper(self):
        for folder,rows in (("files",self.doc["wheels"]),("helpers",self.doc["helpers"])):
            path=self.root/folder/rows[0]["name"];before=path.read_bytes()
            path.write_bytes(b"changed")
            with self.assertRaises(ValueError):read_bootstrap(self.root,self.pin,self.host)
            path.write_bytes(before)

    def test_no_extra_or_missing_files(self):
        extra=self.root/"files"/"extra.whl";extra.write_bytes(b"extra")
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.pin,self.host)
        extra.unlink()
        (self.root/"helpers"/self.doc["helpers"][0]["name"]).unlink()
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.pin,self.host)

    def test_reject_duplicate_and_unapproved_distribution(self):
        orig=self.doc["wheels"].copy()
        self.doc["wheels"]=[orig[0],orig[0],orig[2]]
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.rewrite(),self.host)
        self.doc["wheels"]=[{**orig[0],"distribution":"rdc-agent-workspace"},*orig[1:]]
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.rewrite(),self.host)

    def test_reject_symlink_and_mismatched_metadata(self):
        row=self.doc["wheels"][0];path=self.root/"files"/row["name"]
        before=path.read_bytes();outside=self.root.parent/("outside-"+self.root.name)
        outside.write_bytes(before);self.addCleanup(outside.unlink)
        path.unlink();path.symlink_to(outside)
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.pin,self.host)
        path.unlink()
        out=io.BytesIO()
        with zipfile.ZipFile(out,"w") as z:z.writestr("wrong.dist-info/METADATA","Name: wrong\nVersion: 1\n")
        data=out.getvalue();path.write_bytes(data)
        row.update(bytes=len(data),sha256=sha(data))
        with self.assertRaises(ValueError):read_bootstrap(self.root,self.rewrite(),self.host)
