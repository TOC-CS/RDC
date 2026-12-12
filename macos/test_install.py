import hashlib
import tempfile
import unittest
from pathlib import Path
from install import select, verify, destination, local_config

class InstallerTests(unittest.TestCase):
    def test_native_versions(self):
        self.assertIn("arm64", select("Darwin", "arm64", 26)[0])
        self.assertIn("x86_64", select("Darwin", "x86_64", 15)[0])
        for args in [("Darwin","arm64",15), ("Darwin","x86_64",11),
                     ("Linux","arm64",26), ("Darwin","ppc",26)]:
            with self.assertRaises(ValueError):
                select(*args)

    def test_pins_and_tampering(self):
        for arch in ("arm64","x86_64"):
            name, digest = select("Darwin",arch,26)
            self.assertEqual(len(digest),64)
            self.assertIn("0.1.0a16",name)
            with self.assertRaises(ValueError):
                verify(b"incomplete",digest)
        verify(b"sample",hashlib.sha256(b"sample").hexdigest())

    def test_workspace_and_existing_install(self):
        with tempfile.TemporaryDirectory() as root:
            home=Path(root)
            base=destination(home)
            self.assertEqual(base,home/"RDC-Alpha16")
            base.mkdir()
            with self.assertRaises(FileExistsError):
                destination(home)
            base.rmdir()
            base.symlink_to(home/"missing")
            with self.assertRaises(FileExistsError):
                destination(home)
            base.unlink()
            (home/"RDC-Workspace").symlink_to(home)
            with self.assertRaises(ValueError):
                destination(home)

    def test_local_settings(self):
        server=local_config(Path("/Users/example/RDC-Alpha16"))["mcpServers"]["rdc"]
        self.assertTrue(server["command"].endswith("/RDC.app/Contents/MacOS/RDC"))
        self.assertEqual(server["args"],["--stdio"])

if __name__=="__main__":
    unittest.main()
