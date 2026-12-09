# Independent macOS worker for VPS qualification

The parent process affected terminal startup on the test iMac. Run the worker
in the signed-in user's macOS service domain when measuring this configuration.
The relay and benchmark client can stay in their existing processes.

Run `python deploy/macos_worker_profile.py --state-dir "$QA_STATE" --port "$QA_PORT"`
with the candidate virtual environment. It prints a property list for an
already initialized, isolated worker. Save it privately outside login item
directories. Check the source path, interpreter, loopback address and free port.
Use a separate test state while a live worker is running. The generator leaves
the worker configuration, grants, relay and login settings unchanged.

For a supervised trial, load that file with `launchctl bootstrap` in the current
GUI domain, then start its generated label with `launchctl kickstart`. Register
cleanup immediately after loading. On every exit, use `launchctl bootout` on
that exact service and verify removal and port closure. The profile has no
automatic restart. Keep the previous worker available for rollback.

Verify the paired identity, gateway source hash and catalog readiness. Check
the expected tools, original result recovery, paths, permissions and actual
client behavior. The user service environment can differ from an interactive
shell. A local or staged timing result does not qualify the hosted connector.

## Repeatable comparisons

Use the independent profile for the primary macOS measurement. Starting the worker under a remote command can change job launch latency. Label that configuration separately. A generated property list alone does not establish which process launched the worker. Verify that the temporary service actually started, then verify removal.

1. Pin the same source, interpreter, state policy, fixture content and gateway build on both runs. Verify catalog readiness and the expected operation schemas.
2. Record one warmup separately, then at least 30 complete operations per workload. Check terminal exit, device identity, exact output, file matches and hashes. Recover original jobs and verify no extra execution. Report failures and pending results.
3. Report median and p95 for the client, queue pickup, claim to result and job startup. Identify any warmup included in gateway metrics. Gateway send time alone cannot establish client notification latency.
4. For video, verify image content, requested order and actual seek labels. Include a late cluster, sparse seeks, a final partial frame and a result above 256 KiB. Check byte-identical recovery by original ID.
5. Measure the actual authenticated ChatGPT route independently. Preserve the current service until the replacement passes full tool, device, retention, rollback and matched performance checks. A stopped temporary tunnel needs its own diagnosis. Avoid restarting a separate healthy worker solely on that signal.


## Isolated end-to-end correctness gate

With the candidate's Python runtime, browser dependencies, and V2 WebSocket
dependency available, run from its checkout:

```sh
PYTHONPATH=. python benchmarks/rdc_staged_worker_qualification.py \
  --receipt-dir /absolute/path/to/new-private-receipt-directory
```

The optional gate starts only disposable localhost gateway, relay and worker
processes, using a new synthetic workspace and separate pairing state. It
validates the actual discovered catalog, durable terminal and browser recovery,
guarded coding edits, workspace grant rejection, decoded media, large binary
reconstruction and headless browser operations. The mobile gesture entry is
checked for discovery only; real mobile qualification stays separate.
The receipt binds the source revision and test script hash. This is a
child-process correctness test rather than the independent worker timing
profile above. Do not use its single-sample elapsed times as hosted latency
acceptance. No production service, signing profile, or desktop session is
changed. Review all failures and cleanup errors before promoting a candidate.

The correctness client must handle deferred gateway receipts through the
original request ID. Its focused recovery regression is available as
`PYTHONPATH=.. python -m unittest test_rdc_staged_worker_qualification`
from the benchmarks directory. A pending or unresolved outcome never
authorizes redispatch. Preserve the wheel-only run and its recovery receipt
alongside the source qualification.

## Native desktop preview visual gate

On macOS, with the candidate's browser runtime, Pillow, PyObjC AppKit/Quartz
and the existing exact-window observation authorization, run:

```sh
PYTHONPATH=. python benchmarks/rdc_native_preview_qualification.py \\
  --receipt-dir /absolute/path/to/new-private-receipt-directory
```

The gate uses a synthetic MCP Apps host, the actual embedded preview, an
isolated worker and headless browser, and a display-only native helper compiled
in disposable state. It checks automatic panel opening without stealing focus,
real pixels and cursor, stale pixels and cursor removal while the fixture's
capture callback is blocked, fresh recovery in the same window, and exact
close/job/browser ownership. It observes only the matched synthetic window
and refuses to request new OS permissions. Keep its receipt and exact source
hash with the staged worker and package results. Do not treat the observed
stale-frame timeout as hosted action latency, and do not infer that the live
worker has been reloaded. The synthetic MCP Apps host does not qualify an
actual third-party host's embedded resource behavior.

