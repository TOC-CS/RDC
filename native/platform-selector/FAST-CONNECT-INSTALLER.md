# Fast Connect installed-runtime acceptance contract

Status: planning only; native runtime/service handoff pending. Owner
requirements: CORE-FAST-CONNECT-REQUIREMENTS-20261206.md,
SHA256 90bce6d56fcb409822b8e8e251027a81f247796a6931efe93084f86d8d74a775.
Installer assignment: INSTALLER-FAST-CONNECT-20261206.md,
SHA256 6f646d6141605900d209078e86224c177718b37e0a4a7274f6452132fd3c0a7f.

## 1. Sequencing and ownership

Preserve FC-0 and FC-0a, the current frozen physical fixture and the
directed work of the other sessions. This document and the accompanying
acceptance matrix are installer planning artifacts. They implement no
transport, enrollment, discovery, authorization, or service. Do not
integrate or activate a new runtime before Session 1 accepts the exact
native service and interface. Session 1 retains release authority. The
existing installer owns packaging and installed lifecycle; independent
Intel qualification remains under the existing directed Session 3 route.

Use the same existing product and package identity for RDC standalone
and EQUIP. Preserve the single optional gateway; local operation must
work without it, and without AWS or an embedded conversation model.
Maintain the existing host/device planning catalog, existing private
qualification archives and original receipts. No additional OS/vendor
rollout, separate installer or new service identity in this phase.

## 2. Exact service handoff needed from Session 1

The following are required interface descriptions, not proposed executable
commands or APIs. Obtain their reviewed names, version, behavior and
implementation evidence before writing an installer integration.

| Required handoff | Installer integration requirement |
| --- | --- |
| Runtime composition | Full committed source/export manifest, exact native ARM64 and Intel binaries, Python/runtime dependencies and lock digests, artifact roles and complete expected inventory. Reject a partial overlay or qualification-only fixture as product runtime. |
| Compatibility | Exact supported macOS releases, architecture/ABI, minimum OS and dependencies, protocol/state schema compatibility, native provider qualification and explicit unsupported conditions. |
| Startup and shutdown | Approved per-user service identity, executable path/arguments, ownership and single-instance semantics, readiness/status endpoint, bounded shutdown, durable-operation drain or uncertain-state preservation, restart recovery and error codes. |
| Secure initialization | Idempotent initialization of versioned owner state, OS-backed key references, approved permissions and storage locations, stable peer identity and credential continuity; no key export or duplicate credential store. |
| Owner onboarding | Existing owner authorization interface; permitted OS prompts and user-visible first-pair approval, target-specific grants/default deny, discovery scope, known-address/invite fallback and explicit deny/revoke outcomes. |
| Ready and reconnect | Versioned state/status contract with attempt generation and exact authenticated authorized read-only Ready probe; reconnect only within current grants, expiry/revocation and route scope. |
| Persistent state | Exact schema/version, migration and rollback compatibility, transaction or reconciliation semantics, bounded recovery, durable original-operation receipts, and protected state inventory. Never downgrade a store blindly. |
| Runtime ownership | Existing worker/GUI/shared runtime adoption, reference counting for standalone and EQUIP, explicit stop/remove/review outcomes, ownership checks and cleanup scope. |
| Package trust | Independently reviewed component and publisher identity, signed release catalog, build provenance, key lifecycle/revocation, notarization or equivalent approved host evidence; do not modify signing identities. |
| Diagnostics and timing | Structured typed status/events, monotonic local timing and original IDs, sanitized failure detail, environment/workload and exact build provenance. Separate installed timings from fixture measurements. |

A handoff must identify the accepted source revision and interface version,
the exact files and hashes, supported host pairs, acceptance receipts and
known limits. If any required input is missing or incompatible, hold
integration. Do not substitute guessed launch arguments, invent a
permission grant, create a new trust store, or use an old peer fixture.

## 3. Installed lifecycle checklist

1. **Admission and clean install.** Observe actual native host, ABI, free
   disk, interpreter/dependency and owner scope. Select the appropriate
   package from the existing catalog only after independent artifact and
   publisher review. Stage immutable verified bytes in a new versioned
   local per-user path. Reuse the existing validator, relay coherence,
   native binary review and atomic receipt gates. Preserve the installed
   identity and prior known-good runtime. New state initializes only
   through the reviewed service interface. No root, global interpreter,
   OS trust-store, firewall, router, or permission changes by default.
2. **Startup and onboarding.** Register/start only the approved local
   service after install approval and necessary owner-approved OS
   permissions. Verify exactly one owned service instance and truthful
   status; recover durable state before work acceptance. Show discovered
   untrusted candidates separately from pairing and Ready. Offer a clear
   Connect action and known-address/invite fallback. Require explicit
   owner confirmation and target capability policy on first pairing.
   Durable enrollment/grants must be confirmed at both endpoints. Pairing
   or connection alone grants no control. Never bypass prompts or emit
   false Ready after denial, timeout, expiry, revocation or partial commit.
3. **Restart and recovery.** Reuse identity and current approved grants.
   After restart/sleep/wake or network change, retire stale sessions,
   perform fresh authenticated negotiation and authorized read-only Ready
   probe. Reconnect does not replay an operation. Preserve uncertain
   records and reconcile by original ID. Verify no duplicate service,
   identity, effect, enrollment, or permission expansion.
