"""TV packaging contract fixtures; no signature or device authority."""
import io,struct,zlib,zipfile,unittest
import android_tv_package_admission as tv

PACKAGE="org.tocministries.rdc.tvpackagelab"
ACTIVITY=PACKAGE+".PackageLab"
BANNER="res/drawable-xhdpi-v4/qa_banner.png"
ICON="res/drawable-xhdpi-v4/qa_icon.png"
BADGING=(
    "application: label='RDC Package QA' icon='"+ICON+"' banner='"+BANNER+"'\n"
    "launchable-activity: name='"+ACTIVITY+"'  label='' icon=''\n"
    "leanback-launchable-activity: name='"+ACTIVITY+"'  label='' icon='' banner=''\n"
    "  uses-feature-not-required: name='android.hardware.faketouch'\n"
    "  uses-feature-not-required: name='android.hardware.touchscreen'\n"
    "  uses-feature-not-required: name='android.software.leanback'\n"
)

def png(width,height):
    def chunk(k,v):return struct.pack(">I",len(v))+k+v+struct.pack(">I",zlib.crc32(k+v)&0xffffffff)
    return b"\x89PNG\r\n\x1a\n"+chunk(b"IHDR",struct.pack(">IIBBBBB",width,height,8,2,0,0,0))+chunk(b"IDAT",zlib.compress((b"\0"+b"\0"*(width*3))*height))+chunk(b"IEND",b"")

def package(banner=png(320,180),icon=png(96,96)):
    f=io.BytesIO()
    with zipfile.ZipFile(f,"w",compression=zipfile.ZIP_DEFLATED) as z:
        z.writestr("AndroidManifest.xml",b"synthetic")
        z.writestr("classes.dex",b"synthetic")
        z.writestr(BANNER,banner)
        z.writestr(ICON,icon)
    return f.getvalue()

class TvTests(unittest.TestCase):
    def review(self,text=BADGING,raw=None,profile="fire-os-companion",activity=ACTIVITY):
        return tv.review_tv_metadata(text,package() if raw is None else raw,profile,PACKAGE,activity)
    def test_exact_tv_fixture_for_existing_profiles(self):
        for profile in ("fire-os-companion","android-tv-play-companion","android-tv-legacy-companion"):
            q=self.review(profile=profile)
            self.assertEqual(q["banner_dimensions"],[320,180])
            self.assertTrue(q["touchscreen_optional"])
            self.assertEqual(q["tv_launcher"],ACTIVITY)
            self.assertFalse(q["store_submission_qualified"])
            self.assertFalse(q["install_authorized"])
    def test_reject_missing_or_wrong_launchers_features_and_asset(self):
        for bad in (
            BADGING.replace("leanback-launchable-activity:","wrong-launcher:"),
            BADGING.replace("launchable-activity: name=","unreviewed-activity: name=",1),
            BADGING.replace(ACTIVITY,"org.other.App"),
            BADGING.replace("uses-feature-not-required: name='android.hardware.touchscreen'","uses-feature: name='android.hardware.touchscreen'"),
            BADGING+"uses-feature: name='android.hardware.touchscreen'\n",
            BADGING.replace("uses-feature-not-required: name='android.hardware.faketouch'","uses-feature: name='android.hardware.faketouch'"),
            BADGING.replace("uses-feature-not-required: name='android.software.leanback'","unknown-feature: name='android.software.leanback'"),
            BADGING.replace(BANNER,"res/absent.png"),
            BADGING+BADGING,
        ):
            with self.subTest(bad=bad),self.assertRaises(ValueError):self.review(text=bad)
    def test_reject_wrong_banner_dimensions_and_non_tv_target(self):
        for raw in (package(banner=png(100,100)),package(banner=b"bad"),package(icon=b"bad")):
            with self.assertRaises(ValueError):self.review(raw=raw)
        with self.assertRaises(ValueError):self.review(profile="vega-tv-companion")
        with self.assertRaises(ValueError):self.review(activity="org.other.App")

if __name__=="__main__":unittest.main()
