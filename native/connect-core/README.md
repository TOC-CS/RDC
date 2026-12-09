# RDC Connect Core: isolated connection contracts

Initial desktop baseline: e8261a7c35d8ed8d93330fb6f4f79e46a212e5a3.
This Rust crate contains the reviewed Core permission and receipt contracts,
bounded device profiles, synthetic wire codecs, and a private Unix durable fixture.
The transport adapter supplies independently authenticated peer identity.
Frame checksums detect corruption and bind requests; they do not authenticate peers.
The crate adds no gateway, credential store, listener, production installer,
runtime service or real device controls.
The local owner must explicitly enroll each peer and grant individual supported
capabilities. Connection alone grants nothing. Each target independently checks
session, protocol, capability and grant at reservation and before fixture commit.
Original IDs are scoped to authenticated remote peer and local endpoint; exact
action and digest are bound to each reservation. Conflicting reuse fails.
Pending entries are uncertain, never automatically executed again. Recovery
requires a currently authorized session of the original peer. Closing a session
does not discard its original receipts. Bounded capacity fails closed without
evicting uncertain records. A revoked grant denies recovery and execution.
The fixture commits only a synthetic reversible value and receipt. External
effects and production journal integration remain unqualified.
Two independent endpoints are exercised without a hub or VPS dependency.
Production authenticated encryption, pairing UI/owner authority, persistent
journal integration, actual LAN/offline routing, negotiated multi-device
capability descriptors, time/retention policy and physical peers require review
and subsequent qualification. Session 1 owns integration. No mobile or live
runtime modification. No generic shell or native input capability.

## Bounded snapshot codec

The snapshot module encodes and validates the isolated fixture state, including peer grants, synthetic value, and original operation receipts. Decode requires the expected target identity, restores no live sessions, and retains pending records as uncertain. It performs no disk I/O or peer authentication. The bytes have structural validation only, not cryptographic authenticity. The Unix durable fixture wraps the codec for local storage. External effect recovery and authenticated device transport remain separate gates.

## Private Unix durable fixture

Explicit creation requires an existing empty, absolute canonical owner-private
directory (0700); opening never initializes or overwrites missing or malformed
state. The lock and state files are owner-private regular files (0600, one link);
an exclusive OS file lock remains held for the store lifetime. A mutation stages
and synchronizes its snapshot in the same directory, publishes it atomically,
and synchronizes the directory before returning an accepted receipt or dispatch.
The previously committed snapshot is compared before use, including receipt
queries. Storage failures poison the instance; an ambiguous post-publication
outcome is uncertain until an explicit reopen and authenticated recovery. Old
sessions and pending dispatch handles are not restored. Pending operation IDs
remain uncertain and are not automatically replayed.

The ARM64 macOS/Rust 1.89 qualification includes injected failures before and
after publication and abrupt termination of two owned test child processes,
after a committed reservation and after a committed result. These are synthetic
fixture state and receipt tests, not physical power-loss qualification, a
cryptographically authenticated journal, protection from malicious same-uid
modification, network-filesystem qualification, or proof of atomic external
device effects. The initial hard-link publication can leave two links if
interrupted before unlink; reopening fails closed rather than repairing or
resetting that state. The lock is never stolen, deleted, or replaced by the
store. Cross-architecture and production integration remain separate gates.

## Wire fixture integration

The exact reviewed 128-byte synthetic wire frame parser and in-memory fixture
are included alongside the durable store. A frame checksum detects corruption;
it does not authenticate peers. The trusted transport boundary must supply
authenticated identity independently of any frame. The in-memory WireSession
and example are test-only interfaces and do not route through DurableCore.
The reviewed Unix durable wire bridge shares the same parser and routes requests
through DurableCore checked reservation, commit and recovery. Actual encrypted
physical-device transport, response binding, and production capability negotiation
remain qualification gates.
No listener, external device effects or automatic enrollment are added.

## Portable device profile metadata

Native peers, direct adapters and companion/bridge adapters have one bounded
schema for transport identity, independent target identity, platform metadata,
and claimed capability versions and support. Validation binds the descriptor to
an independently supplied authenticated transport peer and checks its structure;
it does not authenticate the transport, attest compatibility, enroll a device,
authorize an action, or negotiate actual capabilities. Unknown platform labels
are accepted as metadata. Unavailable and reference-only capabilities do not
produce a qualified-version result. Actual platform, transport and adapter
qualification and local permission checks remain required.

## Session-bound request and response contract

The pure session_exchange module validates both bounded device profiles against
trusted transport identities and separately supplied target pins. It retains
one symmetric intersection of qualified capability IDs at exactly equal versions;
directional owner grants remain independently enforced by each target Core.
Unknown capabilities never become generic dispatch permissions. The immutable
negotiated context binds both complete profiles, role order, protocol, nonces
and authenticated channel binding into a session identifier.

