"""Independent contracts for the private offline runtime manifest."""
import copy,hashlib,json,unittest
from offline_bundle import validate_bundle

def sha(b):return hashlib.sha256(b).hexdigest()

class BundleTests(unittest.TestCase):
    def setUp(self):
        self.host={"os":"macos","arch":"arm64","version":[26,6,2],"python":[3,14,7]}
        self.doc={"schema":1,"scope":"offline_runtime_development_candidate",
          "host":copy.deepcopy(self.host),
          "files":[{"name":n,"bytes":10,"sha256":"a"*64} for n in ["base.whl","native.whl","shared.whl","base.lock","native.lock"]],
          "releases":[{"id":"baseline","revision":"b"*40,"wheel":"base.whl","lock":"base.lock","files":["shared.whl","base.whl","base.lock"]},
                      {"id":"native","revision":"c"*40,"wheel":"native.whl","lock":"native.lock","files":["shared.whl","native.whl","native.lock"]}],
          "publisher_identity_verified":False,"production_release_qualified":False}
    def call(self,doc=None,host=None,release="native"):
        raw=json.dumps(self.doc if doc is None else doc).encode()
        return validate_bundle(raw,sha(raw),release,self.host if host is None else host)
    def test_exact_release_and_shared_dependencies(self):
        r=self.call()
        self.assertEqual(r["release"],self.doc["releases"][1])
        self.assertEqual([f["name"] for f in r["files"]],["shared.whl","native.whl","native.lock"])
        self.assertIs(r["publisher_identity_verified"],False)
        self.assertIs(r["production_release_qualified"],False)
        self.assertEqual(r["host"],self.host)
        self.assertEqual(self.call(release="baseline")["release"],self.doc["releases"][0])
    def test_strict_host_and_release(self):
        for key,value in [("arch","x86_64"),("version",[26,6,3]),("python",[3,13,1]),("os","linux"),("version",[True,6,2])]:
            host=copy.deepcopy(self.host);host[key]=value
            with self.subTest(key=key),self.assertRaises(ValueError):self.call(host=host)
        with self.assertRaises(ValueError):self.call(release="unknown")
    def test_exact_pin_and_strict_json(self):
        b=json.dumps(self.doc).encode()
        for raw,pin in [(b,"0"*64),(b+b" ",sha(b)),(b,sha(b).upper()),(b'{"schema":1,"schema":1}',sha(b'{"schema":1,"schema":1}'))]:
            with self.subTest(),self.assertRaises(ValueError):validate_bundle(raw,pin,"native",self.host)
    def test_invalid_nonselected_rows(self):
        for key,value in [("name","../escape.whl"),("name","CON.whl"),("name","base.LOCK"),("bytes",True),("bytes",0),("bytes",268435457),("sha256","Z"*64)]:
            d=copy.deepcopy(self.doc);d["files"][0][key]=value
            with self.subTest(key=key,value=value),self.assertRaises(ValueError):self.call(d)
        d=copy.deepcopy(self.doc);d["releases"][0]["revision"]="x"*40
        with self.assertRaises(ValueError):self.call(d)
    def test_file_inventory_and_reference_errors(self):
        for mutate in [lambda d:d["files"].append({"name":"BASE.whl","bytes":1,"sha256":"a"*64}),
          lambda d:d["files"].append({"name":"unreferenced.whl","bytes":1,"sha256":"a"*64}),
          lambda d:d["releases"][0]["files"].append("base.whl"),
          lambda d:d["releases"][0]["files"].remove("base.lock"),
          lambda d:d["releases"][0]["files"].append("native.lock"),
          lambda d:d["releases"][0]["files"].append("missing.whl")]:
            d=copy.deepcopy(self.doc);mutate(d)
            with self.assertRaises(ValueError):self.call(d)
    def test_no_forged_qualification_or_extra_fields(self):
        for key,value in [("schema",True),("production_release_qualified",True),("publisher_identity_verified",True),("install_authorized",True)]:
            d=copy.deepcopy(self.doc);d[key]=value
            with self.assertRaises(ValueError):self.call(d)

if __name__=="__main__":unittest.main()
