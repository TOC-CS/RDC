"""Post-launch bookkeeping must never misreport an admitted execution."""
from contextlib import contextmanager
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch
from rdc.config import Settings
from rdc.engine import Engine


class TerminalLaunchRecoveryTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix="rdc-launch-recovery-")
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name)
        self.engine=Engine(Settings(self.root/"state",[self.root],
                                    browser_backend="disabled",allow_exec=True,
                                    approval_mode="trusted"))
        self.addCleanup(self.engine.close)

    def call(self, code, key):
        return self.engine.call("rdc_job_run",{
            "argv":[sys.executable,"-c",code],"cwd":str(self.root),
            "idempotency_key":key,"wait_ms":3000,"timeout":10})

    def test_pid_persistence_failure_preserves_original_once_only(self):
        for error in (OSError("PRIVATE-FIXTURE-IO"),sqlite3.OperationalError("PRIVATE-FIXTURE-SQL")):
            with self.subTest(error=type(error).__name__):
                original=self.engine.store.connection
                failures=[]
                class Proxy:
                    def __init__(self,db):
                        self.db=db
                    def execute(self,statement,*args):
                        if statement.startswith("UPDATE jobs SET worker_pid=") and not failures:
                            failures.append(1)
                            raise error
                        return self.db.execute(statement,*args)
                @contextmanager
                def connection():
                    with original() as db:
                        yield Proxy(db)
                key="bookkeeping-"+type(error).__name__
                marker=key+".txt"
                code="from pathlib import Path; Path("+repr(marker)+").open('a').write('x'); print('ORIGINAL')"
                with patch.object(self.engine.store,"connection",side_effect=connection):
                    result=self.call(code,key)
                self.assertEqual(failures,[1])
                self.assertFalse(result["ok"],result)
                self.assertEqual(result["error"]["code"],"launch_uncertain",result)
                jid=result["error"]["details"]["job_id"]
                self.assertNotIn("PRIVATE-FIXTURE",str(result))
                recovered=self.call(code,key)
                self.assertTrue(recovered["ok"],recovered)
                self.assertTrue(recovered["reused"])
                self.assertEqual(recovered["job"]["id"],jid)
                self.assertEqual(recovered["job"]["status"],"completed")
                self.assertEqual(recovered["output"]["text"],"ORIGINAL"+os.linesep)
                self.assertEqual((self.root/marker).read_text(),"x")

    def test_post_launch_snapshot_failure_retains_identity(self):
        code="from pathlib import Path; Path('snapshot.txt').open('a').write('x'); print('ORIGINAL')"
        with patch.object(self.engine.store,"job",side_effect=OSError("PRIVATE-SNAPSHOT")):
            result=self.call(code,"snapshot-failure")
        self.assertFalse(result["ok"],result)
        self.assertEqual(result["error"]["code"],"launch_uncertain",result)
        jid=result["error"]["details"]["job_id"]
        self.assertNotIn("PRIVATE-SNAPSHOT",str(result))
        recovered=self.call(code,"snapshot-failure")
        self.assertTrue(recovered["ok"],recovered)
        self.assertEqual(recovered["job"]["id"],jid)
        self.assertTrue(recovered["reused"])
        self.assertEqual(recovered["output"]["text"],"ORIGINAL"+os.linesep)
        self.assertEqual((self.root/"snapshot.txt").read_text(),"x")

@unittest.skipUnless(sys.platform=="darwin","macOS warm worker")
class WarmHandoffRecoveryTests(unittest.TestCase):
    def test_cleanup_failure_after_successful_handoff_is_uncertain(self):
        from unittest.mock import Mock
        from rdc.errors import RDCError
        from rdc.warm_terminal import PreparedWorker
        channel=Mock()
        channel.close.side_effect=OSError("PRIVATE-CLOSE-ERROR")
        slot=PreparedWorker(channel,Mock())
        with patch("rdc.warm_terminal.send_assignment") as send:
            with self.assertRaises(RDCError) as caught:
                slot.assign("original-job",3,None)
        send.assert_called_once_with(channel,"original-job",3,None)
        self.assertEqual(caught.exception.code,"launch_uncertain")
        self.assertEqual(caught.exception.details,{"job_id":"original-job"})
        self.assertNotIn("PRIVATE-CLOSE",str(caught.exception))
        channel.close.assert_called_once()

if __name__=="__main__":
    unittest.main()
