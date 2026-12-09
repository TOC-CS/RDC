# Relay queue maintenance and delivery timing

The relay keeps operation identities so a reconnect can retrieve the original outcome. Older journals can accumulate thousands of retained rows. Repeatedly loading those payloads to find ready work or measure retained bytes delays the next poll.

Opening a journal in this version creates two SQLite indexes. One selects ready rows in creation order. The other records terminal payload byte counts in update order. SQLite maintains both when an older relay writes to the journal. Retention still counts UTF-8 bytes of both fields, preserves identity rows and leaves pending results intact. Large cleanups use bounded pages. Neither index holds another copy of image data.

## Existing installations

From a source checkout, use the worker environment and the operator's actual journal path. The status action is read-only. The other actions require explicit selection. Use a local private database and keep a rollback plan. Creating indexes briefly takes the SQLite writer lock. Avoid running a schema change during a critical action.

```sh
export PYTHONPATH="$PWD"
.venv/bin/python scripts/relay-journal.py "$JOURNAL" status
.venv/bin/python scripts/relay-journal.py "$JOURNAL" index
.venv/bin/python scripts/relay-journal.py "$JOURNAL" measure
.venv/bin/python scripts/relay-journal.py "$JOURNAL" status --limit 30
```

Optional measurement uses a local trigger. It records up to 512 settlement timestamps and outcome categories. No commands, media, paths, credentials or operation identifiers are copied. A timing row commits with the corresponding transition. Stop new collection with stop-measuring. Existing timing rows remain available. The trigger is independent of the worker process and persists across restarts.

* Receipt to ready includes local dispatch, execution or job submission, and result preparation. A submitted background job can continue running.
* Ready to acknowledgment includes scheduling, upload, any retries and confirmation. It cannot isolate network latency by itself.
* Remaining time at receipt compares the remote expiration time with the local clock. Account for clock skew. It cannot prove the original queue duration.
* Delivery statistics exclude undeliverable outcomes and reversed local timestamps. Counts are reported separately. Expired requests that never reached the device cannot appear here.

The currently installed older relay can keep both indexes after a rollback. To remove them, first revert and stop any process requiring the indexed retention query. Then use remove-indexes. Starting a new reader recreates the indexes. Never clear the operation journal to improve performance.

## Standalone gateway

Each socket now has its own last-seen time. Only fresh connections count for online status, catalog readiness and delivery. A repeat wait checks the durable queue again after a missed notification. It can claim only queued work. A previously claimed action retains its original identity across reconnects. Recover by operation ID before considering another action.

Run the journal, timing, standalone gateway, outage recovery and relay transport tests. Record local maintenance cost separately from hosted queue pickup, result delivery and complete interaction time.

## Ordered delivery

After an HTTP result is durable, the relay may poll for one more claim during upload. It records that claim immediately. Only transport overlaps. Worker execution waits for settlement and rechecks the deadline and identity. On a transient error the relay retries the stored response once before reconnecting. A failed delivery leaves a newly received claim with an explicit interruption result. Recover by original operation ID. Never repeat an uncertain action to measure latency.

The standalone WebSocket uses a single reader. A heartbeat may advertise maxInlineResultBytes up to 1 MiB. Older peers retain the 256 KiB limit. The escaped frame must also fit 1.5 MiB. Larger payloads follow the existing bulk path. File-backed retention still starts above 256 KiB. Unrelated wake notifications cannot extend the completion acknowledgment deadline.

Measure paired hosted reads separately from local execution and isolated gateway tests. Keep the previous relay and a recovery route independent of the service being restarted. Check pending work and device identity before switching. After a change verify an original result, queue state and a fresh read. Revert if delivery or correctness regresses.

## Standalone VPS retention and recovery

Use the existing VPS for development. Read the current cutover status before changing a live service. Keep the primary switch with its assigned owner. Do not recreate Sites routing. Keep mobile source, device state, signing, drivers and outstanding operations intact.

The standalone queue admits up to 64 active operations. Completed records and uncertain claims that have been marked unknown do not consume live queue slots. The active partial index bounds admission and expiry work. A separate completion index serves recent timing queries in timestamp and row order.

A background task runs at service startup and roughly every minute, or after one second when a batch fills. It retires up to 32 completed desktop file-read and file-batch response bodies per pass after 24 hours. This is a cleanup interval, not a strict expiry instant. The worker runs disk maintenance outside the request loop. SQLite can reuse freed pages. Physical database size need not shrink. Source files remain untouched.

Cleanup keeps operation IDs, request keys, hashes, claim identity and completion state. The original ID returns a terminal result_expired response. Only ask for a fresh file read when current contents are wanted. Never repeat an uncertain action. File-backed removals are recorded transactionally and retried after interruption. A previous reader sees result_unavailable and retains duplicate suppression. A rollback cannot restore expired response bytes.

Only rdc_file_read and rdc_file_read_many qualify. The standalone gateway marks every operation as mutating for replay protection, so eligibility uses these exact built-in tool names and completed state. Queued, claimed, uncertain, mobile, terminal and all other results are excluded. Identity records and protected results still consume disk. Keep monitoring free space. Never clear the journal. Check authenticated connection status for read_retention_ms and cleanup, including last_sweep_ms, sweep_failed and file_deletes_pending.

### Desktop workflow

Desktop Commander documents [session output, pagination and multi-file reads](https://github.com/wonderwhy-er/DesktopCommanderMCP). Use those interaction patterns where measured. For independent small text files, use rdc_file_read_many, group at most 20, check every result and split truncated files into version-checked pages. Use the returned offset. A batch is not a transaction. For jobs, preserve the durable ID and read bounded output pages. Use wait_ms=0 for long commands. The updated shared relay caps inline observation at 200 ms when the schema permits. Execution timeouts and local job APIs are unchanged. Inspect completion before requesting output. This relay adjustment requires an updated worker package.

Use the Rust tails binary in benchmarks/hosted-read for regression checks. Supply one duration in integer microseconds per request, or FAIL for each failed request. The optional maximum is also in microseconds. Failures and ceiling violations produce a nonzero exit. Report p50, p95, p99, worst and failures separately for direct VPS, hosted connectors and physical devices. Retain failed and recovered requests. Retest rollback, cleanup across restart, concurrent reads and protected identities on every retention change.
