import json,unittest
import legacy_tv_selected_handoff as legacy
from mobile_package_transport import sha
from mobile_tv_selected_handoff import validate
def fixture():
    payload=b"reviewed fixture"
    pin=sha(payload); signer="b"*64
    report={"archive_sha256":pin,"sdk_signature_verified":True,"alignment_verified":True,"device_install_verified":False,"production_release_qualified":False,"publisher_identity_verified":False,"install_authorized":False,"metadata":{"declared_target_api":36,"minimum_api":26,"target_api":26,"native_abis":[],"package":"org.tocministries.rdc.tvpackagelab","metadata_compatible":True},"structure":{"arch":"aarch64","format":"apk","archive_sha256":pin,"archive_bytes":len(payload),"native_abis":[]},"signer":{"signer_certificate_sha256":signer,"single_pinned_signer_observed":True,"schemes":["v2"]},"tv_package_metadata":{"profile":"android-tv-legacy-companion","metadata_compatible":True,"leanback_declared":True,"touchscreen_optional":True,"faketouch_optional":True,"banner_dimensions":[320,180],"tv_launcher":"org.tocministries.rdc.tvpackagelab.PackageLab","native_tv_execution_verified":False,"store_submission_qualified":False,"production_release_qualified":False,"install_authorized":False}}
    q={"metrics":{"compact":{"apk_bytes":len(payload),"apk_sha256":pin}},"reports":{"compact:android-tv-legacy-companion":report},"signer_certificate_sha256":signer,"native_tv_execution_verified":False,"store_submission_qualified":False,"private_key_persisted":False,"production_release_qualified":False,"install_authorized":False}
    return q,payload
def run(q,p):
    raw=json.dumps(q,sort_keys=True).encode()
    return legacy.entry(raw,sha(raw),p)
class LegacyTVTests(unittest.TestCase):
    def test_exact_route(self):
        q,p=fixture();row=run(q,p)
        self.assertEqual(validate(row)["variant"],"development_tv_api26")
        self.assertEqual(row["arch"],"arm64-v8a")
    def test_reject_tampered_bytes(self):
        q,p=fixture()
        with self.assertRaises(ValueError):run(q,p+b"x")
    def test_reject_wrong_api_or_authority(self):
        for k,v in (("target_api",28),("minimum_api",22),("native_abis",["arm64-v8a"])):
            q,p=fixture();q["reports"]["compact:android-tv-legacy-companion"]["metadata"][k]=v
            with self.assertRaises(ValueError):run(q,p)
        q,p=fixture();q["install_authorized"]=True
        with self.assertRaises(ValueError):run(q,p)
    def test_no_play_or_unreviewed_abi_route(self):
        q,p=fixture();row=run(q,p)
        for delta in ({"profile":"android-tv-play-companion"},{"arch":"armeabi-v7a"},{"variant":"development_tv_api27"}):
            with self.assertRaises(ValueError):validate(row|delta)
