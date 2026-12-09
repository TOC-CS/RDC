# Automotive and electric vehicle compatibility in unified RDC

Owner direction, December 6, 2026. Extend the existing installation,
controller recognition, shared ownership and Connect Core roadmap with
DEV-15 automotive, vehicle consoles and EVs. Preserve all prior DEV-01
through DEV-14 profiles, 32 original host targets, single optional VPS,
existing standalone installation and one shared package across EQUIP.
RDC is the common provider-neutral MCP and communication layer, not an
additional conversational AI or a separate vehicle product.

## Installer and recognition

The existing unified-device packaging extension contains the automotive
profiles. The existing Rust controller_setup::recognize function consumes
structured, authorized observations from RDC Connect Core. Reuse this
matcher and existing profile identifiers; do not create another discovery
engine or a separate public MCP tool catalog.

Recognize actual vehicle/console model and hardware revision, OEM, firmware,
head-unit operating system, native versus projected app role, OS/API/ABI,
actual USB, wireless projection, approved accessory or manufacturer service,
distribution/entitlement, allowed app/service capabilities and owner grants.
Use a stable enrolled vehicle or console identity; VIN/IP/MAC alone is not
authorization. Minimize exposure of VIN, location, trip and account data.
Collect only required information through supported APIs with consent. No
broad automotive network scan, automatic diagnostic pairing, debug mode
activation or credential access. Unknown facts block setup review.
Install the matching signed companion or host adapter only after actual
device-specific qualification, approved release trust and owner consent.
All current artifact fields remain unset. The matcher returns planning-only
intersections of explicitly observed command/event/state IDs with false
install/pairing/operation/replay authority.

A planned command ID is not an executable mapping. Before actual execution,
Connect Core must independently enforce the runtime preconditions in
automotive-action-contract.json. The current schema tests do not implement
a vehicle state detector, permission provider, or motion safety gate.

## Platform and distribution routes

- CarPlay: add appropriate supported category to existing signed RDC Mobile
  iOS app, request Apple approval and use permitted templates. Validate USB
  and wireless sessions separately. Do not claim head-unit app installation
  or unrestricted projected screen control. No separate AI chat product is
  necessary; select an entitlement matching the actual approved experience.
- CarPlay Ultra: normal app features still use CarPlay framework and approved
  category; distinguish the wireless Ultra experience from conventional USB
  CarPlay. Deeper vehicle integration requires automaker-approved
  collaboration and any applicable MFi arrangements. The automaker retains
  instrumentation, driving systems and its own vehicle services.
- Android Auto: existing Android companion with approved projected Car App
  Library category and permissions; supported USB and wireless connection
  separately tested. Bluetooth enrollment is not native vehicle access.
- Android Automotive OS: native APK/AAB with actual AAOS API/ABI and
  compatible approved Play/OEM distribution. Separate app-scoped features
  from Car Service properties that require OEM signature/privileged grants.
  Respect Car App Library permissions, system app restrictions, verified boot,
  Vehicle HAL isolation, and driver UX policies. Never treat an ordinary
  sideload as a privileged system app.
- Factory infotainment: only documented supported manufacturer interfaces
  or OEM-approved app SDKs, not arbitrary Linux/Android/QNX firmware. Use
  a permitted console/media service or separate manufacturer data adapter.
- Aftermarket Android: detect actual Android rather than assuming AAOS.
  Native compatible companion, separate qualified console management API or
  authorized parked UI workflow. App install/removal/cache and non-driving
  settings only with explicit app identity and supported permissions.
  Preserve driving restrictions, rear camera and vehicle safety interfaces.
- Alternatives when projection does not expose a capability: separately
  authorized OEM data/command service, supported native console app or
  supervised read-only diagnostic accessory. No projection interception,
  fake CarPlay authorization, entitlement bypass or generic raw bus control.

## Tesla and other EVs

