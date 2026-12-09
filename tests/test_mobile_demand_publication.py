"""Synthetic host-only fault injection for demand and preview accounting."""
import unittest
from unittest.mock import patch
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture

class DemandPublicationTests(unittest.TestCase):
    def setUp(self):
        self.clock=Clock()
        self.mobile=Fixture(self.clock)
    def run_loop(self, decide, **kwargs):
        with patch('rdc.mobile_local_loop.perf_counter_ns',self.clock.ns):
            from rdc.mobile_local_loop import run_local_control
            return run_local_control(self.mobile,SID,decide,**kwargs)
    def actions(self):
        return [a for n,a in self.mobile.calls if n=='rdc_mobile_visual_gesture']

    def test_initial_publish_rejection_stops_before_decision(self):
        with patch.object(self.mobile._local_preview_feed,'publish',return_value=False):
            r=self.run_loop(lambda f:self.fail('decision after rejected publication'))
        self.assertEqual('preview_publication_failed',r['status'])
        self.assertEqual(0,len(self.actions()))
        self.assertEqual({'accepted':0,'rejected':1,'error':0},r['preview_publication_outcomes'])

    def test_post_action_publish_rejection_preserves_host_feedback(self):
        with patch.object(self.mobile._local_preview_feed,'publish',side_effect=[True,False]):
            r=self.run_loop(lambda f:gesture(),max_actions=2)
        self.assertEqual('preview_publication_failed',r['status'])
        self.assertEqual(1,len(self.actions()))
        self.assertEqual(1,r['host_feedback_verified_actions'])
        self.assertEqual({'accepted':1,'rejected':1,'error':0},r['preview_publication_outcomes'])

    def test_publication_throw_retains_original_error(self):
        exc=RuntimeError('fixture')
        with patch.object(self.mobile._local_preview_feed,'publish',side_effect=[True,exc]):
            with self.assertRaises(RuntimeError) as caught:
                self.run_loop(lambda f:gesture(),max_actions=2)
        self.assertIs(exc,caught.exception)
        r=exc.rdc_local_report
        self.assertEqual(1,r['host_feedback_verified_actions'])
        self.assertEqual({'accepted':1,'rejected':0,'error':1},r['preview_publication_outcomes'])
        self.assertEqual(1,len(self.actions()))

    def test_early_decision_deadline_is_retained_without_admission(self):
        def decide(f):
            self.clock.advance(310)
            return gesture()
        r=self.run_loop(decide)
        self.assertEqual('decision_deadline',r['status'])
        self.assertEqual(0,r['admitted_local_actions'])
        self.assertEqual(1,r['local_decision_attempts'])
        self.assertEqual('decision_deadline',r['decision_attempts'][0]['outcome'])
        self.assertEqual(310,r['decision_attempts'][0]['decision_ms'])
        self.assertEqual(0,r['wrapper_call_attempts'])
        self.assertEqual([],self.actions())
