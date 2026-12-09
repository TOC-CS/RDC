# Universal RDC installation operational audit

Scope: installer only. The existing host and connected-device catalogues remain
the single planning source. This is an audit, not a new release catalogue.
All package routes are unqualified for production.

## Evidence and coverage

The retained provenance audit verified 15 outer archives, 15 manifest pins,
an embedded Intel native wheel and two Debian artifacts. The separate wheel
composition review verified five distinct RDC wheel identities across 23
occurrences; the historical partial-overlay failure remains held. These are
retained artifact checks, not a new native lifecycle run.

The current inventory has 32 host targets, 76 device profiles, 16 families
and 17 candidate records. Native development installation evidence exists
for ARM64 macOS, compatible Intel macOS and one Linux x64 target. Two Windows
x64 targets have full-runtime qualification payloads; five Linux targets
have dependency payloads; 22 host targets remain planned. Zero production
installers are qualified. Host target evidence is not a count of distinct
supported OS versions or devices.

## Automation audit

| Phase | Existing capability | Operational gap |
| --- | --- | --- |
| Download advice | Normalized browser/manual platform and explicit device profile; 32 host and 76 device planning routes | No production download service or trusted release feed. Native CPU/ABI must not be guessed from browser architecture. |
| Route resolution | New package-route advice distinguishes native, companion, host adapter and external bridge; explicitly blocks restricted/dev-only routes | 40 eligible profiles need explicit host binding. Empty refs do not imply any host. Model, firmware, SDK and target permissions still require actual observation. |
| Host admission | Native macOS probe; portable Windows/Linux observation parsing; exact-host offline stager and prepared Windows QA | Actual native Windows and additional ABI/architecture evidence; integrate host/resource admission before download/stage decisions. |
| Artifact trust | Independent pins, signed candidate review, wheel/native metadata, offline archive and payload checks | Approved publisher trust root, production signing/notarization where applicable, revocation/rollback policy and complete integrated artifact-role binding. |
| Dependency assembly | Pinned offline wheels, atomic receipts, native ARM64/Linux archive intake, pending Intel direct-intake kit | Self-contained interpreter/runtime on applicable platforms, full optional-feature closure, verified host-specific dependencies and licenses; no automatic unreviewed dependency substitution. |
| Install and activation | Isolated private fixture staging and actual historical native runtime rehearsal | One integrated approved installer flow, service startup, secure identity, user-approved pairing and native installed Ready; no production service activation yet. |
| Recovery/update/remove | Shared reference-aware fixture, preserved original IDs, historical rollback receipts | Reviewed service/state migration, safe repair, interrupted-operation recovery, actual update/uninstall/reinstall with shared references and preserved identity. |
| Release operations | Exact catalog, sealed engineering receipts and focused regression tests | End-to-end build matrix, reproducible signed artifacts, per-host native qualification, safe channel/version policy, actual installed performance and S1 release acceptance. |

The new advisory is an internal planning component. It adds package_route
to explicit device-profile results; it does not pick a released artifact,
download or run one. Existing top-level compatibility fields are retained.
Consumers must use package_route when determining the intended installation
location. No native install is required on a target that exposes an approved
adapter interface, but the installation host/bridge and target interface
must each be independently qualified. A companion can reside on a vendor
controller, phone, or supported target according to the approved profile.

## Package coverage by device family

Each unresolved count identifies eligible profiles with no explicit planned
host binding. A planned reference is not a verified compatible host.

