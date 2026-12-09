import unittest
from test_release_readiness import inputs,run
import test_vega_build_readiness as vega_tests
def fixture():
    q=inputs()
    q["tizen_build"]={"scope":"tizen_unsigned_vendor_web_build_qa","cli_version":"2.5.25","profile":"tv-samsung","app_id":"rdcqalab01.PackageLab","version":"1.0.0","build_exit":0,"files":{n:{"bytes":100,"sha256":"d"*64} for n in ("app.js","config.xml","icon.png","index.html","style.css")},"source_bytes_identical":True,"vendor_package_built":False,"publisher_signature_verified":False,"native_install_verified":False,"production_release_qualified":False,"install_authorized":False}
    return q
class TizenBuildReadinessTests(unittest.TestCase):
    def test_accept_build_not_package(self):
        r=run(fixture());self.assertEqual(r["vendor_build_qa"]["tizen"]["status"],"unsigned_web_build")
        self.assertFalse(r["source_only"]["tizen"]["native_package_available"])
        self.assertFalse(r["production_download_available"])
        self.assertFalse(r["install_authorized"])
    def test_both_vendor_builds(self):
        q=fixture();q["vega_build"]=vega_tests.VegaBuildReadinessTests().fixture()["vega_build"]
        r=run(q);self.assertEqual(set(r["vendor_build_qa"]),{"tizen","vega"})
    def test_missing_or_wrong_file(self):
        for change in ("missing","extra","bad_pin"):
            q=fixture();f=q["tizen_build"]["files"]
            if change=="missing":del f["config.xml"]
            elif change=="extra":f["extra.js"]=f["app.js"]
            else:f["app.js"]["sha256"]="bad"
            with self.assertRaises(ValueError):run(q)
    def test_reject_false_build_claim(self):
        for k,v in (("build_exit",1),("source_bytes_identical",False),("vendor_package_built",True),("publisher_signature_verified",True),("native_install_verified",True),("profile","mobile")):
            q=fixture();q["tizen_build"][k]=v
            with self.assertRaises(ValueError):run(q)
