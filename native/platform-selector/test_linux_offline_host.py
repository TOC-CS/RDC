"""Exact-host Linux offline development bundle compatibility contracts."""
import copy,hashlib,json,unittest
from offline_bundle import validate_bundle
class LinuxHostTests(unittest.TestCase):
    def setUp(self):
        self.host={"os":"linux","arch":"x86_64","version":[7,0,0],
            "python":[3,14,4],"kernel_release":"7.0.0-38-generic",
            "libc":"glibc","libc_version":[2,43],"distribution_id":"ubuntu",
            "distribution_version":"26.04"}
        self.doc={"schema":1,"scope":"offline_runtime_development_candidate","host":self.host,
          "files":[{"name":n,"bytes":10,"sha256":"a"*64} for n in ("rdc.whl","core.lock")],
          "releases":[{"id":"baseline","revision":"a"*40,"wheel":"rdc.whl","lock":"core.lock","files":["rdc.whl","core.lock"]}],
          "publisher_identity_verified":False,"production_release_qualified":False}
    def validate(self,host=None,doc=None):
        raw=json.dumps(self.doc if doc is None else doc).encode()
        return validate_bundle(raw,hashlib.sha256(raw).hexdigest(),"baseline",self.host if host is None else host)
    def test_linux_exact_host(self):
        result=self.validate()
        self.assertEqual(result["host"],self.host)
        self.assertIs(result["production_release_qualified"],False)
    def test_different_distribution_libc_kernel_and_interpreter_rejected(self):
        for key,value in [("distribution_id","debian"),("distribution_version","13"),("libc_version",[2,42]),("kernel_release","7.0.0-other"),("python",[3,14,7]),("arch","aarch64")]:
            with self.subTest(key=key),self.assertRaises(ValueError):
                host=copy.deepcopy(self.host);host[key]=value;self.validate(host)
    def test_malformed_linux_record_rejected_even_if_manifest_matches(self):
        for key,value in [("libc","musl"),("libc_version",[True,43]),("libc_version",[2,43,0]),("kernel_release","7.0.1-38-generic"),("kernel_release","7.0.0\ninvalid"),("distribution_id","../etc"),("version",[True,0,0]),("arch","armv7")]:
            host=copy.deepcopy(self.host);host[key]=value;doc=copy.deepcopy(self.doc);doc["host"]=host
            with self.subTest(key=key),self.assertRaises(ValueError):self.validate(host,doc)
        host=copy.deepcopy(self.host);host.pop("libc");doc=copy.deepcopy(self.doc);doc["host"]=host
        with self.assertRaises(ValueError):self.validate(host,doc)
if __name__=="__main__":unittest.main()
