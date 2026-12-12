import time


class _NotReady(Exception):
    pass


def _remember(snapshot):
    return {
        "device": snapshot["device"],
        "paused": snapshot["paused"],
        "version": snapshot["version"],
        "receipts": list(snapshot["receipts"]),
    }


def _retains(required, current):
    try:
        return all(receipt in current for receipt in required)
    except (KeyError, TypeError):
        return False


def _matches(snapshot, baseline, version):
    try:
        return (
            snapshot["device"] == baseline["device"]
            and snapshot["paused"] == baseline["paused"]
            and snapshot["version"] == version
            and _retains(baseline["receipts"], snapshot["receipts"])
        )
    except (KeyError, TypeError):
        return False


def _wait_for_idle(adapter, sleep):
    for probe in range(10):
        if probe:
            sleep(1)
        try:
            snapshot = adapter.snapshot()
            if not snapshot["busy"]:
                return _remember(snapshot)
        except Exception:
            continue
    raise _NotReady()


def _wait_for_state(adapter, baseline, version, sleep):
    for probe in range(15):
        if probe:
            sleep(1)
        try:
            snapshot = adapter.snapshot()
            if _matches(snapshot, baseline, version) and adapter.gateway_ok(snapshot):
                return snapshot
        except Exception:
            continue
    raise _NotReady()


def transition(adapter, record, sleep=time.sleep):
    acquired = False
    switch_attempted = False
    baseline = None

    try:
        adapter.preflight()

        first = _wait_for_idle(adapter, sleep)
        if first["version"] != adapter.old:
            raise _NotReady()

        adapter.acquire()
        acquired = True

        baseline = _wait_for_idle(adapter, sleep)
        if not _matches(baseline, first, adapter.old):
            raise _NotReady()

        record("switching")
        switch_attempted = True
        adapter.switch()
        record("awaiting_gateway")

        _wait_for_state(adapter, baseline, adapter.new, sleep)
        record("committed")
        return True
    except BaseException:
        if not switch_attempted:
            try:
                record("deferred")
            except Exception:
                pass
            return False

        try:
            adapter.restore()
            _wait_for_state(adapter, baseline, adapter.old, sleep)
        except Exception:
            try:
                record("rollback_failed")
            except Exception:
                pass
        else:
            try:
                record("rolled_back")
            except Exception:
                pass
        raise RuntimeError("update transaction failed") from None
    finally:
        if acquired:
            adapter.release()
