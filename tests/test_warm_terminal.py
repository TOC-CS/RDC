"""Opt-in warm terminal lifecycle tests; all jobs use synthetic workspaces."""
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from rdc.config import Settings
from rdc.errors import RDCError
from rdc.engine import Engine


@unittest.skipUnless(sys.platform == "darwin", "Initial warm-worker qualification is macOS only")
class WarmTerminalTests(unittest.TestCase):
    def setUp(self):
        self.tmp=tempfile.TemporaryDirectory(prefix="rdc-warm-terminal-")
        self.addCleanup(self.tmp.cleanup)
        self.root=Path(self.tmp.name)
        self.engine=Engine(Settings(self.root/"state",[self.root],
                                    browser_backend="disabled",allow_exec=True,
                                    approval_mode="trusted",warm_terminal_workers=1))
        self.addCleanup(self.engine.close)

    def ready(self):
        until=time.monotonic()+8
        while time.monotonic()<until:
            if self.engine.jobs.warm_status()["ready_workers"]>=1:
                return
            time.sleep(.02)
        self.fail("Warm helper did not become ready")

    def run_job(self,argv,key,wait_ms=3000,timeout=10):
        return self.engine.call("rdc_job_run",{"argv":argv,"cwd":str(self.root),
             "idempotency_key":key,"wait_ms":wait_ms,"timeout":timeout})

    def finish(self,jid):
        until=time.monotonic()+10
        while time.monotonic()<until:
            job=self.engine.store.job(jid)
            if job["status"] not in ("queued","running","cancelling"):
                return job
            time.sleep(.02)
        self.fail("Original durable job did not settle")

    def test_ready_worker_exact_output_and_retry(self):
        self.ready()
        before=self.engine.jobs.warm_status()
        result=self.run_job(["/bin/echo","WARM-ONE"],"warm-exact")
        self.assertTrue(result["ok"],result)
        self.assertTrue(result["complete"],result)
        self.assertEqual(result["job"]["status"],"completed")
        self.assertEqual(result["job"]["exit_code"],0)
        self.assertEqual(result["output"]["text"],"WARM-ONE\n")
        after=self.engine.jobs.warm_status()
        self.assertEqual(after["warm_dispatches"],before["warm_dispatches"]+1)
        repeated=self.run_job(["/bin/echo","WARM-ONE"],"warm-exact")
        self.assertTrue(repeated["reused"])
        self.assertEqual(repeated["job"]["id"],result["job"]["id"])
        self.assertEqual(self.engine.jobs.warm_status()["warm_dispatches"],after["warm_dispatches"])

    def test_zero_wait_outlives_engine_close(self):
        self.ready()
        result=self.run_job([sys.executable,"-c","import time;time.sleep(.3);print('WARM-LATER')"],"warm-durable",wait_ms=0)
        self.assertTrue(result["ok"],result)
        self.assertFalse(result["complete"])
        jid=result["job"]["id"]
        self.engine.close()
        job=self.finish(jid)
        self.assertEqual(job["status"],"completed")
        self.assertEqual(self.engine.jobs.output(jid)["text"],"WARM-LATER\n")
        self.assertEqual(self.engine.jobs.warm_status()["ready_workers"],0)

    def test_transport_loss_after_assignment_never_launches_again(self):
        self.ready()
        from rdc.warm_terminal import send_assignment
        def uncertain(*args,**kwargs):
            send_assignment(*args,**kwargs)
            raise OSError("synthetic lost acknowledgement")
        script="from pathlib import Path;p=Path('once.txt');p.open('a').write('once\\n')"
        with patch("rdc.warm_terminal.send_assignment",side_effect=uncertain):
            failed=self.run_job([sys.executable,"-c",script],"warm-uncertain")
        self.assertFalse(failed["ok"],failed)
        self.assertEqual(failed["error"]["code"],"launch_uncertain")
        jid=failed["error"]["details"]["job_id"]
        self.assertEqual(self.finish(jid)["status"],"completed")
        repeated=self.run_job([sys.executable,"-c",script],"warm-uncertain")
        self.assertTrue(repeated["reused"])
        self.assertEqual(repeated["job"]["id"],jid)
        self.assertEqual((self.root/"once.txt").read_text(),"once\n")
        self.assertEqual(len(self.engine.store.jobs()),1)

    def test_permission_denial_does_not_consume_ready_worker(self):
        self.ready()
        before=self.engine.jobs.warm_status()["warm_dispatches"]
        self.engine.pause(True)
        result=self.run_job(["/bin/echo","MUST-NOT-RUN"],"paused-warm")
        self.assertFalse(result["ok"])
        self.assertEqual(self.engine.jobs.warm_status()["warm_dispatches"],before)
        self.assertEqual(len(self.engine.store.jobs()),0)

    def test_no_ready_helper_falls_back_to_existing_durable_worker(self):
        self.engine.jobs._warm_pool.close()
        before=self.engine.jobs.warm_status()["cold_fallbacks"]
        result=self.run_job(["/bin/echo","COLD-FALLBACK"],"cold-fallback")
        self.assertTrue(result["ok"],result)
        self.assertEqual(result["output"]["text"],"COLD-FALLBACK\n")
        self.assertEqual(self.engine.jobs.warm_status()["cold_fallbacks"],before+1)

    def test_native_warm_input_and_close(self):
        self.ready()
        result=self.run_job([sys.executable,"-c","import sys;print(sys.stdin.read(),end='')"],"warm-input",wait_ms=0)
        self.assertTrue(result["ok"],result)
        jid=result["job"]["id"]
        sent=self.engine.call("rdc_job_input",{"job_id":jid,"text":"SYNTH-INPUT\n","close":True})
        self.assertTrue(sent["ok"],sent)
        self.assertEqual(self.finish(jid)["status"],"completed")
        self.assertEqual(self.engine.jobs.output(jid)["text"],"SYNTH-INPUT\n")

    def test_warm_cancellation_and_capacity(self):
        self.ready()
        self.engine.settings.max_concurrent_jobs=1
        result=self.run_job(["/bin/sleep","5"],"warm-cancel",wait_ms=0)
        self.assertTrue(result["ok"],result)
        jid=result["job"]["id"]
        before=self.engine.jobs.warm_status()["warm_dispatches"]
        rejected=self.run_job(["/bin/echo","MUST-NOT-RUN"],"warm-full",wait_ms=0)
        self.assertFalse(rejected["ok"])
        self.assertEqual(rejected["error"]["code"],"capacity")
        self.assertEqual(self.engine.jobs.warm_status()["warm_dispatches"],before)
        self.assertTrue(self.engine.call("rdc_job_cancel",{"job_id":jid})["ok"])
        self.assertEqual(self.finish(jid)["status"],"cancelled")
        self.assertEqual(len(self.engine.store.jobs()),1)

    def test_warm_timeout_retains_original_identity(self):
        self.ready()
        result=self.run_job(["/bin/sleep","5"],"warm-timeout",timeout=.15)
        self.assertTrue(result["ok"],result)
        self.assertTrue(result["complete"])
        self.assertEqual(result["job"]["status"],"timed_out")
        self.assertEqual(self.run_job(["/bin/sleep","5"],"warm-timeout",timeout=.15)["job"]["id"],result["job"]["id"])

    def test_environment_change_discards_old_ready_slot(self):
        self.ready()
        before=self.engine.jobs.warm_status()["cold_fallbacks"]
        with patch.dict(os.environ,{"RDC_SYNTH_WARM_ENV":"changed"}):
            result=self.run_job([sys.executable,"-c","import os;print(os.environ['RDC_SYNTH_WARM_ENV'])"],"warm-env")
        self.assertTrue(result["ok"],result)
        self.assertEqual(result["output"]["text"],"changed\n")
        self.assertEqual(self.engine.jobs.warm_status()["cold_fallbacks"],before+1)

    def test_warm_setting_bounds_and_default(self):
        self.assertEqual(Settings(self.root/"other",[self.root]).warm_terminal_workers,0)
        for value in (True,-1,3,"1"):
            with self.assertRaises(RDCError):
                Settings(self.root/"other",[self.root],allow_exec=True,warm_terminal_workers=value)
        with self.assertRaises(RDCError):
            Settings(self.root/"other",[self.root],warm_terminal_workers=1)
        with self.assertRaises(RDCError):
            Settings(self.root/"other",[self.root],allow_exec=True,max_concurrent_jobs=1,warm_terminal_workers=2)


if __name__=="__main__":
    unittest.main()
