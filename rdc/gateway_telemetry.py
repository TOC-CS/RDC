"""Privacy-preserving, read-only operation timing diagnostics."""

import math


_INVALID_ARGUMENTS = "invalid_arguments"
_SELECTOR_KEYS = frozenset({"limit", "operation_id", "original_request_id"})
_WALL_MS_LIMIT = 1 << 53


def validate_metrics_selector(args: dict) -> tuple[int, str | None, str | None]:
    """Validate a metrics selector without echoing caller-provided values."""
    try:
        if not isinstance(args, dict):
            raise ValueError(_INVALID_ARGUMENTS)
        if any(key not in _SELECTOR_KEYS for key in args):
            raise ValueError(_INVALID_ARGUMENTS)

        limit = args["limit"] if "limit" in args else 30
        if type(limit) is not int or not 1 <= limit <= 100:
            raise ValueError(_INVALID_ARGUMENTS)

        has_operation_id = "operation_id" in args
        has_request_id = "original_request_id" in args
        if has_operation_id and has_request_id:
            raise ValueError(_INVALID_ARGUMENTS)

        operation_id = None
        original_request_id = None

        if has_operation_id:
            operation_id = args["operation_id"]
            if (
                type(operation_id) is not str
                or not 1 <= len(operation_id) <= 100
            ):
                raise ValueError(_INVALID_ARGUMENTS)

        if has_request_id:
            original_request_id = args["original_request_id"]
            if (
                type(original_request_id) is not str
                or not 1 <= len(original_request_id) <= 200
            ):
                raise ValueError(_INVALID_ARGUMENTS)

        return limit, operation_id, original_request_id
    except Exception:
        raise ValueError(_INVALID_ARGUMENTS) from None


def admission_snapshot(
    online: bool,
    catalog_ready: bool,
    pending: int,
    capacity: int,
) -> dict:
    """Return an advisory admission snapshot, never a reservation."""
    if (
        type(online) is not bool
        or type(catalog_ready) is not bool
        or type(pending) is not int
        or type(capacity) is not int
        or pending < 0
        or capacity < 1
    ):
        raise ValueError(_INVALID_ARGUMENTS)

    queue_available = max(0, capacity - pending)

    if not online:
        reason = "device_offline"
    elif not catalog_ready:
        reason = "catalog_not_ready"
    elif pending >= capacity:
        reason = "queue_full"
    else:
        reason = "ready"

    return {
        "admission_ready": reason == "ready",
        "admission_reason": reason,
        "queue_capacity": capacity,
        "queue_available": queue_available,
    }


def _is_wall_ms(value) -> bool:
    return type(value) is int and 0 <= value < _WALL_MS_LIMIT


def _is_ns(value) -> bool:
    return type(value) is int and 0 <= value < (1 << 64)


def _wall_order_invalid(created, claimed, completed) -> bool:
    created_valid = _is_wall_ms(created)
    claimed_valid = _is_wall_ms(claimed)
    completed_valid = _is_wall_ms(completed)

    if created_valid and claimed_valid and claimed < created:
        return True
    if claimed_valid and completed_valid and completed < claimed:
        return True
    if created_valid and completed_valid and completed < created:
        return True
    return False


def _ns_to_ms(start_ns: int, end_ns: int) -> float:
    return round((end_ns - start_ns) / 1_000_000, 3)


def _monotonic_phases(phase_ns, include_result: bool):
    if not isinstance(phase_ns, (tuple, list)) or len(phase_ns) != 3:
        return None, None, False

    try:
        admission, claim, result = phase_ns
    except (TypeError, ValueError):
        return None, None, False

    if not _is_ns(admission):
        admission = None
    if not _is_ns(claim):
        claim = None
    if not _is_ns(result):
        result = None

    queue_ms = None
    service_ms = None
    invalid_order = False

    if admission is not None and claim is not None:
        if claim < admission:
            invalid_order = True
        else:
            queue_ms = _ns_to_ms(admission, claim)

    if include_result and claim is not None and result is not None:
        if result < claim:
            invalid_order = True
        else:
            service_ms = _ns_to_ms(claim, result)

    return queue_ms, service_ms, invalid_order


def _format_send_ms(value):
    if type(value) is int:
        return value if 0 <= value < (1 << 53) else None
    if type(value) is float and math.isfinite(value) and value >= 0:
        return value
    return None


def format_phase_sample(row, phase_ns=None, send_ms=None) -> dict:
    """Build a fixed-schema timing sample from journal and diagnostic clocks."""
    operation_id = row.get("id")
    created = row.get("created_ms")
    claimed = row.get("claimed_ms")
    completed = row.get("completed_ms")
    state = row.get("state")
    unknown_since = row.get("unknown_since_ms")
    payload_retired = row.get("payload_retired_ms")

    if state == "claimed" and unknown_since is not None:
        operation_state = "unknown"
    elif state == "completed" and payload_retired is not None:
        operation_state = "result_expired"
    else:
        operation_state = state

    is_completed = state == "completed" or operation_state == "result_expired"

    queue_ms = None
    service_ms = None

    if is_completed:
        wall_values = (created, claimed, completed)
        if any(
            value is not None and not _is_wall_ms(value)
            for value in wall_values
        ):
            status = "invalid_clock_order"
        elif not all(value is not None for value in wall_values):
            if _wall_order_invalid(created, claimed, completed):
                status = "invalid_clock_order"
            else:
                status = "incomplete"
                if _is_wall_ms(created) and _is_wall_ms(claimed):
                    queue_ms = claimed - created
        elif created <= claimed <= completed:
            queue_ms = claimed - created
            service_ms = completed - claimed
            status = "valid"
        else:
            status = "invalid_clock_order"
    else:
        created_invalid = created is not None and not _is_wall_ms(created)
        claimed_invalid = claimed is not None and not _is_wall_ms(claimed)

        if created_invalid or claimed_invalid:
            status = "invalid_clock_order"
        elif _is_wall_ms(created) and _is_wall_ms(claimed):
            if claimed < created:
                status = "invalid_clock_order"
            else:
                queue_ms = claimed - created
                status = "incomplete"
        else:
            status = "incomplete"

    monotonic_queue, monotonic_service, monotonic_bad_order = (
        _monotonic_phases(phase_ns, is_completed)
    )
    if monotonic_bad_order:
        status = "invalid_clock_order"

    return {
        "operationId": operation_id,
        "operationState": operation_state,
        "queuePickupMs": queue_ms,
        "claimToResultMs": service_ms,
        "gatewaySendMs": _format_send_ms(send_ms),
        "monotonicQueuePickupMs": monotonic_queue,
        "monotonicClaimToResultMs": monotonic_service,
        "timingStatus": status,
    }