An RQS1 envelope keeps the original RDC1 request byte-identical. The RDR2 response
binds the responding and receiving transport identities, session, original
operation ID and digest of the exact complete request. Outcome tags preserve
Value, Denied, Conflict, Uncertain, Unknown, Full, Unsupported and Closed.
Transport, parser and storage failures remain separate errors. Encode only an
Outcome actually returned by the selected Core or DurableWireSession.

The trusted adapter must obtain fresh authenticated channel and nonce inputs,
approve each host-target-adapter route, select a target-specific Core/store,
enforce exact stream boundaries and deadlines, and discard the negotiated
context when its channel ends. Nonzero/distinct inputs alone do not prove
freshness. Reconnection uses a fresh context and explicit original-ID recovery;
it never automatically replays an interrupted mutation.

This integration qualifies the pure contract and in-memory Core interaction.
It does not implement offer exchange, channel binding acquisition, discovery,
asymmetric device-service negotiation, or live transport dispatch of these new
envelopes. The separate physical-pair fixture preserves its earlier RDC1/RDR1
format and exact 3406865 binaries. Its transport evidence does not qualify the
new RQS1/RDR2 envelopes. Windows durable storage and every production adapter
still require their own implementation and native qualification.

## Durable session composition

The Unix durable::wire::exchange module retains one immutable NegotiatedSession,
its incoming request direction and an owned DurableWireSession. Opening validates
the negotiated context before admitting the authenticated peer to the selected
target store. The existing opaque session epoch binds the wrapper to that live
Core instance, including when two stores have the same target identity. Moving
the original store preserves that ownership; reopening it creates a new session
boundary.

Each handle call validates ownership and the complete RQS1 envelope before
durable admission. The existing durable wire path reserves, commits or recovers
the original operation. The wrapper emits RDR2 only for the actual returned
Outcome. Session/parser, admission, wire and storage errors stay distinguishable;
an ambiguous storage failure produces no response bytes. Current enrollment,
grants, revocation, persisted denial and pending-operation rules remain enforced
by the existing Core and durable store.

Explicit close retires a valid owned handle before a fallible storage close.
A failed close therefore cannot leave the wrapper reusable. A wrong-store close
does not consume the original handle, and repeated close returns false without
touching storage. The session accessor exposes codec context only and does not
establish that the wrapper is still open. No filesystem work runs from Drop.

The adapter still owns transport authentication, fresh channel binding and
nonces, approved bridge-target routing, stream framing and deadlines, and
explicit context retirement on disconnect. A reopened store requires a fresh
authenticated context and original-ID recovery. This module adds no live
RQS1/RDR2 transport or Windows durable backend. Existing publication failpoints
armed immediately before a composed request exercise reservation failure;
completion-phase and physical power-loss qualification are separate evidence.

## Admission under external CPU load

Use one shared `HostAdmission` per host accounting domain. Install
`HostPressureLimits` before publishing the first sample. Choose separate stop
and resume values from the approved host profile. CPU is busy time in per mille.
Normalized load is load average in thousandths per logical core and can exceed
1,000. Neither measurement replaces the other. Hosts without this opt-in policy
keep the existing admission limits.

Publish every observation with a strictly increasing generation via
`TelemetrySample::from_host_window` and `HostAdmission::update_telemetry`.
Supply cumulative CPU counters over a stable window, aggregate load rounded
up in millionths, the original expiry, and the existing total host and forwarding
budgets. Publish a missing window on collection failure, discontinuity or a
change of source or core set. Never extend a reading by replaying it.

A configured host starts closed. Both measurements must reach their respective
resume levels before work can start. Reaching either stop level closes admission.
A gap in valid evidence requires fresh low readings. Limits can only reduce
the caller's budgets. Existing reservations are rechecked before the first
effect. Keep their original identities and finish accounting for effects
already underway. Continue to enforce independent memory, storage, thermal
and device limits. The library does not collect OS readings or set site limits.

The local recovery reserve counts against the host total even when idle.
A closed pressure gate defers recovery queries too. When fresh capacity
cannot cover the entire reserve, admission and the first effect report a
busy host with a retry delay. This diagnostic also applies without configured
pressure limits. Missing or expired evidence still requires telemetry.
An exact fit leaves the reserve available for one eligible local query.
No recovery query releases the original or permits another execution.

## Coordinated production cues

See [production dispatch](PRODUCTION.md) for concurrent target reservations, per-device outcomes, clock translation and the boundary between the Rust host API and installed device adapters.
