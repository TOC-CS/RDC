"""Synthetic host fault regression; no live device or input."""
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class ConflictDecisionTests(unittest.TestCase):
    def test_conflicting_wrapper_result_is_terminal_uncertainty(self):
        for fault in (None, RuntimeError('clock'), KeyboardInterrupt()):
            with self.subTest(fault=type(fault).__name__):
                clock, slot = Clock(), loop.LocalReportSlot()
                mobile = Fixture(clock)
                original = mobile.call
                calls = []
                armed = False
                def call(name, args):
                    nonlocal armed
                    if name != 'rdc_mobile_visual_gesture':
                        return original(name, args)
                    calls.append(name)
                    session = mobile._sessions[SID]
                    permit = session['_local_dispatch_admission']
                    clock.advance(301)
                    try:
                        permit.enter(*session['_local_dispatch_binding'])
                    except loop.RDCError:
                        armed = True
                        return {'session_id': SID, 'performed': 'visual_gesture',
                                'frame_status': 'unavailable'}
                    self.fail('permit did not expire')
                def now():
                    nonlocal armed
                    if armed:
                        armed = False
                        if fault is not None:
                            raise fault
                    return clock.ns()
                mobile.call = call
                with patch.object(loop, 'perf_counter_ns', now):
                    if fault is None:
                        loop.run_local_control(mobile, SID, lambda _: gesture(), max_actions=2, report_slot=slot)
                    else:
                        with self.assertRaises(type(fault)) as caught:
                            loop.run_local_control(mobile, SID, lambda _: gesture(), max_actions=2, report_slot=slot)
                        self.assertIs(fault, caught.exception)
                report = slot.read()
                self.assertIsNotNone(report)
                self.assertEqual(8, report['terminal_report_version'])
                row = report['samples'][0]
                self.assertEqual('expired_permit_matching_wrapper', row['evidence_conflict'])
                self.assertEqual('unknown', row['native_action_state'])
                self.assertFalse(row['acknowledged'])
                self.assertFalse(row['feedback_verified'])
                self.assertEqual(0, report['wrapper_acknowledged_actions'])
                self.assertEqual(1, report['native_action_outcomes']['unknown'])
                self.assertEqual(1, len(calls))
                self.assertEqual(1, len(report['publication_phases']))
                self.assertFalse(mobile._lock._is_owned())
                self.assertIsNone(mobile._sessions[SID]['observation_id'])
                loop._validate_local_report(report)
                if fault is None:
                    for missing in (('dispatch_wall_ms',), ('closed_loop_ms',),
                                    ('dispatch_wall_ms', 'closed_loop_ms')):
                        with self.subTest(missing=missing), self.assertRaises(ValueError):
                            loop._validate_local_report(report | {'samples': [
                                {k: v for k, v in row.items() if k not in missing}]})
                    with self.assertRaises(ValueError):
                        loop._validate_local_report(report | {'cleanup_status': 'not_run'})
                    with self.assertRaises(ValueError):
                        loop._validate_local_report(report | {'samples': [
                            row | {'dispatch_wall_ms': row['dispatch_wall_ms'] - 1}]})
                for change in ({'acknowledged': True}, {'native_action_state': 'proven_not_submitted'},
                               {'evidence_conflict': 'other'}, {'feedback_verified': True},
                               {'expired_before_dispatch': True}):
                    with self.assertRaises(ValueError):
                        loop._validate_local_report(report | {'samples': [row | change]})
                with self.assertRaises(ValueError):
                    loop._validate_local_report(report | {'terminal_report_version': 2})

    def test_expiry_flag_survives_cancellation_and_clock_fault(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        original = mobile.call
        primary = KeyboardInterrupt()
        armed = False
        def call(name, args):
            nonlocal armed
            if name != 'rdc_mobile_visual_gesture':
                return original(name, args)
            session = mobile._sessions[SID]
            clock.advance(301)
            try:
                session['_local_dispatch_admission'].enter(*session['_local_dispatch_binding'])
            except loop.RDCError:
                armed = True
                raise primary
            self.fail('permit did not expire')
        def now():
            nonlocal armed
            if armed:
                armed = False
                raise RuntimeError('secondary clock')
            return clock.ns()
        mobile.call = call
        with patch.object(loop, 'perf_counter_ns', now):
            with self.assertRaises(KeyboardInterrupt) as caught:
                loop.run_local_control(mobile, SID, lambda _: gesture(), report_slot=slot)
        self.assertIs(primary, caught.exception)
        report = slot.read()
        self.assertIsNotNone(report)
        row = report['samples'][0]
        self.assertTrue(row['expired_before_dispatch'])
        self.assertEqual('proven_not_submitted', row['native_action_state'])
        loop._validate_local_report(report)

    def test_decision_cancellation_preserves_primary_and_outcome(self):
        for primary in (KeyboardInterrupt(), SystemExit(3)):
            with self.subTest(primary=type(primary).__name__):
                clock, slot = Clock(), loop.LocalReportSlot()
                mobile = Fixture(clock)
                armed = False
                def decide(_):
                    nonlocal armed
                    armed = True
                    raise primary
                def now():
                    nonlocal armed
                    if armed:
                        armed = False
                        raise RuntimeError('secondary clock')
                    return clock.ns()
                with patch.object(loop, 'perf_counter_ns', now):
                    with self.assertRaises(type(primary)) as caught:
                        loop.run_local_control(mobile, SID, decide, report_slot=slot)
                self.assertIs(primary, caught.exception)
                report = slot.read()
                self.assertIsNotNone(report)
                self.assertEqual('unknown', report['decision_attempts'][0]['outcome'])
                self.assertNotIn('decision_ms', report['decision_attempts'][0])
                self.assertEqual(0, report['wrapper_call_attempts'])
                self.assertFalse(mobile._lock._is_owned())
                loop._validate_local_report(report)

    def test_conflict_after_verified_row_and_cleanup_cancellation(self):
        clock, slot = Clock(), loop.LocalReportSlot()
        mobile = Fixture(clock)
        original = mobile.call
        primary = KeyboardInterrupt('preview cleanup')
        actions = 0
        def call(name, args):
            nonlocal actions
            if name != 'rdc_mobile_visual_gesture':
                return original(name, args)
            actions += 1
            if actions == 1:
                return original(name, args)
            session = mobile._sessions[SID]
            clock.advance(301)
            try:
                session['_local_dispatch_admission'].enter(*session['_local_dispatch_binding'])
            except loop.RDCError:
                # Even a plausible captured result must not be accepted.
                return {'session_id': SID, 'performed': 'visual_gesture',
                        'frame_status': 'captured'}
            self.fail('permit did not expire')
        mobile.call = call
        with patch.object(loop, 'perf_counter_ns', clock.ns), patch.object(
                mobile._local_preview_feed, 'end', side_effect=primary):
            with self.assertRaises(KeyboardInterrupt) as caught:
                loop.run_local_control(mobile, SID, lambda _: gesture(), max_actions=3, report_slot=slot)
        self.assertIs(primary, caught.exception)
        report = slot.read()
        self.assertIsNotNone(report)
        self.assertEqual(8, report['terminal_report_version'])
        self.assertEqual('preview end', report['terminal_cancellation_stage'])
        self.assertEqual(2, actions)
        self.assertEqual(1, report['host_feedback_verified_actions'])
        self.assertEqual(1, report['wrapper_acknowledged_actions'])
        self.assertEqual(2, len(report['publication_phases']))
        self.assertEqual('expired_permit_matching_wrapper', report['samples'][-1]['evidence_conflict'])
        self.assertFalse(mobile._lock._is_owned())
        loop._validate_local_report(report)
        row = report['samples'][-1]
        with self.assertRaises(ValueError):
            loop._validate_local_report(report | {'samples': report['samples'][:-1] + [
                row | {'dispatch_wall_ms': row['dispatch_wall_ms'] - 1}]})

    def test_conflict_status_requires_actual_body_fault(self):
        for sequence in (1, 2):
            for body_fault in (False, True):
                with self.subTest(sequence=sequence, body_fault=body_fault):
                    clock, slot = Clock(), loop.LocalReportSlot()
                    mobile = Fixture(clock)
                    original = mobile.call
                    actions = 0
                    armed = False
                    primary = RuntimeError('return clock')
                    def call(name, args):
                        nonlocal actions, armed
                        if name != 'rdc_mobile_visual_gesture':
                            return original(name, args)
                        actions += 1
                        if actions < sequence:
                            return original(name, args)
                        session = mobile._sessions[SID]
                        clock.advance(301)
                        try:
                            session['_local_dispatch_admission'].enter(*session['_local_dispatch_binding'])
                        except loop.RDCError:
                            armed = body_fault
                            return {'session_id': SID, 'performed': 'visual_gesture',
                                    'frame_status': 'unavailable'}
                        self.fail('permit did not expire')
                    def now():
                        nonlocal armed
                        if armed:
                            armed = False
                            raise primary
                        return clock.ns()
                    mobile.call = call
                    with patch.object(loop, 'perf_counter_ns', now):
                        if body_fault:
                            with self.assertRaises(RuntimeError) as caught:
                                loop.run_local_control(mobile, SID, lambda _: gesture(),
                                                       max_actions=3, report_slot=slot)
                            self.assertIs(primary, caught.exception)
                        else:
                            loop.run_local_control(mobile, SID, lambda _: gesture(),
                                                   max_actions=3, report_slot=slot)
                    report = slot.read()
                    loop._validate_local_report(report)
                    self.assertEqual(sequence, actions)
                    self.assertFalse(mobile._lock._is_owned())
                    row = report['samples'][-1]
                    if body_fault:
                        variants = {'lost_body_classification': report | {'terminal_failure': None}}
                    else:
                        variants = {
                            'fabricated_body_status': report | {'status': 'internal_error'},
                            'cleanup_only_missing_return': report | {
                                'status': 'internal_error', 'terminal_failure': 'cleanup',
                                'cleanup_status': 'failed', 'cleanup_failures': ['preview end'],
                                'samples': report['samples'][:-1] + [
                                    {k: v for k, v in row.items()
                                     if k not in ('dispatch_wall_ms', 'closed_loop_ms')}]},
                        }
                    for name, variant in variants.items():
                        with self.subTest(variant=name), self.assertRaises(ValueError):
                            loop._validate_local_report(variant)
