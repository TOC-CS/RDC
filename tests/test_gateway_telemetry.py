import unittest
from rdc.gateway_telemetry import admission_snapshot, format_phase_sample, validate_metrics_selector

def _row(**changes) -> dict:
    row = {
        "id": "op-1",
        "created_ms": 1_000,
        "claimed_ms": 1_025,
        "completed_ms": 1_100,
        "state": "completed",
        "unknown_since_ms": None,
        "payload_retired_ms": None,
    }
    row.update(changes)
    return row


class ValidateMetricsSelectorTests(unittest.TestCase):
    def test_defaults_and_valid_identities(self):
        self.assertEqual(validate_metrics_selector({}), (30, None, None))
        self.assertEqual(
            validate_metrics_selector({"limit": 1}),
            (1, None, None),
        )
        self.assertEqual(
            validate_metrics_selector({"limit": 100, "operation_id": "op"}),
            (100, "op", None),
        )
        self.assertEqual(
            validate_metrics_selector({"original_request_id": "request"}),
            (30, None, "request"),
        )
        self.assertEqual(
            validate_metrics_selector({"operation_id": "x" * 100}),
            (30, "x" * 100, None),
        )
        self.assertEqual(
            validate_metrics_selector({"original_request_id": "r" * 200}),
            (30, None, "r" * 200),
        )

    def test_invalid_inputs_use_one_private_error(self):
        invalid = [
            None,
            [],
            {"limit": True},
            {"limit": 1.0},
            {"limit": 0},
            {"limit": 101},
            {"unknown": 1},
            {"operation_id": None},
            {"operation_id": ""},
            {"operation_id": "x" * 101},
            {"operation_id": 1},
            {"original_request_id": None},
            {"original_request_id": ""},
            {"original_request_id": "r" * 201},
            {"operation_id": "op", "original_request_id": "request"},
            {"operation_id": None, "original_request_id": "request"},
        ]

        for index, args in enumerate(invalid):
            with self.subTest(index=index):
                with self.assertRaises(ValueError) as caught:
                    validate_metrics_selector(args)
                self.assertEqual(str(caught.exception), "invalid_arguments")


class AdmissionSnapshotTests(unittest.TestCase):
    def test_ready_full_and_clamped_availability(self):
        self.assertEqual(
            admission_snapshot(True, True, 2, 5),
            {
                "admission_ready": True,
                "admission_reason": "ready",
                "queue_capacity": 5,
                "queue_available": 3,
            },
        )
        self.assertEqual(
            admission_snapshot(True, True, 5, 5),
            {
                "admission_ready": False,
                "admission_reason": "queue_full",
                "queue_capacity": 5,
                "queue_available": 0,
            },
        )
        self.assertEqual(
            admission_snapshot(True, True, 9, 5),
            {
                "admission_ready": False,
                "admission_reason": "queue_full",
                "queue_capacity": 5,
                "queue_available": 0,
            },
        )

    def test_reason_precedence(self):
        self.assertEqual(
            admission_snapshot(False, False, 9, 5)["admission_reason"],
            "device_offline",
        )
        self.assertEqual(
            admission_snapshot(True, False, 9, 5)["admission_reason"],
            "catalog_not_ready",
        )
        self.assertEqual(
            admission_snapshot(True, True, 5, 5)["admission_reason"],
            "queue_full",
        )

    def test_invalid_ranges_and_types(self):
        invalid = [
            (1, True, 0, 1),
            (True, 1, 0, 1),
            (True, True, True, 1),
            (True, True, 0, False),
            (True, True, -1, 1),
            (True, True, 0, 0),
        ]
        for index, args in enumerate(invalid):
            with self.subTest(index=index):
                with self.assertRaises(ValueError):
                    admission_snapshot(*args)


