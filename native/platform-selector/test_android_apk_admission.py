"""SDK observation contracts. Synthetic logs do not prove a real signature."""
import unittest
import android_apk_admission as admission

PACKAGE="org.tocministries.rdc.mobilelab"
PIN="a"*64
BADGING=("package: name='"+PACKAGE+"' versionCode='12' versionName='1.0'\n"
         "minSdkVersion:'26'\ntargetSdkVersion:'36'\n")
SIGNATURE=("Verifies\nVerified using v2 scheme (APK Signature Scheme v2): true\n"
           "Number of signers: 1\nSigner #1 certificate SHA-256 digest: "+PIN+"\n")

class AdmissionTests(unittest.TestCase):
    def test_exact_sdk_compatibility_and_identity(self):
        q=admission.parse_badging(BADGING,PACKAGE,26,[])
        self.assertEqual(q["minimum_api"],26)
        self.assertEqual(q["version_code"],12)
        self.assertFalse(q["install_authorized"])
        self.assertEqual(admission.parse_badging(BADGING.replace("minSdkVersion","sdkVersion"),PACKAGE,36,[])["target_api"],36)
        for bad,package,api,abis in [
            (BADGING,PACKAGE,25,[]),
            (BADGING,"org.example.other",26,[]),
            (BADGING+"maxSdkVersion:'35'\n",PACKAGE,36,[]),
            (BADGING+"sdkVersion:'26'\n",PACKAGE,26,[]),
            (BADGING.replace("26","future"),PACKAGE,26,[]),
            (BADGING+"native-code: 'armeabi-v7a'\n",PACKAGE,26,["arm64-v8a"]),
            (BADGING,PACKAGE,26,["arm64-v8a"]),
        ]:
            with self.assertRaises(ValueError):
                admission.parse_badging(bad,package,api,abis)

    def test_actual_native_abis_and_missing_release_version(self):
        q=admission.parse_badging(BADGING.replace("versionCode='12'","versionCode=''")+"native-code: 'arm64-v8a'\n",PACKAGE,26,["arm64-v8a"])
        self.assertIsNone(q["version_code"])
        self.assertFalse(q["release_version_present"])

    def test_signer_observation_requires_exact_single_pinned_certificate(self):
        q=admission.parse_signature(SIGNATURE,PIN)
        self.assertEqual(q["signer_certificate_sha256"],PIN)
        self.assertEqual(q["schemes"],["v2"])
        for bad,pin in [
            (SIGNATURE,"b"*64),
            (SIGNATURE.replace("Verifies","DOES NOT VERIFY"),PIN),
            (SIGNATURE.replace("signers: 1","signers: 2"),PIN),
            (SIGNATURE.replace("): true","): false"),PIN),
            (SIGNATURE+"Signer #2 certificate SHA-256 digest: "+PIN+"\n",PIN),
            (SIGNATURE+SIGNATURE,PIN),
        ]:
            with self.assertRaises(ValueError):admission.parse_signature(bad,pin)

if __name__=="__main__":unittest.main()
