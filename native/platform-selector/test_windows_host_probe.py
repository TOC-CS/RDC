import unittest,sys
from pathlib import Path
from windows_host_probe import normalize,observe_windows
class WindowsObservationTests(unittest.TestCase):
    def facts(self):
        return dict(native_machine=0x8664,process_machine=0,bits=64,
          version=(10,0,26100),reported_version=(10,0,26100),
          memory_bytes=16*1024**3,disk_bytes=100*1024**3,
          python_version=(3,14,7),python_platform="win-amd64",
          implementation="cpython",free_threaded=False)
    def test_native_x64_observation_and_no_authority(self):
        v=normalize(**self.facts())
        self.assertEqual(v["host"],{"os":"windows","arch":"x86_64","bits":64,
          "version":[10,0,26100],"abi":"win32","abi_version":None,"ram_mib":16384,"disk_mib":102400})
        self.assertTrue(v["matches_windows_x64_qualification_kit_abi"])
        self.assertIs(v["install_authorized"],False)
        self.assertIs(v["production_release_qualified"],False)
    def test_native_arm_and_32bit_not_x64_payload(self):
        for machine,bits,tag,arch in [(0xaa64,64,"win-arm64","aarch64"),(0x14c,32,"win32","x86")]:
            f=self.facts();f.update(native_machine=machine,bits=bits,python_platform=tag)
            r=normalize(**f)
            self.assertEqual(r["host"]["arch"],arch)
            self.assertFalse(r["matches_windows_x64_qualification_kit_abi"])
    def test_emulation_and_mixed_architecture_fail_closed(self):
        for changes in [dict(process_machine=0x14c),dict(process_machine=0x8664,native_machine=0xaa64),
                        dict(bits=32),dict(python_platform="win-arm64"),dict(native_machine=1)]:
            f=self.facts();f.update(changes)
            with self.subTest(changes=changes),self.assertRaises(ValueError):normalize(**f)
    def test_strict_version_and_resource_bounds(self):
        for changes in [dict(version=(10,0,0)),dict(version=(10,0,True)),dict(version=(10,0,2**32)),
                        dict(reported_version=(10,0,19045)),dict(memory_bytes=0),dict(memory_bytes=True),dict(disk_bytes=-1),dict(disk_bytes=2**64)]:
            f=self.facts();f.update(changes)
            with self.subTest(changes=changes),self.assertRaises(ValueError):normalize(**f)
    def test_interpreter_abi_no_guesses(self):
        for changes in [dict(implementation="pypy"),dict(free_threaded=True),dict(free_threaded=0)]:
            f=self.facts();f.update(changes)
            with self.assertRaises(ValueError):normalize(**f)
        f=self.facts();f["python_version"]=(3,13,1)
        self.assertFalse(normalize(**f)["matches_windows_x64_qualification_kit_abi"])
    @unittest.skipIf(sys.platform=="win32","non-Windows rejection test")
    def test_no_native_probe_on_nonwindows(self):
        with self.assertRaises(ValueError):observe_windows(Path.cwd())
if __name__=="__main__":unittest.main()
