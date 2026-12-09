import json,unittest
from mobile_package_transport import sha
from mobile_tv_selected_handoff import validate
import android_mobile_selected_handoff as mobile

def fixture():
    payload=b"reviewed phone fixture";pin=sha(payload);signer="b"*64
    q={"apk_bytes":len(payload),"apk_sha256":pin,"certificate_pin":signer,"private_key_persisted":False,"production_release_qualified":False,"install_authorized":False,"reports":{}}
    for arch,api,scheme in (("aarch64",26,"v2"),("armv7",28,"v3"),("x86_64",36,"v3")):
        q["reports"][arch]={"archive_sha256":pin,"sdk_signature_verified":True,"alignment_verified":True,"device_install_verified":False,"publisher_identity_verified":False,"production_release_qualified":False,"install_authorized":False,"metadata":{"package":"org.tocministries.rdc.mobilelab","minimum_api":26,"declared_target_api":36,"target_api":api,"native_abis":[],"metadata_compatible":True,"release_version_present":False,"version_code":None,"install_authorized":False},"structure":{"arch":arch,"format":"apk","archive_sha256":pin,"archive_bytes":len(payload),"native_abis":[],"repack_required":False,"store_split_required":False,"install_authorized":False,"production_release_qualified":False},"signer":{"signer_certificate_sha256":signer,"single_pinned_signer_observed":True,"schemes":[scheme]}}
    return q,payload
def run(q,p):
    raw=json.dumps(q,sort_keys=True).encode()
    return mobile.entries(raw,sha(raw),p)
class AndroidMobileTests(unittest.TestCase):
    def test_exact_three_observed_routes(self):
        q,p=fixture();rows=run(q,p)
        self.assertEqual({(r["arch"],r["variant"]) for r in rows},{("arm64-v8a","development_mobile_api26"),("armeabi-v7a","development_mobile_api28"),("x86_64","development_mobile_api36")})
        self.assertEqual(len({r["sha256"] for r in rows}),1)
        for r in rows:validate(r)
    def test_reject_wrong_bytes_and_missing_observation(self):
        q,p=fixture()
        with self.assertRaises(ValueError):run(q,p+b"x")
        del q["reports"]["armv7"]
        with self.assertRaises(ValueError):run(q,p)
    def test_refuse_changed_api_signature_and_authority(self):
        for field,value in (("target_api",27),("native_abis",["arm64-v8a"]),("release_version_present",True)):
            q,p=fixture();q["reports"]["aarch64"]["metadata"][field]=value
            with self.assertRaises(ValueError):run(q,p)
        q,p=fixture();q["reports"]["aarch64"]["signer"]["schemes"]=["v1"]
        with self.assertRaises(ValueError):run(q,p)
        q,p=fixture();q["reports"]["aarch64"]["device_install_verified"]=True
        with self.assertRaises(ValueError):run(q,p)
    def test_no_arch_api_or_profile_fallback(self):
        q,p=fixture();row=run(q,p)[0]
        for delta in ({"arch":"x86"},{"variant":"development_mobile_api27"},{"profile":"android-tv-play-companion"},{"platform":"android-tv"}):
            with self.assertRaises(ValueError):validate(row|delta)
