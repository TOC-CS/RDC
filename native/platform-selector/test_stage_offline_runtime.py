"""Contract tests for exact offline lock scopes, no package installation."""
import hashlib
import tempfile
import unittest
import zipfile
from pathlib import Path
from stage_offline_runtime import locked_versions

class LockScopeTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory(prefix="rdc-lock-scope-")
        self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name)
        self.wheel="rdc_agent_workspace-0.1.0a8-py3-none-any.whl"
        self.dep="example-1.0-py3-none-any.whl"
        self.files=[]
        for name,package,version in [(self.wheel,"rdc-agent-workspace","0.1.0a8"),(self.dep,"example","1.0")]:
            f=self.root/name
            with zipfile.ZipFile(f,"w") as z:
                z.writestr(package+".dist-info/METADATA",f"Name: {package}\nVersion: {version}\n\n")
            self.files.append({"name":name,"sha256":hashlib.sha256(f.read_bytes()).hexdigest(),"bytes":f.stat().st_size})
    def lock(self,rdc_extra="",dependency_extra=""):
        text=(f"rdc-agent-workspace{rdc_extra}==0.1.0a8 --hash=sha256:{self.files[0]['sha256']}\n"
              f"example{dependency_extra}==1.0 --hash=sha256:{self.files[1]['sha256']}\n")
        (self.root/"runtime.lock").write_text(text)
        return {"release":{"wheel":self.wheel,"lock":"runtime.lock"},"files":[*self.files,{"name":"runtime.lock"}]}
    def test_core_only(self):
        versions,scope=locked_versions(self.root,self.lock())
        self.assertEqual(scope,"core")
        self.assertEqual(versions,{"rdc-agent-workspace":"0.1.0a8","example":"1.0"})
    def test_core_v2(self):
        versions,scope=locked_versions(self.root,self.lock("[v2]"))
        self.assertEqual(scope,"core+v2")
        self.assertEqual(len(versions),2)
    def test_extra_scope_cannot_be_moved_to_dependency(self):
        with self.assertRaises(ValueError):locked_versions(self.root,self.lock("","[v2]"))
        with self.assertRaises(ValueError):locked_versions(self.root,self.lock("[other]"))
    def test_verified_lock_can_include_exact_bootstrap_pip(self):
        chosen=self.lock("[v2]")
        pip=self.root/"pip-26.2.1-py3-none-any.whl"
        with zipfile.ZipFile(pip,"w") as z:
            z.writestr("pip.dist-info/METADATA","Name: pip\nVersion: 26.2.1\n\n")
        digest=hashlib.sha256(pip.read_bytes()).hexdigest()
        chosen["files"].append({"name":pip.name,"sha256":digest,"bytes":pip.stat().st_size})
        with (self.root/"runtime.lock").open("a",encoding="ascii") as out:
            out.write("pip==26.2.1 --hash=sha256:"+digest+"\n")
        versions,scope=locked_versions(self.root,chosen)
        self.assertEqual(scope,"core+v2")
        self.assertEqual(versions["pip"],"26.2.1")
        self.assertEqual(len(versions),3)

    def test_wrong_lock_digest(self):
        chosen=self.lock()
        f=self.root/"runtime.lock"
        f.write_text(f.read_text().replace(self.files[0]["sha256"],"0"*64))
        with self.assertRaises(ValueError):locked_versions(self.root,chosen)

if __name__=="__main__":unittest.main()
