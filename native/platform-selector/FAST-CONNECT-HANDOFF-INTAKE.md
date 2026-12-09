# Fast Connect installer evidence intake

Status: pre-integration planning. This document refines the existing
[installed-runtime contract](FAST-CONNECT-INSTALLER.md) and its 18-gate
acceptance matrix. It is not a new runtime interface, deployment plan, or
authorization protocol. Session 1's exact accepted native service interface
remains authoritative. The current FC-0 physical gate has priority.

The adjacent handoff-evidence-template.json is an intentionally empty
evidence request. All slots are pending. Populate a separate receipt copy
only after evidence arrives; preserve this template and the original records.
A populated form, valid JSON, or matching hash is not proof of acceptance.
The installer must not generate a Session 1 approval or trust its own
unreviewed candidate's checksum as an independent provenance pin.

## Required provenance for an actual handoff

Every evidence reference needs an independently obtained digest of the
exact referenced file, a stable artifact/receipt identifier, producing
owner, exact source revision, evidence scope, and actual observed result.
For an executed gate also retain original operation/request identifiers,
exit/result status, and the exact input and environment references.
A failed, timed out, interrupted or uncertain original remains a separate
record; do not reclassify it by adding a new success receipt. For a review
or design input with no execution, state that explicitly instead of
inventing an operation identifier.

The template uses named slots for evidence, not proposed service APIs.
References can point to multiple independently pinned receipts where a
slot needs separate ARM64 and Intel evidence. Use owner-controlled private
storage references, not embedded keys, credentials or raw state. The
installer should verify exact referenced bytes before interpreting a receipt.

| Evidence class | Cross-check before accepting the evidence for review |
| --- | --- |
| S1 native acceptance | Explicit accepted scope and revision for the new service and interface, with FC-0 and relevant FC-1 through FC-4 predecessors. A diagnostic peer fixture, planning acknowledgment or a local-loopback pass is insufficient. |
| Complete composition | Reconcile the approved source/export manifest, complete expected package inventory, lock/dependency manifests and actual package members. Every artifact binds its role and source. No partial overlay or stale baseline substituted for new Core content. |
| Per-architecture runtime | Separate exact ARM64 and Intel artifact pins, host/OS/ABI and qualified runtime evidence. Match the artifact bytes, not only filename or platform tag. A universal compatibility claim requires independent slice/host qualification. |
| Versioned interfaces | Reviewed service startup/status/shutdown and ownership, initialization, Ready, owner pairing and capability policy, reconnect/recovery, persistent schema and migration/rollback. Interface versions and supported host scope must match the accepted composition. |
| Package and publisher trust | Exact independently reviewed build provenance, package and publisher identity, dependency closure, signing and host-specific trust evidence. Keep development-only intake distinct from release eligibility. |
| Installed lifecycle and performance | Per-gate native installed evidence bound to the same runtime and supported host. Preserve original receipts, negative cases, before/after protected-state digests, timing cohorts and failures. No reuse of fixture timings as installed performance. |

## Intake decisions

Use the following ordered review checkpoints. These are review dispositions,
not runtime state names and not implementation of an installation gate.

| Checkpoint | Required decision |
| --- | --- |
| Accepted service absent, incomplete, or unreviewed | HOLD: native handoff pending. Retain all existing candidates; no packaging or service changes. |
| Manifest, revision, role, interface or architecture mismatch | REJECT the input for integration; retain mismatched bytes and original evidence. Obtain corrected reviewed inputs, not guessed replacements. |
| Existing candidate is historical/diagnostic only | REFERENCE ONLY: useful QA evidence within its own scope; never a substitute for the accepted service. |
| Exact accepted runtime handoff is coherent | Eligible for installer integration review, subject to the existing ownership, independent artifact and resource gates. This is not release authority or permission to activate a service. |
| Actual installation or migration original uncertain | HOLD RECOVERY: retain staged inputs, owner references, logs and state. Inspect the original; no automatic retry or rollback using unverified compatibility. |
| Publisher, installed lifecycle, performance, or independent host proof missing | HOLD RELEASE: retain the development candidate. Do not promote the catalog, publish a supported host claim or advertise a measured Fast Connect target. |
| Exact installed evidence independently accepted | Submit the reviewed package and complete receipt set to Session 1 for the separate release decision. No template or installer-generated boolean confers authorization. |

For any returned native artifact, reuse the existing complete wheel and
relay-coherence review, native binary metadata review, offline archive
and atomic receipt gates within their actual scopes. Add the service
composition and role checks only after the approved interface is available.
Do not execute an artifact merely to infer a missing role or launch option.

## Protected-state and lifecycle evidence

The lifecycle evidence slots bind the original installed and candidate
artifact identities, active version, service ownership, stable identity
reference, pairing/grant/revocation state, schema version, original
operation inventory and shared standalone/EQUIP reference state. Collect
only an approved sanitized inventory or digest, not a copy of credentials.

A migration compatibility receipt must identify supported old/new versions
and schema directions, owner-controlled backup/recovery semantics and the
reviewed rollback procedure. If backward compatibility is not approved,
do not assume that switching an executable can safely revert a migrated
store. Retain the unknown or failed attempt, and use the reviewed
reconciliation decision before altering the active version.

Repair evidence distinguishes a verified owned runtime component from
owner data; reinstalling a runtime cannot recreate or widen grants.
Removal evidence distinguishes detach from authorized final removal,
preserved shared owners, service cleanup, retained data/identity choices,
and unresolved original receipts. No broad process termination, unrelated
file cleanup, or automatic state deletion is implied.

## Evidence linkage to the existing matrix

The machine-readable template maps each FCI-01 through FCI-18 to named
evidence slots and the existing evidence scope. For both-Mac gates require
separate exact installed receipts; for physical-pair gates preserve both
endpoint receipts and the reviewed joint scope. A single native result
cannot fill both architecture slots. The performance slot references
S1/S2's accepted instrumentation and raw, per-original cohort evidence,
not an independently invented benchmark schema. Check the complete
denominator, failure-inclusive ranks and all required conditions against
the existing owner requirements. Do not request or run a second physical
qualification through this form.

FCI-01 through FCI-18 remain pending in the unchanged acceptance matrix.
The template intentionally contains no current acceptance receipts,
no installed timing values and no approved executable or service name.
Existing historical package candidates remain unchanged. A later S1
handoff may require review of these planning field names before use.
