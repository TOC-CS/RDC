# Shared RDC runtime retention and failed-staging qualification

## Result
Passed on actual macOS 26.6.2 ARM64 with CPython 3.14.7, using the existing
core+v2 offline development bundle. Two fresh private permanent-path runtimes
were staged. The existing fixture adapter selected baseline/native/baseline,
then retained the baseline through failed-stage and owner-detach checks.

This extends an existing passing adapter and the same Rust metadata transition.
It adds deterministic QA coverage only. Consumer names represent standalone and
two EQUIP suite references in a disposable registry; no EQUIP application was
installed or uninstalled. No production registry, automatic removal or new
device adapter is introduced.

## Observed acceptance
- Two fresh offline stages, each with 30 locked runtime distributions, exact
  versions, dependency consistency, CLI and core+v2 import checks.
- Nine distinct successful runtime jobs: two isolated health jobs and seven
  persistent-state jobs. Each job exclusively created its own synthetic marker.
- Nine exact same-session idempotent retries, with the complete durable job-ID
  inventory checked before dispatch, after completion and after retry.
- Twenty-one original status/output recoveries across subsequent runtime
  sessions. Original timestamps, process identity, arguments, directory and
  results match. These recoveries are distinct from cross-restart same-key
  mutation retry, which this gate does not claim.
- The same 70 tool names, five exercised schema fingerprints and negotiated
  MCP protocol 2025-11-25 throughout all nine runtime receipts.
- Fifteen original registry operations recovered and exactly replayed without
  creating additional registry operations.
- Three owner references at peak. Duplicate adoption does not change the
  ownership generation. Detach preserves the remaining references.
- After the final detach, zero owners remain, explicit_removal_review_required
  is returned, both release records and runtime files are retained, and the
  baseline still executes a new command and recovers all prior persistent jobs.
- Exact installed RDC inventories remain 49 baseline files and 50 native files.
  Configuration, synthetic owner-state sentinel and device identity persist.
- No matching fixture stdio process remains at the final read-only check.

Four rejection gates passed while preserving the active runtime and registry:
invalid manifest pin; restaging into an existing runtime destination; an
intentionally corrupted artifact in a separate copied bundle; and activation
without a bound health receipt. The failed artifact staging directory remains
for diagnosis and contains no successful stage receipt. The existing-destination
case qualifies safe rejection, not an implemented automatic repair operation.

## Exact provenance
Installer source parent: 2bc6a34628a335d1da530a0fe8b0bed9e01cd0f2.
Baseline runtime source: e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3.
Native runtime source: 23a8783a6a3a4ffb8d76c7b0a07b4e85ff419833.
Existing bundle manifest:
1cb258bb321a3b963b832f64b07d3b8bd88a03fcfe6eb67a7477dff1c04d0043.
Existing archive:
5d478f4d5e493db6bb851ff86d1eed17246b5033d06f11562155279ad980f267.
Original reviewed harness:
d42cc237d91f7200c8700e9f0c837f2fe4b8ab3014b96f124259c6034ba761e5.
Final extended harness:
f4df53c87a534497f85e920ac81ac6cc19de750f6c441c1b3b096b33ad2be0a1.
Native selector:
576497a791a7f752d632c2587de2755ac4f4d9823394cf00199efadc2a7fc445.
Result receipt:
3ac17182ef92d1bca750ac83e4ebf83f89ac6f4a8b1f45c6ceed88ff14ad079e.
Source provenance:
be8668fe113ad17599e569807e6e240abe0cee3c07e61f722cedc34fc5280c3f.
Gate receipt:
2bbe6eac9c5c09ea2a6c7666d3d4e4f522f427b9509c764300e699adb7bf0813.

Original admitted gate 16949374-2d52-4ac7-99b5-c155dad688bc completed exit 0.
Earlier 11f3f1a9-627e-4b3f-b995-4ea7c6e7ca16 exited 2 at busy build-lane
admission before recipe execution. Existing active work was retained; the
separate submission followed a fresh no-active-job observation.

Before execution, independent review corrected the expected bad-pin error
string to the existing validator contract and added exact durable runtime job
inventories. Both previous harness copies and correction receipts are retained.
The final independent audit verified all 15 source hashes, stage and health
receipts, job/recovery counts, all rejection cases and authority boundaries.
Original review request identities are saved in independent-review.json.

## Limits and next steps
This qualifies the isolated development fixture on this exact Mac host and
runtime pair. Native terminal routing remains explicit opt-in. Installation,
pairing and operation authority flags in the metadata fixture remain false;
service activation, publisher verification and production qualification remain
false in staging receipts. Existing production workers and the single gateway
were untouched. Full production adoption, automatic repair, uninstall, signed
publisher trust and final integrated Desktop/Mobile/Connect Core content remain
separate gates.

The Linux integrated candidate remains held for Session 1's relay/v2 interface
reconciliation. The Windows full-runtime payload remains prepared for actual
Windows host qualification. No Linux, Windows, mobile, vehicle, drone or other
device qualification follows from this Mac receipt. All 32 host targets and 76
device profiles across 16 families remain in the existing unified catalogue.

No additional compiler toolchain was installed on the VPS, which currently has
no Rust compiler and 9.06 GiB free. The existing Mac selector was built incrementally
under the cooperative lane with locked offline dependencies. Unchanged Rust and
Python unit suites are not represented as newly rerun.

## Routing and engineering record
RDC was used for every local operation. The private learning directive returned
path_denied; no alternate access or ledger write was attempted this turn.
Routing evidence is retained in this checkpoint and shared project handoffs.
Automatic approval review rejected the AWS Bedrock GetInferenceProfile read,
stating that account/profile access lacked authorization in the installer task.
The lookup was not rerouted or retried, no AWS inference occurred, and no model
was substituted. This pass reuses the existing reviewed adapter and the
project-approved local deterministic integration/test workflow.

## Verified shared evidence
Private qualification record retained by the maintainer.

Evidence archive SHA256: 6fb308abbbf9dc1dc603a87f60931496f71d42eda86f790fc76031c90b297cae