## Exact request timing and readiness

The existing `rdc_recent_operation_metrics` endpoint accepts either an
`original_request_id` or an `operation_id` (never both), in addition to the
existing recent-sample limit. An exact query uses an indexed equality lookup,
returns at most one row, and does not retrieve or mutate operation payloads.
Missing evidence is explicit and does not authorize retrying the action.
Queued, unknown, completed and retired-result records remain distinct.
Same-process monotonic phase durations are null when unavailable; server-side
WebSocket send time is a nested diagnostic rather than an additive stage.

`rdc_connection_status` includes queue capacity, available slots and advisory
`admission_ready` / `admission_reason` fields. The advisory readiness check
includes catalog agreement; the separate `journal_admission_ready` describes
the existing online/capacity condition. Neither is a reservation, a promise of
execution, or evidence of a completed operation. These diagnostics do not change
the existing admission policy, credentials, queue bounds or recovery identity.
The real-process staged-worker gate checks exact timing of an original terminal
operation in addition to its retained result.

## Experimental pre-warmed terminal helpers (macOS)

The owner may opt into one or two idle helpers using the existing private worker
configuration field `warm_terminal_workers`. Its default is zero; nonzero
requires existing command authorization and must fit the configured job limit.
No new service, network listener, gateway, bridge, access grant or MCP tool is
created. Each helper receives one already-admitted durable job UUID and the
existing job-log/completion descriptors over its inherited private socket.
The original supervisor claims the queued job and owns command execution,
interactive input, cancellation, timeout and output collection. A lost handoff
is uncertain and never launches a replacement copy of that job. A missing
ready helper before handoff uses the original cold worker. Environment changes
discard old idle helpers. Idle helpers expire and close with their parent;
assigned jobs retain the detached lifecycle.

The initial ready-only direct-worker benchmark reached 59.229 ms median, but
preparation cost is separate. Actual local MCP ready and burst campaigns use
30 matched trials per route. Run:

```sh
PYTHONPATH=. python benchmarks/rdc_warm_terminal_qualification.py \
  --receipt-dir /absolute/path/to/new-private-receipt-directory
```

The two-slot burst campaign improved the median but worsened p95. This remains
an opt-in experimental candidate, not default production acceptance. Preserve
the accepted cold baseline. Profile refill scheduling and cold misses before
promotion. Do not infer a Rust-native supervisor, hosted latency or physical
device performance from these local measurements.

### Experimental warm refill policy

For the existing opt-in macOS warm pool, an empty ready queue can wait on its
condition variable when a same-environment helper has been preparing for at
least 100 ms. The configured wait budget is 50 ms, measured with a monotonic
clock; OS scheduling can affect observed elapsed time. A ready helper is
consumed immediately. Young or absent preparations retain the cold fallback.
Readiness publication releases the preparation slot atomically. Closure,
generation change and preparation failure wake waiters; no stale-generation
helper is assigned. The wait occurs before handing off the original admitted
job. Uncertain handoffs still prohibit redispatch. Status includes
`refill_waits` and `refill_wait_hits` counters.

The 30-operation-per-route diagnostic comparison reduced warm burst p95 from
188.139 to 122.218 ms. The larger exact-source comparison (120 per route)
reduced p50 from 130.026 to 114.987 ms and p95 from 402.753 to 355.665 ms,
but p99 rose from 538.996 to 588.439 ms. Retain default zero warm workers.
These tests qualify an experimental local MCP option, not production,
hosted connector or the final native terminal acceptance target.

### Durable dispatch and idle-helper hardening

A confirmed pre-dispatch launch failure is distinct from a bookkeeping,
log-close or result-read failure after dispatch. The latter returns
`launch_uncertain` and the original durable job ID; it must never overwrite
the worker's eventual terminal state or authorize a second execution.
A post-send socket cleanup error is also uncertain.

Ready warm helpers carry a conservative monotonic borrow deadline of
110 seconds measured from preparation, compared with the child's
120-second idle timeout. Expiring helpers are retired without assignment.
Unused helpers from expired or changed-environment generations count against
the configured idle/preparing bound until their processes actually exit.
Status exposes retiring helper count. Default remains zero warm helpers.

