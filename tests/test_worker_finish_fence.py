"""Actual detached-worker finalization against synthetic SQLite state."""
from contextlib import contextmanager
import json
import os
from pathlib import Path
import tempfile
import time
import unittest
import uuid
from unittest.mock import patch
from rdc.store import Store
from rdc import worker

class WorkerFinishFenceTests(unittest.TestCase):
    def test_late_result_cannot_replace_interrupted_or_other_owner(self):
        for mode in ("interrupted","other-owner"):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as td:
                root=Path(td)
                state=root/"state"
                store=Store(state)
                (state/"jobs").mkdir()
                jid=str(uuid.uuid4())
                spec={"argv":["/bin/echo","SYNTHETIC"],"cwd":str(root),
                      "timeout":5,"max_output_bytes":4096}
                with store.connection() as db:
                    db.execute("INSERT INTO jobs(id,fingerprint,spec,status,created_at) VALUES(?,?,?,?,?)",
                               (jid,"fixture",json.dumps(spec),"queued",time.time()))
                real_connection=store.connection
                injected=[]
                class Connection:
                    def __init__(self,db):self.db=db
                    def execute(self,sql,*args):
                        if sql.startswith("UPDATE jobs SET status=?,finished_at=") and not injected:
                            injected.append(True)
                            if mode=="interrupted":
                                self.db.execute("UPDATE jobs SET status='interrupted',error='SYNTHETIC-RECOVERY',finished_at=? WHERE id=?",(time.time(),jid))
                            else:
                                self.db.execute("UPDATE jobs SET worker_pid=?,error='SYNTHETIC-OWNER' WHERE id=?",(os.getpid()+100000,jid))
                        return self.db.execute(sql,*args)
                @contextmanager
                def connection():
                    with real_connection() as db:
                        yield Connection(db)
                with patch.object(store,"connection",side_effect=connection), patch("rdc.worker.Store",return_value=store):
                    worker.run(str(state),jid)
                self.assertEqual(injected,[True])
                with real_connection() as db:
                    row=db.execute("SELECT status,error,exit_code FROM jobs WHERE id=?",(jid,)).fetchone()
                self.assertEqual(row["status"],"interrupted" if mode=="interrupted" else "running")
                self.assertEqual(row["error"],"SYNTHETIC-RECOVERY" if mode=="interrupted" else "SYNTHETIC-OWNER")
                self.assertIsNone(row["exit_code"])

if __name__=="__main__":unittest.main()
