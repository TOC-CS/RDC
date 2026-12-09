import unittest
from rdc.connect_native import profile

class CompiledConnect(unittest.TestCase):
    def test_real_profile(self):
        self.assertEqual(profile("macos","14","arm64","desktop")["protocol"],1)

    def test_invalid_profile(self):
        with self.assertRaises(ValueError):
            profile("","14","arm64","desktop")
