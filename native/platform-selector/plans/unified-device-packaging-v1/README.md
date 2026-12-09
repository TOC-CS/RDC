# Unified RDC connected-device packaging extension

Status: owner-approved scope, validated planning schema and synthetic expected
outcomes. All newly proposed connected-device artifacts remain unqualified.
This extension belongs to the existing RDC installer/compatibility branch.

## Contract placement

Use the original 32-target host planner and signed candidate catalog without
modifying their schema 1 input or qualified runtime. The extension is additive
planning metadata for the next reviewed release manifest version. It is not a
second package catalog, a release manifest, a device discovery engine or an
installer. Do not pass these records into the current strict schema 1 parser.
A future versioned parser must bind the host target, remote device profile,
components, artifacts and qualification evidence into the same authenticated
release contract. Review the migration, trust, revocation and rollback design
before changing production schemas. Never add untrusted new fields to an
already signed manifest or silently weaken its verification.

Files:
- extension.json: 76 planned profiles, all 16 canonical device families,
  proposed package routes, policy and capability references, and one logical
  shared RDC product.
- extension.schema.json: strict planning-only schema, not a production
  installer schema. Actual artifact/version/model qualification fields are
  explicitly null until individually verified. Null never means unrestricted.
- fixtures.json and fixtures.schema.json: 79 synthetic expected-outcome
  contracts, including blocked selection, adoption and device policy cases.
  Schema validation does not execute the future selector or lifecycle.

The canonical requirements are the owner's RDC-CONNECT-DEVICE-PACKAGING-PLAN-
20261206.md, RDC-WIRELESS-INTEROPERABILITY-PLAN-20261205.md, RDC-UNIVERSAL-
DEVICE-EXPANSION-PLAN-20261205.md and RDC-UNIFIED-PACKAGE-PLAN-20261205.md.
The exact source plan hashes and existing host manifest hash are recorded in
the extension. The names used in this planning data are logical references,
not replacements for registered product IDs, signing identities, component
versions, permissions, MCP tools or the eventual shared wire-contract ADR.
The proposed capability IDs are not a released tool catalog.

## Packaging and selection

One independently usable RDC installation contains or makes available the
qualified components RDC Desktop, RDC Mobile, RDC Connect/Connect Hub,
RDC Connect Core and RDC MCP. EQUIP Launcher and all supported suite installers
adopt the same compatible existing installation, or stage the verified
appropriate package once. A logical package is not a universal executable.
Mobile and television companions require supported target-device setup;
network appliances normally need host-side adapter bundles, optionally with
a qualified external bridge. Installation alone creates no device grants,
pairing, remote enrollment, camera/microphone permissions or control authority.

First retain the existing local host selector and actual OS/ABI/resource
checks. Separately resolve a remote target's device class, model, firmware,
actual platform, CPU/ABI/API/page size when applicable, supported service,
distribution, permissions, license and feedback capabilities. A device that
cannot execute the common native peer contract is never counted toward the
direct native pair/trio. Keep a distinct recommendation scope and disposition:
native_install_candidate, companion_setup_required, adapter_only,
dev_test_only, restricted or unsupported. Unknown facts fail closed.
Do not offer an unqualified release URL or map an appliance to a generic
Linux binary.

Android TV/Google TV/NVIDIA Shield use proposed TV-form-factor APK/AAB
companion routes and separately qualified controller adapters. Play TV release
requirements include 64-bit support and 16 KiB page-size support; older 32-bit
models need a separately qualified permitted route. Fire OS uses its own APK
profile; Fire TV branding does not establish the operating system. Vega OS
has a distinct vpkg profile, currently documented ARMv7 physical development
target and separate x86_64/aarch64 virtual-device test profiles. ADB and VDA
are developer-only research/test routes, never implicit production setup.
Tizen wgt and webOS ipk companions need actual device/store/certificate
qualification. LG developer entitlements expire. tvOS remains app-scoped.
Roku's documented restrictions exclude third-party and in-app ECP commands;
no ECP controller is to ship. Only policy-permitted app/media experiences
or separately supported physical bridge paths may be considered.

Projectors, signage, AV receivers, soundbars, mixers, cameras/NVRs,
broadcast/presentation equipment, lighting, smart home/building systems,
network infrastructure, peripherals and legacy devices use documented,
authorized and independently qualified adapter paths. Respect model-specific
feedback, safe physical limits, privacy and manual override. Exclude unsafe
actuation and unauthorized surveillance. A command acknowledgment is not
proof of actual physical state. Raspberry Pi and compatible embedded Linux
native installations reuse existing qualified host targets.

## Shared package lifecycle design

