"""Externally selected native containment contract; no physical inference."""
import unittest
from unittest.mock import patch
from rdc import mobile_local_loop as loop
from tests.test_mobile_local_control_loop import Clock, Fixture, SID, gesture
from tests import test_mobile_transport_deadline as transport

class NativeReceiptContractTests(unittest.TestCase):
    def strict(self,report,**extra):
        return loop.validate_revision_extensions(report,publication_gate=1,decision_gate=1,
                                                 phase_observation=1,**extra)
    def synthetic(self,max_actions):
        clock,slot=Clock(),loop.LocalReportSlot()
        with patch.object(loop,'perf_counter_ns',clock.ns):
            loop.run_local_control(Fixture(clock),SID,lambda _: gesture(),
                                   max_actions=max_actions,report_slot=slot)
        return slot.read()
    def native(self,fault=None):
        trial=transport.TransportDeadlineTests()
        try:
            slot=loop.LocalReportSlot()
            report,_,_=trial.exercise(0,fault,slot=slot)
            self.assertEqual(report,slot.read())
            return report
        finally:
            trial.doCleanups()

    def test_legacy_readable_but_native_contract_rejects_unknown_continuation(self):
        report=self.synthetic(2)
        self.assertEqual(report['samples'][0]['native_action_state'],'unknown')
        self.strict(report)
        with self.assertRaisesRegex(ValueError,'continuation'):
            self.strict(report,native_containment=1)

    def test_legacy_readable_but_native_contract_rejects_unknown_publication(self):
        report=self.synthetic(1)
        self.assertEqual(report['samples'][0]['native_action_state'],'unknown')
        self.strict(report)
        with self.assertRaisesRegex(ValueError,'publication'):
            self.strict(report,native_containment=1)

    def test_native_contract_retains_exact_success_and_terminal_unknown(self):
        for fault in (None,'request'):
            with self.subTest(fault=fault):
                report=self.native(fault)
                self.assertFalse(report['physical_qualification'])
                self.strict(report,native_containment=1)

    def test_native_contract_rejects_unsupported_expectations(self):
        report=self.native()
        for value in (True,False,0,2,'1'):
            with self.subTest(value=value):
                with self.assertRaises(ValueError):
                    self.strict(report,native_containment=value)
