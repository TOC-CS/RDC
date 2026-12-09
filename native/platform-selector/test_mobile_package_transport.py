"""Mobile package transport contracts; synthetic inputs never imply signing."""
import hashlib
import io
from pathlib import Path
import tempfile
import plistlib
import unittest
import zipfile
import mobile_package_transport as mobile

sha=lambda raw:hashlib.sha256(raw).hexdigest()

def apk(entries):
    buf=io.BytesIO()
    with zipfile.ZipFile(buf,"w",compression=zipfile.ZIP_DEFLATED) as z:
        for name,data in entries.items():z.writestr(name,data)
    return buf.getvalue()

class MobileTransportTests(unittest.TestCase):
    def apple(self,root):
        app=root/"Example.app";app.mkdir();(app/"Frameworks").mkdir()
        (app/"Info.plist").write_bytes(b"plist")
        (app/"binary").write_bytes(b"abc"*1000);(app/"binary").chmod(0o755)
        (app/"Frameworks/data").write_bytes(b"data")
        manifest={n:sha((app/n).read_bytes()) for n in ("Info.plist","binary","Frameworks/data")}
        return app,manifest

    def test_apple_exact_signed_tree_transport_and_modes(self):
        with tempfile.TemporaryDirectory() as td:
            root=Path(td).resolve();app,manifest=self.apple(root)
            inventory=mobile.apple_inventory(app,manifest)
            raw=mobile.pack_apple(app,inventory,level=6)
            self.assertEqual(mobile.review_apple(raw,inventory)["files"],3)
            destination=root/"restore";destination.mkdir(mode=0o700)
            restored=mobile.restore_apple(raw,inventory,destination)
            self.assertEqual(mobile.apple_inventory(restored,manifest),inventory)
            self.assertEqual((restored/"binary").stat().st_mode&0o777,0o755)
            self.assertEqual(mobile.apple_inventory(app,manifest),inventory)
            with self.assertRaises(ValueError):mobile.restore_apple(raw,inventory,destination)

    def test_apple_uses_actual_device_family_and_minimum_os(self):
        info={"CFBundleSupportedPlatforms":["iPhoneOS"],"CFBundlePackageType":"APPL",
              "UIDeviceFamily":[1,2],"MinimumOSVersion":"17.0"}
        raw=plistlib.dumps(info)
        self.assertEqual(mobile.apple_compatibility(raw,"ios","17.0")["minimum_os"],"17.0")
        self.assertEqual(mobile.apple_compatibility(raw,"ipados","26.0")["device_family"],2)
        with self.assertRaises(ValueError):mobile.apple_compatibility(raw,"ios","16.7")
        with self.assertRaises(ValueError):mobile.apple_compatibility(raw,"macos","26.0")
        info["UIDeviceFamily"]=[1]
        with self.assertRaises(ValueError):mobile.apple_compatibility(plistlib.dumps(info),"ipados","26.0")
        info["CFBundleSupportedPlatforms"]=["iPhoneSimulator"]
        with self.assertRaises(ValueError):mobile.apple_compatibility(plistlib.dumps(info),"ios","26.0")

    def test_apple_refuses_wrong_manifest_and_symlink(self):
        with tempfile.TemporaryDirectory() as td:
            app,manifest=self.apple(Path(td).resolve())
            wrong=dict(manifest);wrong["binary"]="0"*64
            with self.assertRaises(ValueError):mobile.apple_inventory(app,wrong)
            (app/"extra").symlink_to(app/"binary")
            with self.assertRaises(ValueError):mobile.apple_inventory(app,manifest)

    def test_apple_rejects_archive_tampering_or_extra_catalog(self):
        with tempfile.TemporaryDirectory() as td:
            app,manifest=self.apple(Path(td).resolve())
            inv=mobile.apple_inventory(app,manifest);raw=mobile.pack_apple(app,inv,level=1)
            with self.assertRaises(ValueError):mobile.review_apple(raw[:-10],inv)
            buffer=io.BytesIO(raw)
            with zipfile.ZipFile(buffer,"a") as z:z.writestr("catalog.json",b"{}")
            with self.assertRaises(ValueError):mobile.review_apple(buffer.getvalue(),inv)

    def test_android_exact_apk_and_abi_admission(self):
        raw=apk({"AndroidManifest.xml":b"binary manifest","classes.dex":b"dex","lib/arm64-v8a/libcore.so":b"native"})
        report=mobile.review_android(raw,sha(raw),"apk","aarch64")
        self.assertEqual(report["native_abis"],["arm64-v8a"])
        self.assertEqual(report["archive_sha256"],sha(raw))
        self.assertFalse(report["signature_verified"])
        with self.assertRaises(ValueError):mobile.review_android(raw,sha(raw),"apk","armv7")
        with self.assertRaises(ValueError):mobile.review_android(raw,"0"*64,"apk","aarch64")

    def test_android_no_repacking_or_wrong_abi_bundle(self):
        raw=apk({"AndroidManifest.xml":b"manifest","classes.dex":b"dex","lib/arm64-v8a/libcore.so":b"a","lib/armeabi-v7a/libcore.so":b"b"})
        with self.assertRaises(ValueError):mobile.review_android(raw,sha(raw),"apk","aarch64")
        bundle=apk({"BundleConfig.pb":b"config","base/manifest/AndroidManifest.xml":b"manifest","base/dex/classes.dex":b"dex","base/lib/arm64-v8a/libcore.so":b"a","base/lib/armeabi-v7a/libcore.so":b"b"})
        q=mobile.review_android(bundle,sha(bundle),"aab","aarch64")
        self.assertFalse(q["direct_install_candidate"]);self.assertTrue(q["store_split_required"])
        self.assertFalse(q["install_authorized"])

    def test_android_rejects_unsafe_extra_or_traversal_paths(self):
        for name in ("../escape","foo/../x","/absolute","a\b","catalog.json"):
            raw=apk({"AndroidManifest.xml":b"manifest","classes.dex":b"dex",name:b"x"})
            with self.assertRaises(ValueError):mobile.review_android(raw,sha(raw),"apk","aarch64")

if __name__=="__main__":unittest.main()