Tesla Fleet API is a distinct optional, official manufacturer route, not
proof of access to Tesla's console OS. Use only supported registered-app
OAuth and required actual scopes. Separate vehicle_device_data reads from
vehicle_cmds and vehicle_charging_cmds writes. Where required, use official
vehicle-command signing and owner-approved virtual key. Retain OEM and RDC
revocation and granular per-action checks. Never request additional broad
scopes merely because available; do not expose the entire provider command
catalog. Keep provider secrets in approved OS storage or existing reviewed
credential boundary; never in MCP result or installer manifest. No live
registration, key generation, billing configuration or vehicle enrollment
in this expansion.

Initial read candidates: battery percentage, estimated range, charging
state/limit/schedule, supported cabin temperature, odometer, service and
software status when supplied. Read-only does not mean unrestricted personal
data. Distinguish cached and fresh status. No location by default, no
continuous polling or automatic wake. Use official outbound Fleet API
access with explicit billing and cloud-dependence consent. The provider
requires application registration and may charge for usage; don't promise
free or fully local Fleet API. Fleet Telemetry requires separately reviewed
public server infrastructure; not part of this gate. Do not create another
gateway or expose private RDC or vehicle services. Prefer appropriately
supported cached data where it meets freshness requirements, and label it
as cached. No cached motion status authorizes writes.

Planned supported writes: bounded cabin comfort/preconditioning, media
volume and manufacturer-managed charge limit/schedule/start/stop. Require
separate scoped authorization, trusted fresh parked state and applicable
connector/charging state, per-action validated bounds, explicit owner
confirmation for charging and other disruptive changes, OEM rejection
handling and readback. Never alter BMS, high-voltage contactors, charging
current overrides, remote drive, locking/digital keys/security, driver
assistance, brakes, steering, acceleration or other driving functions.
No firmware flashing or direct safety-related software updates. Report
software update availability and official user-mediated update route;
official scheduling is a later reviewed, parked and explicitly authorized
feature, not a generic software-write capability.

Other manufacturer EV/hybrid/ICE adapters use same semantic contract with
separate actual model/year/firmware/region/contract qualification. Research
targets include Ford, GM, Hyundai/Kia, BMW, Mercedes-Benz, VW Group,
Nissan, Rivian, Lucid, Volvo/Polestar and additional supported vendors; this
list does not assert that each offers a public API, equivalent capabilities,
subscription-free access or third-party authorization. Verify the official
interface and licensing before implementation. Never bypass gateway
protections by substituting arbitrary vehicle-bus traffic.

## Diagnostics, remote command semantics and safety

OBD-II is initially read-only through specifically supported adapters:
BLE, supported Bluetooth Classic accessory profiles, USB or approved local
Wi-Fi. Match actual adapter, host OS, transport and protocol. iOS accessory
access can require supported Bluetooth/MFi arrangements; not all generic
Bluetooth serial adapters are iOS-compatible. Use only bounded documented
read queries, exact supported data and parked supervised testing. Expose
diagnostic trouble codes, readiness, malfunction status and supported live
values where actually available. Generic OBD-II does not imply EV traction
battery or OEM module access. No raw CAN/LIN/FlexRay/UDS interface, ECU
coding, actuator tests, security access, DTC clearing or reset. Do not
connect a diagnostic adapter to a public listener. Label data source, age,
units and limitations. A diagnostic result does not establish roadworthiness
or substitute for a qualified repair.

RDC MCP receives normal typed requests and returns per-vehicle correlated
results via Connect Core. The AI provider is a client, not an authority
source. Commands, events and state readback are independent. Example
requests: read battery/range, report diagnostic codes, play permitted media,
adjust cabin comfort, change an allowed charge limit, inspect storage or
install a supported console application while parked. Direct API preferred;
otherwise use separately qualified supported app/console UI with fresh
observations and exact target. Never issue blind key macros. Missing
readback means dispatch/uncertain, not confirmed physical state.

