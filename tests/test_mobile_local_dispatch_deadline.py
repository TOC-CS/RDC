"""Late native preflight must not turn a valid local decision into stale input."""
import unittest
from unittest.mock import patch

from tests.test_mobile_local_control_loop import Clock, gesture
from tests.test_mobile_visual_input import VisualDriver

PROFILE={'first':{'platformName':'iOS','automationName':'XCUITest',
    'endpoint':'http://127.0.0.1:4723',
    'capabilities':{'appium:udid':'fixture-tablet','appium:bundleId':'org.example.first'}}}


class DelayedValidationDriver(VisualDriver):
    def __init__(self, clock):
        self.clock=clock
        self.validation_ms=0
        self.after_dispatch_ms=0
        super().__init__(PROFILE)

    def _http(self,profile,method,path,body=None,timeout=35,*,dispatch_context=None):
        result=super()._http(profile,method,path,body,timeout,dispatch_context=dispatch_context)
        if method=='GET' and '/element/' in path and path.endswith('/rect'):
            self.clock.advance(self.validation_ms)
        if method=='POST' and path.endswith('/actions'):
            self.clock.advance(self.after_dispatch_ms)
        return result


class LocalDispatchDeadlineTests(unittest.TestCase):
    def setUp(self):
        self.clock=Clock()
        self.mobile=DelayedValidationDriver(self.clock)
        self.addCleanup(self.mobile.close)
        self.sid=self.mobile.call('rdc_mobile_start',{'profile':'first'})['session_id']

    def actions(self):
        return [(method,body) for method,path,body in self.mobile.calls
                if path.endswith('/actions')]

    def local(self):
        with patch('rdc.mobile_local_loop.perf_counter_ns',self.clock.ns), \
             patch('rdc.mobile.time.perf_counter',self.clock):
            return self.mobile.run_local_control(self.sid,lambda frame:gesture(),
                    max_actions=1,max_edge=400)

    def test_delayed_anchor_validation_exhausts_budget_before_actual_post(self):
        # A 50ms down phase plus 50ms requested movement must still fit.
        self.mobile.validation_ms=201
        receipt=self.local()
        self.assertEqual('dispatch_deadline',receipt['status'])
        self.assertEqual(0,receipt['acknowledged_actions'])
        self.assertEqual([],self.actions(),'expired action must never reach driver')
        self.assertTrue(receipt['samples'][0]['expired_before_dispatch'])
        self.assertIsNone(self.mobile._sessions[self.sid]['observation_id'])
        self.assertNotIn('_local_dispatch_admission',self.mobile._sessions[self.sid])

    def test_exact_remaining_duration_boundary_is_admitted(self):
        self.mobile.validation_ms=200
        receipt=self.local()
        self.assertEqual('action_limit',receipt['status'])
        self.assertEqual(1,receipt['acknowledged_actions'])
        self.assertEqual(['POST'],[method for method,_ in self.actions()])

    def test_late_completion_of_an_admitted_action_is_not_replayed(self):
        self.mobile.validation_ms=150
        self.mobile.after_dispatch_ms=175
        receipt=self.local()
        self.assertEqual('closed_loop_deadline',receipt['status'])
        self.assertEqual(1,receipt['acknowledged_actions'])
        self.assertEqual(['POST'],[method for method,_ in self.actions()])
        self.assertNotIn('_local_dispatch_admission',self.mobile._sessions[self.sid])

    def test_no_unused_clock_between_local_admission_and_post(self):
        def clock():
            permit = self.mobile._sessions[self.sid].get('_local_dispatch_admission')
            if permit is not None and permit._state == 'entered' and not self.actions():
                raise RuntimeError('synthetic unused native timer fault')
            return self.clock()
        with patch('rdc.mobile_local_loop.perf_counter_ns', self.clock.ns), \
             patch('rdc.mobile.time.perf_counter', clock):
            receipt = self.mobile.run_local_control(self.sid, lambda frame: gesture(),
                max_actions=1, max_edge=400)
        self.assertEqual('action_limit', receipt['status'])
        self.assertEqual(1, receipt['protocol_acknowledged_actions'])
        self.assertEqual(['POST'], [method for method, _ in self.actions()])

    def test_expired_local_budget_does_not_leak_to_later_explicit_action(self):
        self.mobile.validation_ms=201
        self.assertEqual('dispatch_deadline',self.local()['status'])
        self.assertEqual([],self.actions())
        frame=self.mobile.call('rdc_mobile_screenshot',{'session_id':self.sid,
            'include_observation':True})
        result=self.mobile.call('rdc_mobile_visual_gesture',{'session_id':self.sid,
            'observation_id':frame['observation_id'],'touches':[{'start_x':20,
            'start_y':30,'end_x':40,'end_y':50}],'move_ms':50})
        self.assertEqual('visual_gesture',result['performed'])
        self.assertEqual(['POST'],[method for method,_ in self.actions()])


if __name__=='__main__': unittest.main()