## Native terminal capture foundation

`native/terminal-capture` implements a dependency-free Rust bounded stream
capture component for caller-owned readers and writers. It drains output
past the retention cap, accounts for acknowledged partial writes, records
read/write/flush failures and does not equate output completeness with a
successful command. No native production execution supervisor is installed.

For the synthetic native process/capture benchmark, build the Rust example
offline and run:

```sh
cargo build --offline --locked --release --manifest-path native/terminal-capture/Cargo.toml --example capture_fixture
python benchmarks/rdc_native_capture_qualification.py \
  --native-example native/terminal-capture/target/release/examples/capture_fixture \
  --receipt-dir /absolute/path/to/new-private-receipt-directory
```

The example runs a fixed cat workload on synthetic fixtures. The matched
microbenchmark excludes SQLite durable admission, full job supervision,
cancellation, interactive input, combined stderr, MCP and connector latency.
Its 60-pair initial result was 107.577 ms Python versus 14.938 ms Rust
median, with all 120 measured outputs and eight extra cases verified.
Do not substitute these figures for the full terminal acceptance target.

### Experimental native owned-child lifecycle

The dependency-free Rust capture crate now has a Unix direct-child lifecycle
module. It uses private socket pairs for combined stdout/stderr and stdin,
bounded nonblocking I/O, ordered acknowledgments, cancellation and timeout.
It returns an explicit incomplete result rather than claiming EOF when
inherited output handles remain open. Unverified child exit retains its
owned handle for recovery. It does not attach to arbitrary processes, signal
groups, claim descendant cleanup, modify authorization or write the job journal.

The existing Python worker's finalization is now fenced by original job ID,
active status and supervisor PID. Late completions cannot overwrite an
interrupted job or a different supervisor's row. The native fixture tests
the same result fence against disposable SQLite state, not a production
native admission, heartbeat or input-control adapter.

Build and test the experimental Unix fixture:

```sh
cargo test --offline --locked --all-targets --manifest-path native/terminal-capture/Cargo.toml
cargo build --offline --locked --release --manifest-path native/terminal-capture/Cargo.toml --bin lifecycle_fixture --example lifecycle_probe
python benchmarks/rdc_native_lifecycle_qualification.py \
  --fixture native/terminal-capture/target/release/lifecycle_fixture \
  --native-probe native/terminal-capture/target/release/examples/lifecycle_probe \
  --receipt-dir /absolute/path/to/new-private-receipt-directory
```

The initial 60 matched pairs measured 111.449 ms Python versus 36.768 ms
Rust median, 126.363 versus 46.631 ms p95, and all 120 fixed merged-output
results verified. This is a cold, one-shot direct-child microbenchmark.
The separate durable Python baseline was 141.227 ms median. These
measurements are not interchangeable. Production use requires native
durable claim, heartbeat, input acknowledgments, streaming output and
process-tree parity, plus full local MCP and hosted qualification.
The new native component is not enabled in the Python worker.

## Integrated terminal performance profile

Local owner initialization accepts \`--warm-terminal-workers 0|1|2\` for the existing experimental macOS warm-helper configuration. Command authorization is still required; default remains zero. No active worker is reconfigured by initialization. Run the integrated loopback benchmark from the candidate checkout using \`benchmarks/rdc_full_route_performance.py --receipt-dir NEW_PRIVATE_DIRECTORY --warm-slots 0|2 --cohort N\`. The ABBA comparison uses four sequential cohorts with slots 0,2,2,0. Each cohort contains 15 terminal and 15 four-file reads; original operation receipts and exact server timing are verified after timed work. No live gateway, browser, mobile session or external endpoint is touched. The results do not establish hosted or complete Rust-native terminal performance.

## Bounded directory enumeration performance

Directory listing keeps the existing path resolution and private-state alias
exclusion for every entry. The canonical private-state location is resolved
once per listing and revalidated before returning metadata; a changed
location fails closed. Order, limit, entry type and size are preserved.
The matched local MCP test verifies 50- and 200-file fixtures including
ordinary, dangling and private-state symlinks, with 30 trials per arm.
The fixture uses source baseline 1bc4c22. Run
`benchmarks/rdc_directory_mcp_performance.py --repo SOURCE --receipt-dir NEW_PRIVATE_DIRECTORY`.
