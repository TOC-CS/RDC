"""Synthetic diagnostic accounting only; no device or driver operations."""
import unittest
from unittest.mock import patch
from rdc.errors import RDCError
from rdc.mobile_local_loop import _DispatchAdmission


class PermitIntegrityTests(unittest.TestCase):
    def setUp(self):
        self.run=object()
        self.session=object()
        self.row=object()
        self.oid='fixture-observation'

    def permit(self):
        return _DispatchAdmission(10_000_000_000, observation_id=self.oid,
                                  run_token=self.run, session_token=self.session,
                                  demand_token=self.row)

    def enter(self,p,run=None,session=None,row=None,oid=None,now=9.):
        with patch('rdc.mobile_local_loop.perf_counter_ns',return_value=round(now * 1_000_000_000)):
            p.enter(self.run if run is None else run,
                    self.session if session is None else session,
                    self.row if row is None else row,
                    self.oid if oid is None else oid)

    def transport(self,p):
        with patch('rdc.mobile_local_loop.perf_counter_ns',return_value=10_000_000_000):
            p.enter_transport(self.run,self.session,self.row,self.oid)

    def test_valid_ack_is_single_use(self):
        p=self.permit()
        self.enter(p)
        self.assertEqual('unknown',p.outcome)
        self.transport(p)
        p.acknowledge()
        self.assertEqual('protocol_ack',p.outcome)
        with self.assertRaises(RDCError):self.enter(p)
        with self.assertRaises(RDCError):p.acknowledge()
        self.assertEqual('protocol_ack',p.outcome)

    def test_foreign_identity_does_not_mutate_permit(self):
        for field in ('run','session','row','oid'):
            with self.subTest(field=field):
                p=self.permit()
                foreign={field:'foreign' if field=='oid' else object()}
                with self.assertRaises(RDCError):self.enter(p,**foreign,now=11.)
                self.assertEqual('unknown',p.outcome)
                self.assertFalse(p.expired_before_dispatch)
                self.enter(p)
                self.transport(p)
                p.acknowledge()
                self.assertEqual('protocol_ack',p.outcome)

    def test_expiry_is_terminal_only_for_matching_record(self):
        p=self.permit()
        with self.assertRaises(RDCError):self.enter(p,now=11.)
        self.assertTrue(p.expired_before_dispatch)
        self.assertEqual('proven_not_submitted',p.outcome)
        with self.assertRaises(RDCError):self.enter(p)
        with self.assertRaises(RDCError):p.acknowledge()
        self.assertEqual('proven_not_submitted',p.outcome)

    def test_unentered_record_cannot_claim_ack(self):
        p=self.permit()
        with self.assertRaises(RDCError):p.acknowledge()
        self.assertEqual('unknown',p.outcome)

    def test_entered_without_transport_cannot_ack(self):
        p=self.permit()
        self.enter(p)
        with self.assertRaises(RDCError): p.acknowledge()
        self.assertEqual('unknown',p.outcome)

    def test_entered_without_ack_cannot_be_reused(self):
        p=self.permit()
        self.enter(p)
        with self.assertRaises(RDCError):self.enter(p,now=11.)
        self.assertFalse(p.expired_before_dispatch)
        self.assertEqual('unknown',p.outcome)

    def test_exact_deadline_is_admitted_by_existing_rule(self):
        p=self.permit()
        self.enter(p,now=10.)
        self.transport(p)
        p.acknowledge()
        self.assertEqual('protocol_ack',p.outcome)


    def test_initial_state_cannot_be_supplied_by_constructor(self):
        with self.assertRaises(TypeError):
            _DispatchAdmission(10_000_000_000, observation_id=self.oid,
                run_token=self.run, session_token=self.session,
                demand_token=self.row, _state='acknowledged')

    def test_transport_gate_is_identity_bound_and_single_use(self):
        p=self.permit()
        self.enter(p)
        with patch('rdc.mobile_local_loop.perf_counter_ns',return_value=11_000_000_000):
            with self.assertRaises(RDCError):
                p.enter_transport(self.run,self.session,object(),self.oid)
        self.assertEqual('unknown',p.outcome)
        with patch('rdc.mobile_local_loop.perf_counter_ns',return_value=10_000_000_000):
            p.enter_transport(self.run,self.session,self.row,self.oid)
        with patch('rdc.mobile_local_loop.perf_counter_ns',return_value=11_000_000_000):
            with self.assertRaises(RDCError):
                p.enter_transport(self.run,self.session,self.row,self.oid)
        self.assertEqual('unknown',p.outcome)
        p.acknowledge()
        self.assertEqual('protocol_ack',p.outcome)

    def test_matching_late_transport_gate_is_terminal(self):
        p=self.permit()
        self.enter(p)
        with patch('rdc.mobile_local_loop.perf_counter_ns',return_value=10_000_000_001):
            with self.assertRaises(RDCError):
                p.enter_transport(self.run,self.session,self.row,self.oid)
        self.assertEqual('proven_not_submitted',p.outcome)
        with self.assertRaises(RDCError): p.acknowledge()
        with self.assertRaises(RDCError): self.enter(p)