Reference one compatible existing product installation across standalone
use and each supported EQUIP suite. Verify installed package identity,
version/protocol/dependency compatibility and artifact provenance before
adoption; preserve identity, owner state, pairing, grants and journals.
If missing or incompatible, offer a verified staged installation or upgrade
without removing the previous working version. Future implementation must
lock ownership and activation, validate immutable staged bytes, recover the
original install operation after interruption, verify health before activation,
and retain a rollback route. Removal of one suite removes only its reference;
the remaining users retain RDC. Last-reference removal remains explicit,
with clear affected-integration and owner-data choices. No automatic remote
service or permission activation. Preserve standalone use and supported
degraded/local EQUIP operation.

## Ownership, sequencing and release gates

Keep current desktop ARM/Intel wheel catalog, clean offline dependency
bootstrap, per-user installer lifecycle and rollback qualification first.
Reuse exact existing candidate receipts; do not rebuild them in this
workstream. Continue Windows/Linux native host detection, actual installer
qualification and older-system compatibility. The new profiles extend this
same workstream; no other installer or Connect implementation is forked.

U0: schema, fixture contracts, ADR/threat-model review and common Core,
LAN and native direct pair/trio.
U1: basic Android TV/Google TV/Fire OS, separate Vega investigation,
projectors/display, basic audio and compact hosts.
U2: Tizen/webOS/tvOS, multi-zone audio and supported bridge profiles;
Roku remains restricted pending policy review.
U3: signage/content rollback and authorized cameras/NVRs.
U4: professional audio, broadcast/conferencing/presentation and safe lighting.
U5: smart building, infrastructure health, peripherals and legacy hardware.
U6: common Hub UI, signed/versioned adapter distribution, cross-vendor
profiles, coordination/failover and measured physical acceptance.
Release only qualified increments. These U-series gates extend the existing
desktop Stage 2 and mobile staged performance goals; no target is replaced.
The proposed media-device latency targets and separate control/media/bulk
measurements in the universal-device plan remain unchanged.

Desktop/shared-core owner retains the shared Rust engine and wire contract;
mobile owner retains native mobile and permitted TV companion lifecycle and
physical QA; coordinated Connect adapter owners handle vendor-model protocol
qualification; installer owner retains package selection/lifecycle. EQUIP
Launcher owns shared dependency adoption; individual suites consume the
versioned scoped SDK/MCP without separate agents. Preserve Network, Direct,
Hub and Hybrid, optional primary/standby hub, native offline pair/trio, and
the existing single optional VPS. No extra gateway, mandatory coordinator or
AWS runtime dependency. Use existing Rust, supervised Ergo Extra High,
Superpowers ADR/test-driven review, existing authorized devices and build
lanes after assignment admission. Do not install SDKs, enroll hardware,
change signing, or submit new paid inference in this planning expansion.

Actual release qualification requires independently verified signatures and
provenance, exact OS/model/firmware/architecture/ABI and resources, allowed
distribution/permissions, installed launch and accessible UI where applicable,
update/rollback/removal, stable identity, explicit pairing/revocation, offline
and sleep/reconnect, authorized operation readback, safe physical behavior,
privacy, and measured performance under concurrent media. Deny debug-only
production routes, expired entitlements and revoked artifacts. Simulated
fixtures, schema checks and cross-compilation never qualify physical devices.

## Automotive and EV extension (December 6, 2026)

DEV-15 extends the original 14 families without replacing any original
profile, selector, package, Core or gateway. The unified registry now
contains 55 planned profiles (37 original plus 18 automotive), 49 controller
recognition rules (29 original plus 20 automotive), and 59 synthetic design
outcomes (39 original plus 20 automotive). Earlier counts in this document
describe the preceding checkpoint. See ../../AUTOMOTIVE-SETUP.md and
automotive-action-contract.json for CarPlay/Ultra, Android Auto/AAOS, factory
and aftermarket console, Tesla/OEM EV and distinct OBD-II transport profiles.
The action policy is a proposed runtime contract, not actual motion-safety
enforcement. No vehicle release, enrollment or operation authority exists.

## Aerial and production extension (December 6, 2026)

Current totals: 76 planned profiles across 16 families, 71 recognition rules,
79 synthetic expected-outcome fixtures, 32 preserved host targets. DEV-16
covers aircraft/controller/companion routes; DEV-08/09 extend professional
camera, gimbal, switcher and editing software routes. Prior counts describe
earlier checkpoints. See ../../AERIAL-PRODUCTION-SETUP.md and
 aerial-production-action-contract.json. No aircraft motion execution,
SDK installation or physical qualification is established.

The [universal installation operational audit](../../UNIVERSAL-INSTALLATION-OPERATIONS.md)
tracks installation location, unresolved host bindings, and the remaining
automation and delivery gates without adding a second release catalogue.
