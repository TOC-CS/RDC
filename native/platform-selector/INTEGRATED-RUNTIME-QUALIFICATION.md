# Integrated desktop package: native Linux qualification blocked

## Result
The installer correctly rejected the integrated desktop candidate during the
existing core+v2 import gate. All 31 pinned distributions installed and pip check
passed. CLI startup passed. Importing rdc.relay_v2 then failed:

    ImportError: cannot import name 'validate_loopback_gateway_url' from 'rdc.relay'

Session 1's accepted 42-file desktop manifest includes relay.py but excludes
relay_v2.py. The portable package preserves the existing baseline relay_v2.py,
which requires the missing exported helper. This is a cross-module integration
failure in the composed package. No source fix or compatibility bypass was made.

## Exact inputs
- Accepted source manifest: e724cf565cfb95fad95879c687276791dc4edd2a30745c97769bd5b1089fbedc
- Portable packaging-only revision: 04d167bb47fa023b2ed090fad054d9d77ec22b01
- Baseline revision: e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3
- 41 accepted portable entries retained byte-for-byte; only the macOS ARM64
  executable omitted. All 54 candidate runtime files match committed source.
- Wheel METADATA, entry point and license preserved; 60 wheel members and every
  RECORD digest verified. Static import comparison found no new external roots;
  that static comparison does not establish cross-module API compatibility.
- Candidate wheel: rdc_agent_workspace-0.1.0a8-1floor20261206-py3-none-any.whl
- Candidate wheel SHA256: d9caa1c1b8745336f7c7c953a96bb727865eb2170db5a9934e12adb05ecad5f1
- Combined offline archive SHA256: 182960ea315d8ef76d88af2fb7f4cd0b2f62f0acc9375acbff75e5647ce0acb8
- Combined manifest SHA256: d3e2a319a90f57e58b94bd683180f6ce3d78a88e3aba53252dd2c2262e3d6aa9

## Actual native evidence
Ubuntu 26.04 x86_64, CPython 3.14.4, glibc 2.43. Existing unprivileged nobody
account, fresh private fixture. No system installation, service activation,
new listener, permission change or production state access.
Original corrected gate job: ab0afe36-0f26-4d8b-8f39-e27c590d454c, completed exit 1.
Baseline and rollback each passed exact installed runtime inventory (49 files),
70 tool names, exercised input schemas and negotiated protocol, original device
identity, configuration hash, file read and one exclusive-create synthetic job.
Across these two phases: two fresh jobs, two file reads, one original job/result
recovery and three same-key idempotent replays. Original job timestamps/process
identity/results and exact job-record inventory remained unchanged. Both stdio
processes were reaped before the next phase. The candidate never reached its
stdio phase, so candidate catalogue and candidate-created-state rollback remain
unqualified. No 64-versus-70 catalogue regression is claimed.

The first gate bcaa1244-a76c-43a9-84d5-3acf3496ed05 failed before runtime jobs
because the new test harness used camelCase MCP Python attributes. MCP 2.3
inspection reproduced that error and verified input_schema/protocol_version.
Only the harness was corrected. Original failed fixture and receipt retained;
the corrected gate used a different fresh fixture and original request identity.

## Ownership and next gate
Session 1 owns the complete canonical runtime/interface reconciliation and final
integration. Supply an exact source manifest or committed candidate that preserves
the required v2 relay API and any other retained public tool contracts. The
installer owner can then rebuild a new pinned artifact and repeat the unchanged
native acceptance criteria in another fresh fixture. Do not relabel this archive
as qualified or reuse the completed launcher's fixture.
The established Mac packages, Linux development package and Windows QA kit remain
unchanged. Core wire/profile development, physical input and device adapters keep
their existing ownership and qualification boundaries.

## Canonical relay package preflight

Before staging any new integrated candidate wheel, use the installer-owned
read-only `relay_package_preflight.py` against the independently reviewed
Session 1 relay contract and exact candidate wheel digest. The accepted focused
contract binds `rdc/relay.py`, `rdc/relay_v2.py` and `rdc/relay_journal.py` together.
The earlier held wheel was rejected on its mismatched `rdc/relay.py`; a synthetic
ZIP of the exact three canonical git blobs passed. Seven focused tests passed,
including missing/mismatched files, aliases, nonregular entries and bad pins.
This preflight checks only the three member identities and receipt pin; it is not
full wheel security review, complete runtime QA, publisher trust, or release
authorization. Do not patch or substitute canonical runtime files from the
installer branch. For a revised source contract, use a newly reviewed Session 1
receipt, not a self-generated pin.

```sh
python -I -B relay_package_preflight.py --wheel /path/candidate.whl \
  --wheel-sha256 INDEPENDENTLY_REVIEWED_WHEEL_SHA256 \
  --contract-receipt /path/canonical-relay-contracts.json \
  --contract-sha256 INDEPENDENTLY_REVIEWED_RECEIPT_SHA256
```

After preflight, the existing full composition, native import, local stdio,
original recovery and rollback acceptance gates still apply. Session 1 owns
canonical composition and release. Retain the failed historical archive.

## Historical canonical desktop packaging rehearsal

The complete previously accepted S1 snapshot `08913fc` passed an isolated ARM64
offline package build and baseline/candidate/baseline state-retention rehearsal.
The canonical relay trio, all 50 wheel runtime files and dependency metadata
matched the immutable source and prior lock. Both stages installed 30 runtime
distributions, preserving receipts, exact 70-tool contract, fixture identity,
three new synthetic jobs, three same-key replays and three prior-job recoveries.
This is a reference-only historical QA packet. It contains no newly integrated
Core stream/TLS/peer runtime and is not a public download. Do not replace current
release gates with this receipt. Preserve the held partial-overlay archive and
use the same intake, native staging and rollback checks on Session 1's future
complete reviewed runtime export.