All initial vehicle mutations require independently verified fresh parked
state, permitted UX policy and current scoped grant, plus applicable
manufacturer bounds and confirmations. If state becomes moving, unknown,
stale, revoked, or a vendor rejects an operation, stop the mutation path.
Do not queue automatic execution for when the vehicle parks. Preserve
driver-distraction protections, safety warnings, local manual control and
vehicle power management. Do not suppress safety prompts or hide a dialog.
Read-only diagnostics are supervised and parked. In-motion user-facing
media interactions, if later permitted by the platform, require their own
approved category/driver UX qualification. No safety-critical driving or
raw bus action in the initial package. Never automatically replay an
uncertain state change after reconnection. This contract is planning-only;
runtime enforcement belongs to the existing Core/adapter implementation.

## Implementation and acceptance sequencing

U0: common RDC direct peer and Core policy foundation; review automotive
observation normalization, adapter contract and threat model.
U1/U2: supported mobile projection companion, permitted native AAOS and
aftermarket console prototypes, official OEM data adapters and simulated
OBD-II transport cases, in separate admitted device-owner assignments.
U3-U5: separately qualify read-only diagnostics, Tesla/OEM EV data, parked
comfort/charge and console management. Prefer simulators and approved
isolated hardware benches before actual parked vehicles. Do not purchase,
register developer accounts, enable developer settings or enroll hardware
without separate approval.
U6: signed platform-specific artifact/adapter distribution, installation,
adoption/repair/update/rollback, permissions, revocation, physical
qualification, measured command/feedback latency and complete documentation.

Required tests include actual platform/role, exact model/firmware, wired
and wireless projection and simultaneous supported accessory coexistence,
unknown or stale motion state, app and native authority separation,
entitlement rejection/revocation, OEM/cloud failure, read-only diagnostics,
command scope, wrong model/transport, safe parameter bounds, confirmation,
no duplicate mutation, readback, power/sleep/reconnect, rate limits, privacy
and no safety-system interference. Parked real-vehicle results must be
separate from simulator or schema results. Maintain existing host/mobile
and desktop Stage 2 performance gates; vehicle physical timing is a separate
qualified measurement. Existing Mac installer staging/rollback, Windows,
Linux and legacy packages remain the installer owner's priorities.
Session 1 retains final integration/release. Session 3/Connect owners own
actual device communication and runtime permission gates. Mobile owners
retain platform entitlement, companion and physical test ownership.
Reuse prior Ergo-built Rust matcher, established Superpowers tests,
cooperative build and distributed engineering lanes. New substantive code
assignments use approved supervised Ergo Extra High; no duplicate Core or
new inference for this additive data/test extension.

Official research anchors (checked December 6, 2026):
- https://developer.apple.com/carplay/
- https://developer.apple.com/documentation/carplay/preparing-your-ios-app-for-carplay-development
- https://support.apple.com/guide/iphone/connect-to-carplay-iph6860e6b53/ios
- https://developer.apple.com/documentation/externalaccessory/
- https://developer.android.com/training/cars
- https://developer.android.com/training/cars/apps/library/car-hardware-api
- https://developer.android.com/reference/android/car/VehiclePropertyIds
- https://developer.android.com/training/cars/distribute
- https://developer.android.com/docs/quality-guidelines/car-app-quality
- https://source.android.com/docs/automotive/security/vehicle_system_isolation
- https://support.google.com/androidauto/answer/6348019
- https://developer.tesla.com/docs/fleet-api/
- https://developer.tesla.com/docs/fleet-api/authentication/overview
- https://developer.tesla.com/docs/fleet-api/virtual-keys/overview
- https://developer.tesla.com/docs/fleet-api/endpoints/vehicle-commands
- https://developer.tesla.com/docs/fleet-api/endpoints/vehicle-endpoints
- https://developer.tesla.com/docs/fleet-api/billing-and-limits
- https://developer.tesla.com/docs/fleet-api/fleet-telemetry
