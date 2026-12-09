"""Synthetic lock contention, exact local authorization, no device I/O."""
from types import SimpleNamespace
from unittest import TestCase
from unittest.mock import patch, Mock
from rdc.mobile import Mobile
from rdc.mobile_local_loop import _DispatchAdmission, _local_invocation
from rdc.errors import RDCError
from tests.test_mobile_local_control_loop import Clock

class TransportLockBudgetTests(TestCase):
    def exercise(self, *, wait_ms, acquired, remaining_ms=10, foreign=False):
        clock=Clock()
        endpoint='http://127.0.0.1:12345'
        path='/session/fixture/actions'
        body={}
        mobile=object.__new__(Mobile)
        session={}
        run,demand=object(),object()
        binding=(run,session,demand,'frame')
        admission=_DispatchAdmission(clock.ns()+remaining_ms*1_000_000,'frame',run,session,demand)
        session.update(_local_dispatch_admission=admission,_local_dispatch_binding=binding)
        context=(session,admission,binding,endpoint,path,body)
        mobile._native_dispatch_context=SimpleNamespace(request=context)
        cached=Mock()
        mobile._native_http_connections={endpoint:cached}
        calls=[]
        class Lock:
            def acquire(self, blocking=True, timeout=-1):
                calls.append(('acquire',blocking,timeout))
                clock.advance(wait_ms)
                return acquired
            def release(self): calls.append(('release',))
            def __enter__(self):
                self.acquire()
                return self
            def __exit__(self,*args): self.release()
        mobile._native_http_lock=Lock()
        token=_local_invocation.set((mobile,admission,binding))
        try:
            with patch('rdc.mobile_local_loop.perf_counter_ns',clock.ns), patch('socket.socket.connect',side_effect=AssertionError('no real socket')):
                admission.enter(*binding)
                if foreign: mobile._native_dispatch_context.request=None
                with self.assertRaises(RDCError) as err:
                    mobile._loopback_http_response(endpoint,'POST',path,body,35,context)
        finally:
            _local_invocation.reset(token)
        return err.exception.code,admission.outcome,calls,mobile._native_http_connections,cached,endpoint

    def test_failed_timed_acquire_keeps_foreign_cache_and_does_not_release(self):
        code,outcome,calls,cache,cached,endpoint=self.exercise(wait_ms=11,acquired=False)
        self.assertEqual(calls,[('acquire',True,0.01)])
        self.assertEqual((code,outcome),('local_dispatch_deadline','proven_not_submitted'))
        self.assertIs(cache[endpoint],cached)
        self.assertEqual(cached.mock_calls,[])

    def test_late_successful_acquire_releases_only_owned_lock_without_cache_mutation(self):
        code,outcome,calls,cache,cached,endpoint=self.exercise(wait_ms=11,acquired=True)
        self.assertEqual(calls,[('acquire',True,0.01),('release',)])
        self.assertEqual((code,outcome),('local_dispatch_deadline','proven_not_submitted'))
        self.assertIs(cache[endpoint],cached)
        self.assertEqual(cached.mock_calls,[])

    def test_foreign_context_refused_without_wait_or_cache_mutation(self):
        code,outcome,calls,cache,cached,endpoint=self.exercise(wait_ms=11,acquired=True,foreign=True)
        self.assertEqual(calls,[])
        self.assertEqual((code,outcome),('mobile_cleanup_required','unknown'))
        self.assertIs(cache[endpoint],cached)
        self.assertEqual(cached.mock_calls,[])
