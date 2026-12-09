import plistlib,unittest
from mobile_package_transport import apple_compatibility

def info(platform="AppleTVOS",families=None,minimum="17.0"):
 return plistlib.dumps({"CFBundleSupportedPlatforms":[platform],"CFBundlePackageType":"APPL","UIDeviceFamily":[3] if families is None else families,"MinimumOSVersion":minimum})

class TvOsTests(unittest.TestCase):
 def test_tvos_device_only(self):
  q=apple_compatibility(info(),"tvos","17.0")
  self.assertEqual(q["device_family"],3)
  self.assertFalse(q["device_install_verified"])
  self.assertFalse(q["install_authorized"])
 def test_simulator_other_platform_and_os_refused(self):
  for raw,os in ((info("AppleTVSimulator"),"27.2"),(info("iPhoneOS"),"27.2"),(info(families=[1,2]),"27.2"),(info(),"16.9"),(info(families=[1,3]),"27.2")):
   with self.subTest(os=os),self.assertRaises(ValueError):apple_compatibility(raw,"tvos",os)
 def test_mobile_compatibility_preserved(self):
  self.assertTrue(apple_compatibility(info("iPhoneOS",[1,2]),"ios","17.0")["metadata_compatible"])
  self.assertTrue(apple_compatibility(info("iPhoneOS",[1,2]),"ipados","17.0")["metadata_compatible"])
  with self.assertRaises(ValueError):apple_compatibility(info(),"ios","27.2")
