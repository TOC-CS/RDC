"""Bounded diagnostic evidence from synthetic host fixtures only."""
import json
import unittest
from unittest.mock import patch
from rdc.mobile_local_loop import run_local_control, _finalize_local_report
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture


class TerminalEvidenceTests(unittest.TestCase):
    def setUp(self):
        self.clock=Clock()
        self.mobile=Fixture(self.clock)

    def run_loop(self,decide,**kwargs):
        with patch('rdc.mobile_local_loop.perf_counter_ns',self.clock.ns):
            return run_local_control(self.mobile,SID,decide,**kwargs)

    def actions(self):
        return [a for n,a in self.mobile.calls if n=='rdc_mobile_visual_gesture']

    def check_counts(self,r,rows,wrapper,host,unknown):
        self.assertEqual(rows,r['admitted_local_actions'])
        self.assertIsNone(r['upstream_offered_actions'])
        self.assertEqual(wrapper,r['acknowledged_actions'])
        self.assertEqual(wrapper,r['wrapper_acknowledged_actions'])
        self.assertEqual(host,r['host_feedback_verified_actions'])
        self.assertEqual(0,r['protocol_acknowledged_actions'])
        self.assertEqual({'protocol_ack':0,'proven_not_submitted':0,'unknown':unknown},
                         r['native_action_outcomes'])
        self.assertFalse(r['physical_qualification'])

    def test_success_keeps_wrapper_and_native_evidence_distinct(self):
        r=self.run_loop(lambda frame:gesture())
        self.check_counts(r,1,1,1,1)
        self.assertEqual('complete',r['cleanup_status'])
        self.assertIsNone(r['terminal_failure'])
        self.assertEqual([],r['cleanup_failures'])

    def test_cleanup_exception_retains_completed_sample(self):
        failure=RuntimeError('private cleanup fixture text')
        with patch.object(self.mobile._local_preview_feed,'end',side_effect=failure):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(lambda frame:gesture())
        self.assertIs(failure,caught.exception)
        r=caught.exception.rdc_local_report
        self.check_counts(r,1,1,1,1)
        self.assertEqual('action_limit',r['status'])
        self.assertEqual('cleanup',r['terminal_failure'])
        self.assertEqual('failed',r['cleanup_status'])
        self.assertEqual(['preview end'],r['cleanup_failures'])
        self.assertNotIn(str(failure),json.dumps(r))
        self.assertEqual(1,len(self.actions()))

    def test_primary_and_cleanup_faults_keep_original_exception(self):
        failure=RuntimeError('private primary fixture text')
        feed=self.mobile._local_preview_feed
        with patch.object(feed,'publish',side_effect=failure), \
             patch.object(feed,'end',side_effect=RuntimeError('private second fault')):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(lambda frame:None)
        self.assertIs(failure,caught.exception)
        r=caught.exception.rdc_local_report
        self.check_counts(r,0,0,0,0)
        self.assertEqual('internal_error',r['status'])
        self.assertEqual('body',r['terminal_failure'])
        self.assertEqual(['preview end'],r['cleanup_failures'])
        self.assertNotIn('private',json.dumps(r))
        self.assertEqual([],self.actions())

    def test_pre_dispatch_cleanup_fault_keeps_unknown_row(self):
        failure=RuntimeError('fixture revoke fault')
        with patch.object(self.mobile._local_preview_feed,'revoke',side_effect=failure):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(lambda frame:gesture())
        self.assertIs(failure,caught.exception)
        r=caught.exception.rdc_local_report
        self.check_counts(r,1,0,0,1)
        self.assertNotIn('closed_loop_ms',r['samples'][0])
        self.assertEqual([],self.actions())
        self.assertEqual(['preview revoke'],r['cleanup_failures'])

    def test_invalid_request_has_no_fabricated_offered_count(self):
        r=self.run_loop(lambda frame:None,max_actions=0)
        self.check_counts(r,0,0,0,0)
        self.assertEqual('not_run',r['cleanup_status'])
        self.assertEqual('invalid_arguments',r['status'])

    def test_maximum_row_count_remains_bounded(self):
        r=self.run_loop(lambda frame:gesture(),max_actions=32)
        self.check_counts(r,32,32,32,32)
        self.assertEqual(32,len(r['samples']))
        self.assertLess(len(json.dumps(r).encode()),65536)
        self.assertEqual('action_limit',r['status'])

    def test_release_failure_does_not_mask_primary(self):
        original=self.mobile._lock
        class FaultAfterRelease:
            def acquire(self,*args,**kwargs):
                return original.acquire(*args,**kwargs)
            def release(self):
                original.release()
                raise RuntimeError('private release fault')
        self.mobile._lock=FaultAfterRelease()
        failure=RuntimeError('private body fault')
        with patch.object(self.mobile._local_preview_feed,'publish',side_effect=failure):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(lambda frame:None)
        self.assertIs(failure,caught.exception)
        r=caught.exception.rdc_local_report
        self.assertEqual('body',r['terminal_failure'])
        self.assertEqual('failed',r['cleanup_status'])
        self.assertEqual(['execution lock release'],r['cleanup_failures'])
        self.assertNotIn('private',json.dumps(r))


    def test_mixed_protocol_and_wrapper_counts_remain_independent(self):
        r={'samples':[
            {'native_action_state':'protocol_ack','acknowledged':False,'feedback_verified':False},
            {'native_action_state':'proven_not_submitted','acknowledged':False,'feedback_verified':False},
            {'native_action_state':'unknown','acknowledged':True,'feedback_verified':True},
            {'acknowledged':False,'feedback_verified':False},
        ],'acknowledged_actions':1,'physical_qualification':False}
        result=_finalize_local_report(r)
        self.assertEqual(4,result['admitted_local_actions'])
        self.assertEqual(1,result['protocol_acknowledged_actions'])
        self.assertEqual(1,result['wrapper_acknowledged_actions'])
        self.assertEqual(1,result['host_feedback_verified_actions'])
        self.assertEqual({'protocol_ack':1,'proven_not_submitted':1,'unknown':2},
                         result['native_action_outcomes'])
        self.assertIsNone(result['upstream_offered_actions'])
        self.assertFalse(result['physical_qualification'])