4. **Upgrade and rollback.** Verify candidate provenance and state-schema
   compatibility before changes. Stage side-by-side and prepare an
   explicitly supported migration/rollback path, secure backup/reference
   of state if required by the accepted interface, and pre-upgrade
   inventory. Do not export keys. Stop or quiesce only the owned service
   using approved semantics, retain uncertain receipts, perform reviewed
   migration, switch active runtime and verify installed health/Ready
   under current authorization. If activation fails, preserve evidence;
   use only the reviewed rollback/recovery path. Incompatible backward
   migration must hold for owner review, not overwrite newer state.
   After rollback, compare identity, grants/revocations, current pairing,
   configuration, durable original operation receipts and package
   ownership. Do not restore stale permissions or blindly replay effects.
5. **Repair.** Inspect current installation and exact receipt/artifact
   identities first. Repair only independently verified missing/changed
   owned runtime components in an approved new staging destination.
   Preserve identity, secure key references, grants, revocation history,
   uncertain operations, unrelated data and owner references. An existing
   directory, partial install, unexpected owner or uncertain operation is
   a recovery/review case, not permission to overwrite. Verify the repaired
   service and current authorization before activation.
6. **Uninstall/detach.** Standalone/EQUIP reference removal is not automatic
   shared-runtime deletion. Detach only the authorized consumer; preserve
   remaining references, active service and data. At zero references,
   require explicit removal review and separate owner decisions for
   stopping/removing owned components versus retained identity/state.
   Preserve uncertain receipts and key ownership. Never remove unrelated
   services, applications, grants or user files. Check scoped process
   cleanup and reinstallation/adoption behavior using approved test state.

## 4. Qualification sequence and evidence

Use the adjacent machine-readable planning matrix, with every gate
pending until actual independently reviewed evidence exists. Native
runtime acceptance precedes installer integration. Installed-service
acceptance precedes final milestone completion. Start with isolated
fixture tests and negative cases, then exact native ARM64 and Intel
installed lifecycle qualification. Physical pair and timing actions
require the existing directed scope and Session 1 approval. Keep
historical fixture, portable inspection, actual native installation,
physical peer and production publisher evidence separately identified.

For every gate retain exact input/artifact/manifest/lock hashes, source
revision, native host and interpreter, original operation IDs and status,
before/after state or safe inventory digests, scope of effects, failures
and skips, logs and independently reviewed receipt. Do not archive keys,
raw exporter material or private credentials. Distinguish a successful
review from executable role trust, actual native behavior and release
authority. Retain a failed or interrupted original and require reviewed
recovery before another mutation. Do not repeat an uncertain install.

## 5. Installed Fast Connect performance

Use Session 1/S2's accepted benchmark contract and actual installed service
instrumentation; do not measure an installer fixture as product speed.
These are the owner's required ceilings, not achieved measurements:

| Cohort | p50 ms | p95 ms |
| --- | ---: | ---: |
| Discovery to eligible candidate (untrusted) | 1000 | 3000 |
| Previously paired connect to verified Ready | 500 | 2000 |
| First pairing machine time (after owner confirmation, both durable enrollments and Ready) | 2000 | 5000 |
| Automatic reconnect after route and approved peer ready | 500 | 2000 |
| Ready direct/bridge target, when implemented and independently qualified | 2000 | 5000 |

Unreachable/unsupported scoped failure feedback maximum 5000 ms.
Typical first selection-to-Ready total p50 strictly below 15000 ms with
the predeclared approval profile; include discovery and human/OS delay,
report human action and OS prompt times separately. Use at least 100 unique
original attempts per core cohort, both initiating architectures, distinct
cold/warm and service-start conditions. Record monotonic per-host
durations and original IDs, include queue/retry time, never subtract
unrelated clocks, and preserve every eligible failure/cancellation/timeout.
Use nearest-rank p50/p95/p99 and failure-inclusive ranks (unsuccessful
expected-ready attempts above every success); the S1 proposed minimum
99% expected-ready reliability remains subject to owner review. Zero
false Ready, unauthorized grants/replays or unaccounted originals.
Report loss-detection, route-restored-and-peer-ready and explicit
reconnect-request intervals separately. Do not pool native and synthetic
or ARM64 and Intel measurements. No installed timing claim currently.

## 6. Exit and existing evidence

Existing ARM64/Linux direct archive kits and portable Intel QA preparation
remain valid within their own scopes. Historical desktop baseline/candidate/
rollback and shared-runtime retention receipts do not establish Fast
Connect service startup, durable pairing, installed migration, or production
uninstall. The final integrated runtime, approved service interface,
installed native lifecycle and timing evidence, publisher trust, and S1
acceptance remain pending. Do not promote any existing catalog entry or
add OS/device scope based on this planning contract.

## 7. Evidence intake preparation

Use the [pending handoff evidence request](FAST-CONNECT-HANDOFF-INTAKE.md)
and the accompanying machine-readable template to trace exact future
receipts to the existing 18 gates. All slots remain empty and no review
or release authority is inferred from the template.
