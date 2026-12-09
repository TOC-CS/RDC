"""Refill policy regressions, using only synthetic slots and private state."""
import sys
import time
import unittest
from unittest.mock import Mock, patch
from rdc.warm_terminal import WarmWorkerPool


@unittest.skipUnless(sys.platform == "darwin", "macOS warm-pool policy")
class RefillPolicyTests(unittest.TestCase):
    def pool(self):
        with patch.object(WarmWorkerPool, "_fill"):
            p=WarmWorkerPool("/synthetic/state","/synthetic/package",2,{"SYNTH":"A"})
        p._fill=Mock()
        return p

    def slot(self):
        s=Mock()
        s.process.poll.return_value=None
        s.borrow_deadline_ns=None
        return s

    def preparing(self,p,age_ms,generation=None):
        key=object()
        p._preparing[key]=(p._generation if generation is None else generation,
                           time.perf_counter_ns()-int(age_ms*1e6))
        return key

    def test_ready_slot_never_waits(self):
        p=self.pool()
        s=self.slot()
        p._ready.append(s)
        with patch.object(p._available,"wait",side_effect=AssertionError("Ready slot must not wait")):
            self.assertIs(p.take({"SYNTH":"A"}),s)
        self.assertEqual(p.snapshot()["refill_waits"],0)

    def test_young_or_old_generation_preparation_does_not_wait(self):
        for age,gen in ((5,0),(160,-1)):
            p=self.pool()
            self.preparing(p,age,gen)
            with patch.object(p._available,"wait",side_effect=AssertionError("Ineligible preparation must not wait")):
                self.assertIsNone(p.take({"SYNTH":"A"}))
            self.assertEqual(p.snapshot()["cold_fallbacks"],1)
            self.assertEqual(p.snapshot()["refill_waits"],0)

    def test_aged_preparation_notifies_exact_slot(self):
        p=self.pool()
        key=self.preparing(p,130)
        s=self.slot()
        def ready(timeout):
            self.assertGreater(timeout,0)
            self.assertLessEqual(timeout,.09)
            p._preparing.pop(key)
            p._ready.append(s)
        with patch.object(p._available,"wait",side_effect=ready) as wait:
            self.assertIs(p.take({"SYNTH":"A"}),s)
        wait.assert_called_once()
        d=p.snapshot()
        self.assertEqual(d["refill_waits"],1)
        self.assertEqual(d["refill_wait_hits"],1)
        self.assertEqual(d["warm_dispatches"],1)
        self.assertEqual(d["cold_fallbacks"],0)

    def test_mid_age_refill_can_supply_exact_slot_within_bounded_wait(self):
        p=self.pool()
        key=self.preparing(p,70)
        s=self.slot()
        def ready(timeout):
            self.assertGreater(timeout,0)
            self.assertLessEqual(timeout,.09)
            p._preparing.pop(key)
            p._ready.append(s)
        with patch.object(p._available,"wait",side_effect=ready) as wait:
            self.assertIs(p.take({"SYNTH":"A"}),s)
        wait.assert_called_once()
        self.assertEqual(p.snapshot()["refill_wait_hits"],1)

    def test_wait_is_bounded_when_preparation_never_finishes(self):
        p=self.pool()
        self.preparing(p,130)
        started=time.monotonic()
        self.assertIsNone(p.take({"SYNTH":"A"}))
        elapsed=time.monotonic()-started
        self.assertGreaterEqual(elapsed,.075)
        self.assertLess(elapsed,.5)
        d=p.snapshot()
        self.assertEqual(d["refill_waits"],1)
        self.assertEqual(d["refill_wait_hits"],0)
        self.assertEqual(d["cold_fallbacks"],1)

    def test_failed_preparation_wakes_without_waiting_again(self):
        p=self.pool()
        key=self.preparing(p,130)
        def failed(timeout):
            p._preparing.pop(key)
        with patch.object(p._available,"wait",side_effect=failed) as wait:
            self.assertIsNone(p.take({"SYNTH":"A"}))
        wait.assert_called_once()
        self.assertEqual(p.snapshot()["cold_fallbacks"],1)

    def test_environment_change_during_wait_cannot_consume_new_slot(self):
        p=self.pool()
        self.preparing(p,130)
        other=self.slot()
        def changed(timeout):
            p._generation+=1
            p._environment={"SYNTH":"B"}
            p._ready.append(other)
        with patch.object(p._available,"wait",side_effect=changed):
            self.assertIsNone(p.take({"SYNTH":"A"}))
        self.assertEqual(p._ready,[other])
        self.assertEqual(p.snapshot()["warm_dispatches"],0)
        self.assertEqual(p.snapshot()["cold_fallbacks"],1)

    def test_close_during_wait_never_assigns(self):
        p=self.pool()
        self.preparing(p,130)
        def closed(timeout):
            p._closed=True
        with patch.object(p._available,"wait",side_effect=closed):
            self.assertIsNone(p.take({"SYNTH":"A"}))
        self.assertEqual(p.snapshot()["warm_dispatches"],0)
        self.assertEqual(p.snapshot()["cold_fallbacks"],1)

    def test_expiring_slot_never_receives_job(self):
        p=self.pool()
        expired=self.slot()
        expired.borrow_deadline_ns=time.perf_counter_ns()-1
        fresh=self.slot()
        p._ready.extend([expired,fresh])
        self.assertIs(p.take({"SYNTH":"A"}),fresh)
        expired.discard_unused.assert_called_once()
        self.assertEqual(p._retiring,[expired])
        self.assertEqual(p.snapshot()["retiring_workers"],1)

    def test_retiring_slot_counts_until_actual_exit(self):
        p=self.pool()
        old=self.slot()
        p._retiring.append(old)
        p._ready.append(self.slot())
        with patch("rdc.warm_terminal.threading.Thread") as thread:
            WarmWorkerPool._fill(p)
            thread.assert_not_called()
            old.process.poll.return_value=0
            p._prune()
            self.assertFalse(p._retiring)
            WarmWorkerPool._fill(p)
            thread.assert_called_once()

    def test_environment_change_retires_old_slots_before_refill(self):
        p=self.pool()
        old=self.slot()
        p._ready.append(old)
        self.assertIsNone(p.take({"SYNTH":"B"}))
        old.discard_unused.assert_called_once()
        self.assertEqual(p._retiring,[old])
        self.assertEqual(p.snapshot()["retiring_workers"],1)

if __name__=="__main__":
    unittest.main()