class FormatPhaseSampleTests(unittest.TestCase):
    def test_legacy_complete_sample(self):
        self.assertEqual(
            format_phase_sample(_row(), None, None),
            {
                "operationId": "op-1",
                "operationState": "completed",
                "queuePickupMs": 25,
                "claimToResultMs": 75,
                "gatewaySendMs": None,
                "monotonicQueuePickupMs": None,
                "monotonicClaimToResultMs": None,
                "timingStatus": "valid",
            },
        )

    def test_monotonic_and_send_diagnostics(self):
        sample = format_phase_sample(
            _row(),
            (10_000_000, 35_000_000, 110_000_000),
            12.3456,
        )
        self.assertEqual(sample["queuePickupMs"], 25)
        self.assertEqual(sample["claimToResultMs"], 75)
        self.assertEqual(sample["monotonicQueuePickupMs"], 25.0)
        self.assertEqual(sample["monotonicClaimToResultMs"], 75.0)
        self.assertEqual(sample["gatewaySendMs"], 12.3456)
        self.assertEqual(sample["timingStatus"], "valid")

    def test_state_overlays(self):
        expired = format_phase_sample(
            _row(payload_retired_ms=1_200),
            None,
            None,
        )
        self.assertEqual(expired["operationState"], "result_expired")
        self.assertEqual(expired["timingStatus"], "valid")

        unknown = format_phase_sample(
            _row(state="claimed", unknown_since_ms=1_050),
            None,
            None,
        )
        self.assertEqual(unknown["operationState"], "unknown")
        self.assertEqual(unknown["queuePickupMs"], 25)
        self.assertIsNone(unknown["claimToResultMs"])
        self.assertEqual(unknown["timingStatus"], "incomplete")

    def test_incomplete_prefix_and_no_false_zeroes(self):
        pending = format_phase_sample(
            _row(state="pending", claimed_ms=None, completed_ms=None),
            None,
            None,
        )
        self.assertIsNone(pending["queuePickupMs"])
        self.assertIsNone(pending["claimToResultMs"])
        self.assertEqual(pending["timingStatus"], "incomplete")

        claimed = format_phase_sample(
            _row(state="claimed", completed_ms=None),
            None,
            None,
        )
        self.assertEqual(claimed["queuePickupMs"], 25)
        self.assertIsNone(claimed["claimToResultMs"])
        self.assertEqual(claimed["timingStatus"], "incomplete")

        missing_result = format_phase_sample(
            _row(completed_ms=None),
            None,
            None,
        )
        self.assertEqual(missing_result["queuePickupMs"], 25)
        self.assertIsNone(missing_result["claimToResultMs"])
        self.assertEqual(missing_result["timingStatus"], "incomplete")

    def test_invalid_wall_clocks_null_both_wall_phases(self):
        reversed_row = _row(claimed_ms=1_100, completed_ms=1_050)
        sample = format_phase_sample(reversed_row, None, None)
        self.assertIsNone(sample["queuePickupMs"])
        self.assertIsNone(sample["claimToResultMs"])
        self.assertEqual(sample["timingStatus"], "invalid_clock_order")

        too_large = format_phase_sample(
            _row(created_ms=1 << 53),
            None,
            None,
        )
        self.assertIsNone(too_large["queuePickupMs"])
        self.assertIsNone(too_large["claimToResultMs"])
        self.assertEqual(too_large["timingStatus"], "invalid_clock_order")

        wrong_type = format_phase_sample(
            _row(claimed_ms=True),
            None,
            None,
        )
        self.assertIsNone(wrong_type["queuePickupMs"])
        self.assertIsNone(wrong_type["claimToResultMs"])
        self.assertEqual(wrong_type["timingStatus"], "invalid_clock_order")

    def test_monotonic_pairs_are_independent(self):
        queue_reversed = format_phase_sample(
            _row(),
            (10_000_000, 5_000_000, 60_000_000),
            None,
        )
        self.assertIsNone(queue_reversed["monotonicQueuePickupMs"])
        self.assertEqual(
            queue_reversed["monotonicClaimToResultMs"],
            55.0,
        )
        self.assertEqual(queue_reversed["queuePickupMs"], 25)
        self.assertEqual(queue_reversed["claimToResultMs"], 75)
        self.assertEqual(
            queue_reversed["timingStatus"],
            "invalid_clock_order",
        )

        service_reversed = format_phase_sample(
            _row(),
            (10_000_000, 35_000_000, 20_000_000),
            None,
        )
        self.assertEqual(
            service_reversed["monotonicQueuePickupMs"],
            25.0,
        )
        self.assertIsNone(
            service_reversed["monotonicClaimToResultMs"],
        )
        self.assertEqual(
            service_reversed["timingStatus"],
            "invalid_clock_order",
        )

        missing_admission = format_phase_sample(
            _row(),
            (None, 35_000_000, 110_000_000),
            None,
        )
        self.assertIsNone(missing_admission["monotonicQueuePickupMs"])
        self.assertEqual(
            missing_admission["monotonicClaimToResultMs"],
            75.0,
        )

    def test_noncompleted_state_ignores_result_clocks(self):
        sample = format_phase_sample(
            _row(state="claimed", unknown_since_ms=1, completed_ms=1_100),
            (10_000_000, 35_000_000, 110_000_000),
            None,
        )
        self.assertEqual(sample["operationState"], "unknown")
        self.assertEqual(sample["monotonicQueuePickupMs"], 25.0)
        self.assertIsNone(sample["monotonicClaimToResultMs"])
        self.assertIsNone(sample["claimToResultMs"])
        self.assertEqual(sample["timingStatus"], "incomplete")

    def test_invalid_send_times_are_omitted(self):
        invalid_sends = [True, -1, float("nan"), float("inf"), "1"]
        for index, send_ms in enumerate(invalid_sends):
            with self.subTest(index=index):
                sample = format_phase_sample(_row(), None, send_ms)
                self.assertIsNone(sample["gatewaySendMs"])
                self.assertEqual(sample["timingStatus"], "valid")

    def test_fixed_privacy_schema(self):
        row = _row(
            request_key="request-secret",
            args={"token": "argument-secret"},
            output="output-secret",
            digest="digest-secret",
        )
        sample = format_phase_sample(row, None, None)

        self.assertEqual(
            set(sample),
            {
                "operationId",
                "operationState",
                "queuePickupMs",
                "claimToResultMs",
                "gatewaySendMs",
                "monotonicQueuePickupMs",
                "monotonicClaimToResultMs",
                "timingStatus",
            },
        )
        rendered = repr(sample)
        for secret in (
            "request-secret",
            "argument-secret",
            "output-secret",
            "digest-secret",
        ):
            self.assertNotIn(secret, rendered)


if __name__ == "__main__":
    unittest.main()
