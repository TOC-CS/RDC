# RDC unified aerial cinematography and production installer extension

Owner direction, December 6, 2026. Extend the same RDC Desktop/Mobile/Connect/
Connect Core/MCP product and EQUIP adoption contract, not a separate aircraft
or video product. Session 1 owns underlying Connect Core, flight authority,
actual adapter transport, safety enforcement and final integration. Installer
owner provides package selection, SDK/driver/permission staging, distribution
and compatibility evidence. No duplicate Core, gateway, device service or
conversational AI. Use existing Rust-first, supervised Ergo Extra High and
Superpowers workflow. This additive catalogue reuses the Ergo-developed
recognition engine; no new provider invocation was needed.

## Setup and package routes

Identify actual aircraft, controller, ground station, camera payload and
production workstation as distinct device roles. Record exact manufacturer,
model, hardware revision, firmware, controller OS/build, native host CPU/ABI,
SDK/API generation, available interface, drivers, media formats, dependencies,
permissions and licensed distribution. Unknown, ambiguous, revoked or
unsupported facts block automatic selection. Vendor family names are research
anchors, not an allowlist of qualified models.

Detect USB, Wi-Fi, Bluetooth, Ethernet and manufacturer-specific wireless
interfaces only through supported OS/vendor discovery and explicit owner
scope. A controller-to-aircraft wireless link is not a generic network
endpoint for RDC. Select the appropriate versioned signed host adapter or
approved native companion. Require documented matching SDK/driver versions,
licenses, signatures, platform distribution, exact compatibility evidence
and existing package/owner-reference checks. Do not install SDKs, enable
debug/developer settings, change firmware or grant permissions automatically
without the separately authorized setup. No mandatory public listener,
second gateway or cloud dependency. A vendor-specific cloud service is
optional, explicit and separately reviewed.

DJI MSDK V5 Android: exact product/controller/firmware matrix from official
release notes. December 1, 2026 documentation lists Mini 3/3 Pro/4 Pro and
multiple Matrice/Mavic enterprise models. Older Air/Mavic/Phantom/Inspire
and Matrice products use separately matched legacy SDK releases; iOS and
Android support is checked independently. Do not assume consumer DJI RC
variants accept an APK. Enterprise Edge/Pilot Plugin and Payload SDK are
separate host/payload routes, with exact SDK-supported hardware and
distribution. An SDK listing is not proof of a working RDC adapter.
No firmware flashing or forced migration to a different SDK generation.

Parrot: use Ground SDK for supported Android/iOS variants, Olympe on its
supported Linux host with PDrAW/media stack, and exact model firmware.
Official AirSDK is a distinct onboard mission development path; this
installer does not create or deploy flight missions. PX4 and ArduPilot:
use separately matched MAVSDK/approved MAVLink ground or companion
interfaces, with actual dialect/version, SDK ABI and supported telemetry,
camera and gimbal capabilities. Supported Linux embedded companion
computers reuse the existing native Linux host catalogue. macOS and
Windows ground stations require their own qualified SDK builds. No raw
message forwarding or generic flight-controller install.

Professional cameras: Canon EDSDK and CCAPI are distinct USB/network
interfaces. Sony, Nikon, Panasonic, Blackmagic and additional manufacturers
remain exact official SDK/API research targets. Reuse DEV-08 for cameras,
PTZ and gimbals; verify actual supported lens/exposure/recording and
bounded payload motion. Reuse DEV-09 for production switchers and editing
workstations. Capture/codec SDKs, including vendor-licensed transports,
are conditional on actual host support and redistribution review.

OBS: authenticated WebSocket (included in OBS 28 and later) with version
qualification; do not weaken authentication. ATEM: official switcher SDK
with actual Mac/Windows host/ABI, model, firmware and SDK/license checks.
AeroCaster: supported iPad LIVE app, VRC-01 USB hardware and supported
satellite camera network. Camera/microphone/local network/photos grants
remain visible and separate. No public AeroCaster control SDK is established
here; the qualified observed UI path is a proposed route, not an implemented
adapter. Never treat lack of a public SDK as permission to intercept traffic.

Final Cut Pro: versioned FCPXML exchange and supported workflow extension,
not direct modification of native library data. Apple Motion: approved
FxPlug effects and compatible template workflows; other editing functions
require supported API or independently qualified authorized desktop UI.
DaVinci Resolve: installed official scripting documentation and version/
edition/permission review before scripting or rendering; no license bypass.
Premiere Pro: approved UXP plugin distribution, with 25.6+ as a researched
starting point, exact host/API/permissions and separate legacy route. No
silent developer-mode setup or purchases. All editing routes stage project
copies, preserve original media and verify output locations. RDC can later
provide a common import/copy and editing workflow across supported editors,
without pretending all editors have the same API.

## Authority, media and flight safety

A match from controller_setup::recognize is a planning-only intersection
of observed and allowed semantic commands, events and states. It provides
neither installation authority nor actual control. Use the same existing
MCP interface after reviewed Core integration. Candidate operations:
authorized video preview, camera capture and recording, bounded camera
settings and gimbal control, checksum-verified footage copy, preview/
program selection and production recording with operator grant, supported
project exchange, effects and render staging. Initial public-stream start
is excluded from these new rules. No silent recording, audio capture,
surveillance or public stream publication. Preserve source footage and
original project data. Do not equate dispatch with confirmed device state.
Separate video, bulk transfer and control traffic so footage transfers do
not interfere with the human pilot's control or real-time feedback.

Read-only aircraft health, battery, link, flight state and pilot-authority
observations are separate from aircraft motion. Initial installer action
allowlist has no arm, takeoff, flight trajectory, mission upload or raw flight
control operations. Supported pilot-authorized aircraft operations are a
future Session 1 acceptance gate, requiring an independently reviewed Core
policy, fresh telemetry, exact device/authority, aircraft manufacturer
limits and applicable aviation law, supervised simulator and bench tests,
qualified human pilot with immediate physical override, verified link-loss
behavior, safety systems and physical flight acceptance. No bypass of
geofencing, remote identification, failsafes, collision protection or
firmware integrity. No automatic replay or unsupervised flight. A remote
video feed alone cannot establish required pilot situational awareness or
authorization. US operations must comply with applicable recreational
or Part 107 rules, airspace authorization, visual-line-of-sight requirements
and any applicable waivers and Remote ID requirements. Other jurisdictions
need separate review.

## Qualification and sequencing

Preserve existing host installer work, 32 host targets, previous 55
connected-device profiles and all automotive, TV and other contracts.
DEV-16 covers aircraft/controller roles; camera and workstation profiles
extend their existing DEV-08/09 families. Current total 76 planning
profiles, 71 interface rules, 79 synthetic expected-outcome design
fixtures. The bounded catalogue accepts up to 128 rules; all earlier
rule-validation and capability-list limits remain. This is setup code and
planning data, not a released SDK or actual device qualification. Future
gates: approved artifact source/license, exact native build and SDK,
signed package, explicit permissions, isolated simulator/bench, hardware
identity and supported interface, real authorized readback, interruption/
recovery, upgrade/rollback, manual override and separate performance
measurements under media load. Session 1 integrates reviewed Core
functionality; mobile owners retain signed companion setup. Installer
owner will package only qualified components, in the existing unified
catalogue, standalone and EQUIP. Neither this extension nor the archived
Windows/Linux dependency payload qualifies new physical hardware.

Research anchors are stored as exact URLs in
plans/unified-device-packaging-v1/aerial-production-action-contract.json.
Official documentation was reviewed on December 6, 2026. SDKs, driver
packages, API registrations and licenses are not acquired in this phase.
