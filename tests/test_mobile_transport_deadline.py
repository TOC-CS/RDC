"""Synthetic request-boundary tests; all driver and network I/O mocked."""
import unittest
from email.message import Message
from unittest.mock import patch
from rdc.mobile import Mobile
from tests.test_mobile_local_control_loop import Clock, gesture
from tests.test_mobile_local_dispatch_deadline import DelayedValidationDriver

class TransportDeadlineTests(unittest.TestCase):
    def exercise(self, delay, fault=None, route="http", slot=None, max_actions=1):
        clock = Clock()
        requests = []
        class Response:
            status = 200
            will_close = False
            headers = Message()
            headers['Content-Length'] = '14'
            def __enter__(self): return self
            def __exit__(self, *args): pass
            def read(self, *args): return b'{"value":null}'
        def prepare():
            clock.advance(delay)
            if fault == 'missing-context':
                driver._native_dispatch_context.request = None
            if fault == 'foreign-context':
                driver._native_dispatch_context.request = object()
            if fault in ('missing-invocation', 'foreign-invocation'):
                from rdc.mobile_local_loop import _local_invocation
                _local_invocation.set(None if fault == 'missing-invocation' else (object(), object(), object()))
        def submit(method):
            requests.append(method)
            if fault == 'request':
                raise OSError('fixture request failure')
            if fault == 'post-gate-late':
                clock.advance(101)
        class Opener:
            def open(self, request, timeout):
                submit(request.get_method())
                return Response()
        def opener(*args, **kwargs):
            prepare()
            return Opener()
        class Connection:
            def __init__(self, *args, **kwargs): self.sock = self
            def settimeout(self, timeout): prepare()
            def request(self, method, target, **kwargs):
                submit(method)
            def getresponse(self): return Response()
            def close(self): pass
        class Driver(DelayedValidationDriver):
            def _http(self, profile, method, path, body=None, timeout=35, *, dispatch_context=None):
                if method == 'POST' and path.endswith('/actions'):
                    return Mobile._http(self, profile, method, path, body, timeout, dispatch_context=dispatch_context)
                result = super()._http(profile, method, path, body, timeout, dispatch_context=dispatch_context)
                if fault == 'dual-marker-loss' and method == 'GET' and '/element/' in path and path.endswith('/rect') and not requests:
                    session = self._sessions[sid]
                    session.pop('_local_dispatch_admission', None)
                    session.pop('_local_dispatch_binding', None)
                    clock.advance(5)
                return result
        driver = Driver(clock)
        self.addCleanup(driver.close)
        sid = driver.call('rdc_mobile_start', {'profile':'first'})['session_id']
        if route == 'https':
            driver._profiles['first']['endpoint'] = 'https://fixture.invalid:443'
        driver.validation_ms = 200
        with patch('rdc.mobile_local_loop.perf_counter_ns', clock.ns), \
             patch('rdc.mobile.time.perf_counter', clock), \
             patch('rdc.mobile.http.client.HTTPConnection', Connection), \
             patch('rdc.mobile.urllib.request.build_opener', opener), \
             patch('socket.socket.connect', side_effect=AssertionError('real socket forbidden')), \
             patch('socket.create_connection', side_effect=AssertionError('real socket forbidden')):
            result = driver.run_local_control(sid, lambda _: gesture(), max_actions=max_actions, max_edge=400, report_slot=slot)
        self.assertFalse(result['physical_qualification'])
        self.assertNotIn('_local_dispatch_admission', driver._sessions[sid])
        cleanup = [m for m,p,b in driver.calls if p.endswith('/actions') and m=='DELETE']
        return result, requests, cleanup

    def test_exact_request_boundary(self):
        result, requests, cleanup = self.exercise(0)
        self.assertEqual(['POST'], requests)
        self.assertEqual([], cleanup)
        self.assertEqual(1, result['protocol_acknowledged_actions'])

    def test_late_request_refused_before_invocation(self):
        result, requests, cleanup = self.exercise(1)
        self.assertEqual([], requests)
        self.assertEqual([], cleanup)
        self.assertEqual('dispatch_deadline', result['status'])
        self.assertEqual('proven_not_submitted', result['samples'][0]['native_action_state'])

    def test_request_fault_remains_unknown_and_not_replayed(self):
        result, requests, cleanup = self.exercise(0, 'request')
        self.assertEqual(['POST'], requests)
        self.assertEqual(['DELETE'], cleanup)
        self.assertEqual('unknown', result['samples'][0]['native_action_state'])

    def test_missing_context_never_invokes_either_native_route(self):
        from rdc.mobile_local_loop import LocalReportSlot
        for route in ('http', 'https'):
            for fault in ('missing-context', 'foreign-context'):
                with self.subTest(route=route, fault=fault):
                    slot = LocalReportSlot()
                    result, requests, cleanup = self.exercise(5, fault, route, slot)
                    self.assertEqual([], requests)
                    self.assertEqual(['DELETE'], cleanup)
                    self.assertEqual(0, result['protocol_acknowledged_actions'])
                    self.assertEqual('unknown', result['samples'][0]['native_action_state'])
                    self.assertEqual(result, slot.read())

    def test_final_transport_requires_scoped_invocation(self):
        from rdc.mobile_local_loop import LocalReportSlot, _local_invocation
        for route in ('http', 'https'):
            for fault in ('missing-invocation', 'foreign-invocation'):
                with self.subTest(route=route, fault=fault):
                    prior = _local_invocation.get()
                    slot = LocalReportSlot()
                    result, requests, cleanup = self.exercise(0, fault, route, slot, max_actions=2)
                    self.assertEqual([], requests)
                    self.assertEqual(0, result['protocol_acknowledged_actions'])
                    self.assertEqual('unknown', result['samples'][0]['native_action_state'])
                    self.assertEqual(1, len(result['samples']))
                    self.assertEqual(result, slot.read())
                    self.assertIs(prior, _local_invocation.get())

    def test_dual_marker_loss_cannot_downgrade_local_input(self):
        from rdc.mobile_local_loop import LocalReportSlot, validate_revision_extensions
        for route in ('http', 'https'):
            with self.subTest(route=route):
                slot = LocalReportSlot()
                result, requests, cleanup = self.exercise(0, 'dual-marker-loss', route, slot, max_actions=2)
                self.assertEqual([], requests)
                self.assertEqual([], cleanup)
                self.assertEqual('input_outcome_unknown', result['status'])
                self.assertEqual(1, len(result['samples']))
                self.assertEqual('unknown', result['samples'][0]['native_action_state'])
                self.assertFalse(result['samples'][0]['feedback_verified'])
                self.assertEqual(result, slot.read())
                validate_revision_extensions(result, publication_gate=1, decision_gate=1, phase_observation=1)

    def test_matching_wrapper_and_frame_without_native_proof_stop_before_publication(self):
        from rdc.mobile_local_loop import LocalReportSlot, _DispatchAdmission, validate_revision_extensions
        for route in ('http', 'https'):
            with self.subTest(route=route):
                slot = LocalReportSlot()
                with patch.object(_DispatchAdmission, 'acknowledge', return_value=None):
                    result, requests, cleanup = self.exercise(0, route=route, slot=slot, max_actions=2)
                self.assertEqual(['POST'], requests)
                self.assertEqual([], cleanup)
                self.assertEqual('input_outcome_unknown', result['status'])
                self.assertEqual(1, len(result['samples']))
                self.assertEqual('unknown', result['samples'][0]['native_action_state'])
                self.assertTrue(result['samples'][0]['acknowledged'])
                self.assertTrue(result['samples'][0]['feedback_verified'])
                self.assertEqual(1, len(result['publication_phases']))
                self.assertEqual(result, slot.read())
                validate_revision_extensions(result, publication_gate=1, decision_gate=1, phase_observation=1)

    def test_https_exact_expired_and_uncertain_controls(self):
        for delay, fault, expected, state in (
            (0, None, ['POST'], 'protocol_ack'),
            (1, None, [], 'proven_not_submitted'),
            (0, 'request', ['POST'], 'unknown'),
        ):
            with self.subTest(delay=delay, fault=fault):
                result, requests, cleanup = self.exercise(delay, fault, 'https')
                self.assertEqual(expected, requests)
                self.assertEqual(state, result['samples'][0]['native_action_state'])
                self.assertEqual(['DELETE'] if fault else [], cleanup)

    def test_late_observed_ack_retained_without_physical_claim(self):
        from rdc.mobile_local_loop import LocalReportSlot
        for route in ('http', 'https'):
            with self.subTest(route=route):
                slot = LocalReportSlot()
                result, requests, cleanup = self.exercise(0, 'post-gate-late', route, slot)
                self.assertEqual(['POST'], requests)
                self.assertEqual([], cleanup)
                self.assertEqual('closed_loop_deadline', result['status'])
                self.assertEqual('protocol_ack', result['samples'][0]['native_action_state'])
                self.assertEqual(1, result['protocol_acknowledged_actions'])
                self.assertFalse(result['physical_qualification'])
                self.assertEqual(result, slot.read())

if __name__ == '__main__': unittest.main()
