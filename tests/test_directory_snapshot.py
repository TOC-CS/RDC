"""Directory listing keeps its private-state exclusion and bounded ordering."""
import os
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch
from rdc.config import Settings
from rdc.files import Files

class DirectorySnapshotTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name).resolve()
        self.state=self.root/"private-state"
        self.state.mkdir(mode=0o700)
        self.files=Files(Settings(self.state,[self.root],browser_backend="disabled"))
        for n in range(50):
            (self.root/f"file-{n:02d}").write_text("x"*n)
        (self.root/"ordinary").mkdir()
        (self.root/"alias-private").symlink_to(self.state,target_is_directory=True)
        (self.root/"alias-ordinary").symlink_to(self.root/"ordinary",target_is_directory=True)
        (self.root/"dangling").symlink_to(self.root/"missing")

    def test_private_resolution_is_bounded_per_listing(self):
        original=Path.resolve
        calls=[]
        state=self.state
        def counted(path,*args,**kwargs):
            if path==state:calls.append(1)
            return original(path,*args,**kwargs)
        with patch.object(Path,"resolve",counted):
            result=self.files.list(str(self.root))
        self.assertLessEqual(len(calls),5)
        self.assertEqual(len(result["entries"]),53)
        names={e["name"] for e in result["entries"]}
        self.assertNotIn("private-state",names)
        self.assertNotIn("alias-private",names)
        self.assertIn("alias-ordinary",names)
        self.assertIn("dangling",names)

    def test_private_state_identity_change_is_not_returned(self):
        # Synthetic changing resolution, not a real private-directory move.
        from rdc.errors import RDCError
        original=Path.resolve
        calls=[]
        state=self.state
        def changed(path,*args,**kwargs):
            if path==state:
                calls.append(1)
                if len(calls)>=3:
                    return self.root/"unexpected-new-state"
            return original(path,*args,**kwargs)
        with patch.object(Path,"resolve",changed):
            with self.assertRaises(RDCError) as caught:
                self.files.list(str(self.root))
        self.assertEqual(caught.exception.code,"conflict")

    def test_limit_and_types_are_preserved(self):
        got=self.files.list(str(self.root),limit=7)
        self.assertTrue(got["truncated"])
        self.assertEqual(len(got["entries"]),7)
        expected=[]
        with os.scandir(self.root) as iterator:
            for e in iterator:
                if Path(e.path).resolve()==self.state:continue
                if len(expected)==7:break
                expected.append({"name":e.name,"type":"symlink" if e.is_symlink() else "directory" if e.is_dir(follow_symlinks=False) else "file","size":e.stat(follow_symlinks=False).st_size})
        self.assertEqual(got["entries"],sorted(expected,key=lambda e:e["name"]))

if __name__=="__main__":unittest.main()
