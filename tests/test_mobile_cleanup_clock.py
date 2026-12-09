"""Synthetic cleanup timer faults; no device, transport or capture."""
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from rdc import mobile_local_loop as loop


class CleanupClockTests(unittest.TestCase):
    def exercise(self, primary, sites, action=False):
        def trial(fail_at=(), original=None):
            clock = Clock()
            mobile = Fixture(clock)
            slot = loop.LocalReportSlot()
            calls = 0
            faults = [RuntimeError('private synthetic clock fault') for _ in fail_at]
            def sample():
                nonlocal calls
                calls += 1
                if calls in fail_at:
                    raise faults[fail_at.index(calls)]
                return clock.ns()
            def decide(frame):
                clock.advance(5)
                if original is not None:
                    raise original
                return gesture() if action else None
            caught = None
            with patch.object(loop, 'perf_counter_ns', sample):
                try:
                    loop.run_local_control(mobile, SID, decide, report_slot=slot)
                except BaseException as exc:
                    caught = exc
            return calls, mobile, slot, caught, faults
        n, _, _, _, _ = trial(original=primary)
        fail_at = tuple(n - 1 if site == 'cleanup_entry' else n for site in sites)
        _, mobile, slot, caught, faults = trial(fail_at, primary)
        self.assertIs(caught, primary if primary is not None else faults[0])
        self.assertFalse(mobile._lock._is_owned())
        self.assertIsNone(mobile._sessions[SID]['observation_id'])
        self.assertIsNone(mobile._local_preview_feed.read(SID))
        self.assertIsNone(mobile._local_preview_feed._token)
        report = slot.read()
        self.assertIsNotNone(report)
        self.assertEqual(3, report['terminal_report_version'])
        self.assertEqual(list(sites), report['clock_failures'])
        self.assertEqual('complete', report['cleanup_status'])
        self.assertEqual('body' if primary is not None else 'clock', report['terminal_failure'])
        self.assertEqual('cleanup_exit' in sites, report['total_ms'] is None)
        self.assertIsNone(report['cleanup_ms'])
        self.assertEqual('cleanup_entry' in sites, report['cleanup_entry_ms'] is None)
        if 'cleanup_exit' in sites:
            self.assertIsNone(report['final_host_visual_tail_ms'])
            self.assertIsNone(report['final_host_feedback_tail_ms'])
        else:
            self.assertIsNotNone(report['final_host_visual_tail_ms'])
        self.assertEqual(int(action), report['wrapper_call_attempts'])
        self.assertFalse(report['physical_qualification'])
        self.assertNotIn('_host_frame_ready', str(report))
        self.assertNotIn('private synthetic', str(report))
        loop._validate_local_report(report)
        return report

    def test_entry_exit_and_double_fault_preserve_cleanup_and_primary(self):
        for primary in (None, KeyboardInterrupt()):
            for sites in (('cleanup_entry',), ('cleanup_exit',), ('cleanup_entry', 'cleanup_exit')):
                with self.subTest(primary=type(primary).__name__, sites=sites):
                    self.exercise(primary, sites)

    def test_verified_feedback_survives_missing_cleanup_clock(self):
        for sites in (('cleanup_entry',), ('cleanup_exit',)):
            with self.subTest(sites=sites):
                report = self.exercise(None, sites, action=True)
                self.assertEqual(1, report['host_feedback_verified_actions'])
                self.assertEqual(55., report['samples'][0]['closed_loop_ms'])
                self.assertEqual('action_limit', report['status'])

    def test_partial_schema_rejects_contradictions(self):
        report = self.exercise(None, ('cleanup_exit',), action=True)
        for change in ({'total_ms': 55.}, {'cleanup_ms': 0.},
                       {'cleanup_entry_ms': 1.}, {'final_host_visual_tail_ms': 0.},
                       {'clock_failures': ['cleanup_entry']}, {'terminal_report_version': 2}):
            with self.subTest(change=change):
                with self.assertRaises(ValueError):
                    loop._validate_local_report(report | change)



    def test_failed_preview_end_is_quarantined_even_with_clock_faults(self):
        clock = Clock()
        mobile = Fixture(clock)
        slot = loop.LocalReportSlot()
        primary = KeyboardInterrupt()
        cleanup_error = RuntimeError('synthetic preview end')
        calls = 0
        def sample():
            nonlocal calls
            calls += 1
            # Normal initial capture, publication, decision sample, then
            # cleanup entry/exit. Both terminal samples fail.
            if calls in (8, 9):
                raise RuntimeError('synthetic timer')
            return clock.ns()
        def decide(frame):
            raise primary
        with patch.object(loop, 'perf_counter_ns', sample), patch.object(
                mobile._local_preview_feed, 'end', side_effect=cleanup_error) as end:
            with self.assertRaises(KeyboardInterrupt) as caught:
                loop.run_local_control(mobile, SID, decide, report_slot=slot)
        self.assertIs(primary, caught.exception)
        self.assertEqual(1, end.call_count)
        self.assertFalse(mobile._lock._is_owned())
        self.assertIsNone(mobile._sessions[SID]['observation_id'])
        self.assertIsNotNone(mobile._local_preview_feed._token)
        self.assertTrue(mobile._local_preview_feed._quarantined)
        with self.assertRaises(loop.RDCError):
            mobile._local_preview_feed.read(SID)
        with self.assertRaises(RuntimeError):
            mobile._local_preview_feed.begin(SID)
        report = slot.read()
        self.assertEqual(['preview end'], report['cleanup_failures'])
        self.assertEqual(['cleanup_entry', 'cleanup_exit'], report['clock_failures'])
        self.assertEqual('failed', report['cleanup_status'])
        self.assertEqual('body', report['terminal_failure'])
        self.assertIsNone(report['total_ms'])
        self.assertEqual(0, report['wrapper_call_attempts'])
        loop._validate_local_report(report)

    def test_maximum_action_report_remains_bounded_under_exit_fault(self):
        clock = Clock()
        mobile = Fixture(clock)
        slot = loop.LocalReportSlot()
        armed = False
        fault = RuntimeError('terminal clock')
        real_release = mobile._lock.release
        class LockProxy:
            def acquire(self, *args, **kwargs):
                return original_lock.acquire(*args, **kwargs)
            def release(self):
                nonlocal armed
                real_release()
                armed = True
        original_lock = mobile._lock
        mobile._lock = LockProxy()
        def sample():
            if armed:
                raise fault
            return clock.ns()
        with patch.object(loop, 'perf_counter_ns', sample):
            with self.assertRaises(RuntimeError) as caught:
                loop.run_local_control(mobile, SID, lambda frame: gesture(),
                                       max_actions=loop.MAX_ACTIONS, report_slot=slot)
        self.assertIs(fault, caught.exception)
        report = slot.read()
        self.assertEqual(loop.MAX_ACTIONS, report['host_feedback_verified_actions'])
        self.assertEqual(loop.MAX_ACTIONS, report['wrapper_call_attempts'])
        self.assertIsNone(report['total_ms'])
        self.assertLessEqual(len(slot._encoded), 65536)
        self.assertFalse(original_lock._is_owned())
        loop._validate_local_report(report)

    def test_mixed_terminal_cancellation_takes_precedence(self):
        for entry, end_error, exit_error, stage in (
                (KeyboardInterrupt(), RuntimeError('end'), None, 'cleanup_entry'),
                (RuntimeError('entry'), None, KeyboardInterrupt(), 'cleanup_exit'),
                (None, RuntimeError('end'), KeyboardInterrupt(), 'cleanup_exit'),
                (RuntimeError('entry'), KeyboardInterrupt(), None, 'preview end'),
                (None, KeyboardInterrupt(), None, 'preview end')):
            with self.subTest(stage=stage, entry=type(entry).__name__):
                clock = Clock()
                mobile = Fixture(clock)
                slot = loop.LocalReportSlot()
                calls = 0
                def sample():
                    nonlocal calls
                    calls += 1
                    if calls == 8 and entry is not None:
                        raise entry
                    if calls == 9 and exit_error is not None:
                        raise exit_error
                    return clock.ns()
                real_end = mobile._local_preview_feed.end
                def end(token):
                    if end_error is not None:
                        raise end_error
                    return real_end(token)
                cancellation = next(x for x in (entry, end_error, exit_error)
                                    if isinstance(x, KeyboardInterrupt))
                with patch.object(loop, 'perf_counter_ns', sample), patch.object(
                        mobile._local_preview_feed, 'end', side_effect=end) as teardown:
                    with self.assertRaises(KeyboardInterrupt) as caught:
                        loop.run_local_control(mobile, SID, lambda frame: None, report_slot=slot)
                self.assertIs(cancellation, caught.exception)
                self.assertEqual(1, teardown.call_count)
                self.assertFalse(mobile._lock._is_owned())
                self.assertIsNone(mobile._sessions[SID]['observation_id'])
                report = slot.read()
                self.assertIsNotNone(report)
                self.assertEqual(4, report['terminal_report_version'])
                self.assertEqual(stage, report['terminal_cancellation_stage'])
                self.assertEqual('clock' if stage.startswith('cleanup_') else 'cleanup',
                                 report['terminal_failure'])
                self.assertEqual(['preview end'] if end_error else [], report['cleanup_failures'])
                self.assertEqual(0, report['wrapper_call_attempts'])
                self.assertFalse(report['physical_qualification'])
                loop._validate_local_report(report)
                for change in ({'terminal_cancellation_stage': 'unknown'},
                               {'terminal_cancellation_stage': 'execution lock release'},
                               {'terminal_report_version': 3}):
                    with self.assertRaises(ValueError):
                        loop._validate_local_report(report | change)
                if end_error:
                    self.assertTrue(mobile._local_preview_feed._quarantined)
                    with self.assertRaises(loop.RDCError):
                        mobile._local_preview_feed.read(SID)
                else:
                    self.assertIsNone(mobile._local_preview_feed.read(SID))

    def test_claimed_slot_preserves_prelock_clock_faults(self):
        for stage in ('startup', 'invalid_arguments', 'busy'):
            for fault in (RuntimeError('clock'), KeyboardInterrupt()):
                with self.subTest(stage=stage, fault=type(fault).__name__):
                    clock = Clock()
                    mobile = Fixture(clock)
                    slot = loop.LocalReportSlot()
                    calls = 0
                    class BusyLock:
                        def acquire(self, **kwargs):
                            return False
                        def release(self):
                            self.fail('foreign lock released')
                    if stage == 'busy':
                        mobile._lock = BusyLock()
                    def sample():
                        nonlocal calls
                        calls += 1
                        if calls == (1 if stage == 'startup' else 2):
                            raise fault
                        return clock.ns()
                    with patch.object(loop, 'perf_counter_ns', sample):
                        with self.assertRaises(type(fault)) as caught:
                            loop.run_local_control(mobile, SID, lambda frame: None,
                                max_actions=0 if stage == 'invalid_arguments' else 1,
                                report_slot=slot)
                    self.assertIs(fault, caught.exception)
                    report = slot.read()
                    self.assertIsNotNone(report)
                    self.assertEqual(5, report['terminal_report_version'])
                    self.assertEqual(stage, report['prelock_clock_failure'])
                    self.assertEqual(not isinstance(fault, Exception), report['prelock_interrupted'])
                    self.assertEqual('internal_error' if stage == 'startup' else stage, report['status'])
                    self.assertEqual('not_run', report['cleanup_status'])
                    self.assertEqual('clock', report['terminal_failure'])
                    self.assertIsNone(report['total_ms'])
                    self.assertEqual([], report['samples'])
                    self.assertEqual([], mobile.calls)
                    loop._validate_local_report(report)
                    for change in ({'total_ms': 0}, {'prelock_interrupted': 1},
                                   {'cleanup_status': 'complete'},
                                   {'status': 'action_limit'}):
                        with self.assertRaises(ValueError):
                            loop._validate_local_report(report | change)
                    with self.assertRaises(loop.RDCError):
                        slot._claim()