| Family | Profiles | Unresolved eligible host binding | Planned routes |
| --- | ---: | ---: | --- |
| Computers and servers | 2 | 0 | native install candidate: 1, companion setup required: 1 |
| Mobile and wearable | 2 | 1 | companion setup required: 2 |
| TVs and streaming devices | 19 | 13 | companion setup required: 7, adapter only: 6, dev test only: 4, restricted: 2 |
| Projectors, LED walls and presentation displays | 1 | 1 | adapter only: 1 |
| Digital signage and kiosks | 3 | 2 | companion setup required: 1, adapter only: 1, native install candidate: 1 |
| Consumer audio, AV receivers and soundbars | 1 | 1 | adapter only: 1 |
| Professional audio | 1 | 1 | adapter only: 1 |
| Network cameras, PTZ and authorized NVR | 5 | 1 | adapter only: 5 |
| Broadcast, conferencing and AV routing | 8 | 1 | adapter only: 7, companion setup required: 1 |
| Lighting and stage equipment | 1 | 1 | adapter only: 1 |
| Smart home and building systems | 1 | 1 | adapter only: 1 |
| Networking and infrastructure | 1 | 1 | adapter only: 1 |
| Peripherals, music and assistive technology | 1 | 1 | adapter only: 1 |
| Embedded and legacy hardware | 2 | 1 | native install candidate: 1, adapter only: 1 |
| Automotive, vehicle consoles and electric vehicles | 18 | 14 | companion setup required: 5, adapter only: 12, restricted: 1 |
| Drones, aircraft controllers and aerial cinematography | 10 | 0 | companion setup required: 3, adapter only: 6, restricted: 1 |


## Priority package and delivery work

1. Current milestone first: one shared signed RDC installation on the accepted
   ARM64 and Intel service/runtime; exact host selection, offline/online
   artifact verification, dependency closure, installed service startup,
   explicit secure pairing, Ready, repair, update, rollback and uninstall.
   Keep the existing Intel QA packet pending until actual native evidence.
2. Existing desktop backlog after the current milestone: native Windows x64
   EXE/MSI and portable path using the prepared runtime closure; Linux x64
   DEB/RPM and portable staging with the final accepted Core composition.
   Resolve ARM64, musl and legacy CPU/ABI dependency closure separately.
   Preserve planned FreeBSD, ChromeOS and legacy tiers without claiming
   support based on generic host names.
3. Companions and host adapters: reuse mobile owner app identities; qualify
   phone, TV, streaming, signage and vendor-controller distribution. Review
   each actual SDK/runtime, target model, firmware, permissions and feedback
   capability. Professional audio/video, camera/PTZ, production software,
   lighting, networking and accessibility can use modular signed host
   adapters or supported workflow extensions rather than device binaries.
   Automotive and aerial routes retain their specific authority and safety
   boundaries; no silent pairing, unsafe actuation or firmware changes.
4. Additional delivery scenarios for future review: managed enterprise/MDM
   distribution, silent staging with separate explicit permission and pairing
   approval, offline/air-gapped recovery kits, headless or NAS/container host
   suitability, signed dependency/driver and adapter add-on packs, and
   restricted-resource/accessibility deployment options. These are
   deployment requirements to assess against the existing catalog, not new
   qualified platforms, packages, or separate RDC product lines.

## Universal workflow acceptance

The desired flow is one Download RDC entry point with manual override:
identify intended target and route, observe the actual installation host
and target compatibility, choose an independently authenticated compatible
package, verify every artifact, stage into a new private/versioned location,
validate dependencies and runtime, recover or adopt existing identity/state,
obtain required owner approvals, then activate the accepted service.
Show actionable failure rather than substitute another architecture.
A portable installer may be available without a full installer; distinguish
portable QA, actual installation, operational readiness and release trust.

Use a single approved package and component identity for standalone and
EQUIP. Keep installation and device pairing separate. Reuse verified
dependencies and adapters when their exact version, identity, compatibility
and authority match; retain originals across interrupted work. Do not
automatically fetch unsigned modules or widen grants. Preserve one optional
VPS, existing signing identity and current resource controls.

The release process must run per-target build, exact artifact verification,
native clean-stage/startup, negative admission, lifecycle and recovery,
host-specific publisher verification, and final review gates. Retain
original operation IDs and raw evidence for every gate. Current Fast
Connect FC-0 and service handoff prerequisites remain unchanged. No
new OS or device implementation has begun under this audit.
