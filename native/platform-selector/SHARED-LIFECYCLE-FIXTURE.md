# Shared installation lifecycle implementation fixture

This development component extends the existing platform selector rather
than introducing a new installer, package manager, Connect Core or service.
It exercises the transaction and ownership contract required by standalone
RDC and all supported EQUIP suite installations. It cannot install or
activate a real application, establish release trust, or grant device access.

## Pure Rust transition

The fixture-only --fixture-lifecycle-transition mode reads a bounded JSON
envelope containing state and request. The state has schema 1, scope
development_fixture, a fixture-prefixed instance identity, generation,
sorted unique owner references, active/previous release references and
an optional staged candidate. Release references bind source revision,
artifact SHA-256, target ID and a positive protocol major. These are
identity fields, not assertions that the release has been installed,
is compatible with the actual host or has verified publisher trust.

A request binds the same instance and expected generation. The strict
action enum supports stage, record_health, activate, discard, adopt,
detach and rollback. Staging preserves current active metadata.
Activation requires the exact staged identity and recorded receipt
digest. The receipt must be independently verified by a future installer;
the fixture only proves identity binding. A replacement must match the
existing target/protocol fields; actual platform, dependency, version and
migration checks belong to the existing authenticated release workflow.

Adoption adds one reference for standalone or a suite without changing
instance identity. Duplicate adoption is a no-op. Removal of a suite
removes only its reference; even the last reference retains the release
and returns explicit_removal_review_required. Rollback swaps exact
active and previous release metadata and preserves all references.
No real runtime files or data are removed. Every result explicitly
preserves install_authorized=false, pairing_authorized=false and
operation_authorized=false.

## Disposable durable registry

shared_lifecycle_fixture.py is an isolated POSIX development harness,
not the production installer database. It requires an explicitly created,
owner-private fixture-named directory and a fixture identity, never
adopts an arbitrary existing installation database, and pins the original
selector binary digest. It uses the existing review path checks and
standard SQLite rollback-journal transactions with FULL synchronous mode.
The caller's canonical request snapshot, original operation ID, exact
result and new metadata state commit together. A generation conflict
fails closed. An exact repeated operation ID returns the original receipt,
even after later successful operations; conflicting reuse is rejected.
Missing original outcome is unknown, not authorization to replay.
The fixture receipt count is bounded independently from the actual RDC
journal. No retention policy for the live gateway is changed.

Tests use real child-process termination before and after commit and
concurrent stale-generation adoption attempts. They establish local
SQLite transaction/recovery behavior, not power-loss durability on all
filesystems, adversarial concurrent path-replacement safety, production
migration or permission authority. The harness is for a static local
owner-controlled directory.

## Existing installer integration boundary

The next real installation phase must reuse the existing platform selector,
signed artifact review and qualified offline dependency evidence, including
the independent Intel Mini bootstrap. Stage verified immutable bytes into
versioned per-user runtime directories; validate dependencies, exact
platform artifact, trust, previous version and health before an explicitly
authorized activation. A real health receipt must bind the actual installed
artifact and observed runtime, not a self-reported flag. Preserve the
existing Mini installation, stable identity, owner state, pairing, journal,
permissions and current gateway. Release trust, runtime staging,
activation/rollback rehearsal, actual clean installation, upgrades and
uninstall remain separate requirements. A production registry requires
an approved state-location, migration, lock/ownership and recovery design.

The unified-device packaging extension remains the same versioned planning
contract. Do not activate remote companions or device adapters as a side
effect of adopting a local package. One shared installation serves all
EQUIP suites; the current direct native pair/trio, optional hub, offline
operation, separate capability grants and existing single optional VPS
remain unchanged.


## Same-release repair lifecycle

The development fixture accepts optional signed_stage_receipt_sha256 on a
release reference. Omission preserves the original ordinary-upgrade wire
shape. A distinct explicit stage_repair action binds the exact active
reference, replacement reference, existing consumer, stage identifier and
repair_readback_sha256. The two references must identify the same revision,
artifact, target and protocol, but different signed-stage receipt digests.
The generation and registry operation-identity fences remain in force.

Repair readback is independent of health evidence. Neither the readback
digest nor either signed-stage digest is accepted as the repair health
receipt. The existing record_health and activate transitions remain
required; these are fixture metadata transitions, not execution authority.
On repair selection, active points to the replacement while previous and
shared ownership references are preserved. The damaged instance is retained
in the caller's fixtures and original journal, never made the automatic
rollback reference by repair selection. If there was no previous reference,
repair selection does not invent one.

Verified on native macOS ARM64: 124 Rust tests, strict Clippy, formatting and
optimized release build; nine durable registry tests including interruption
before and after repair selection, exact replay, rejected unsafe rollback
and preserved owner state. A separate actual retained signed package readback
revalidated 1,047 direct members and bound both stage receipts and the actual
review digest to the durable fixture. It remained pending separate health
evidence and rejected activation without health. The initial fixture seed
and the selection/rollback tests are synthetic metadata only; no live
runtime health or installed service activation is claimed.
