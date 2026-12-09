# Captured contact-stream qualification

Status: private source candidate. Captured playback is unavailable through the
qualified current XCTest connection. Do not enable this route or treat native
stream construction as physical touch acceptance.

## Scope and source

This directory retains an isolated fixture-only input prototype and a read-only
capability admission check. It is not wired into the deployed RDC worker or the
mobile companion build.

- `RDCExplicitContacts.inc` constructs a bounded native event stream with stable
  contact identities, complete active-contact frames and explicit releases.
- `RDCCapturedQualification.inc` parses the private fixture request, binds it to
  the actual native frame and orientation, and revalidates foreground geometry
  immediately before any permitted synthesis.
- The capability helper checks the installed XCTest session's advertised
  `HID event recording` version before construction or input. Version 2 or newer
  is required by the inspected client. Missing objects, incompatible method
  signatures and exceptions must refuse the route.

The route depends on the isolated WebDriverAgent candidate's existing default-off
`rdcCapturedStreamsQualificationEnabled` setting. It requires the exact diagnostic
fixture bundle. No malformed or refused captured request falls through to ordinary
touch synthesis. The host owns the durable one-shot experiment boundary; this
prototype is not a server-side exactly-once API.

## Actual November 25, 2026 result

A privately signed candidate was built and tested against the exact retained
physical iPad and OS build. The construction-only request successfully created a
35-frame, 650 ms `RECAP0` stream, serialized to 24,532 bytes. Native decode checks
verified its contact identities, frame contents, timestamp ordering and final
planned all-up state.

The sole dispatch request returned XCTestErrorDomain -999:

> Remote interface does not support playback of event streams with a target frame or speed.

Static inspection of the installed client located that exact error before either
daemon synthesis transport call. For every first-path type-4 record it checks
`HID event recording` and requires a version greater than 1. It does not examine
the frame or speed at that branch.

The inspected developer-image daemon registers capability version 2 only when
`supportsHIDEventRecording` succeeds. That predicate delegates to
`hasAppleInternalSecurityPolicies`. No supported way to enable that capability
on the qualified connection was established. A different frame, speed or guessed
initializer is not a correction. Do not alter capability advertisements,
entitlements, security-policy predicates or protected processes, and do not invoke
an alternate RPC around the refusal.

The live negotiated numeric version was not read separately. The actual refusal
establishes that the client's check did not receive a value greater than 1.
The inspected daemon's binary was read from the installed developer image, not
hashed from a live process on the iPad.

## Evidence and accounting

The original campaign closed at 87 charged cases/operations, including one
expected failing timestamp regression, eight passing source cases, build/signing
checks, the physical requests and cleanup. The capability preflight followup ran 11 charged host checks: one initial pass,
one initial failure, one focused diagnostic and eight passing final cases. The
shared total is 98, including the original 87, within the same 100-operation
ceiling. Static compilation and review are recorded separately.

The focused diagnostic showed that Foundation's method-signature frame storage
was 224 bytes even for the reviewed `@16@0:8` encoding. The final guard therefore
validates exact encoded ABI strings, argument types/counts and return sizes,
without equating forwarding storage with encoded argument offsets. Eight final
cases passed for missing objects, incompatible ABI, unsupported versions, a
supported version and exceptions. Independent source review found no blocking
issue. No additional device input was used for this correction.

Retained private receipt identities:

| Evidence | SHA-256 |
| --- | --- |
| Physical campaign result | `6b27f7100a99abb4c0b44d3a468c7ca75b37373615f7704813f69d1219dffb3e` |
| Actual revised signed build | `2c1bd266f0dc130d57bb86689eecac42036bab7c01fb006deb9fb9f72c87e577` |
| Physical harness | `bd249be524036c769edc9ae555ea299f6f08dfcd30c44e99b223d69a43bd5825` |
| Capability investigation addendum | `18336b850eee507e8f5b6102369acd1cb5f8f4d74a4b177bbd2a9207d031a8f5` |

The original companion and driver were restored. A fresh original-driver session
verified the native runtime sentinel and absence of private qualification settings.
All owned process groups stopped and loopback ports closed. The physical campaign
did not publish a build or change production.

## Limits and next acceptance gates

Construction and serialization passed. Captured playback, corrected physical
contact identity and end-to-end latency did not pass. No COD or GarageBand
performance claim follows from this result.

Earlier ordinary touch evidence remains relevant: native client path identities
were stable, while the instrumented app received incorrect independent endpoints
and release durations. Matching static daemon/Recap code drops path keys when
creating coordinate arrays and then updates or releases positional slots. That
mechanism is consistent with the observed failure; it is not a downstream live HID
packet trace.

Any further input implementation must use a legitimately supported route and
pass independent physical contact checks before game or instrument testing.
Never retry a timed-out or uncertain input automatically. A serialized final-up
plan and a prepared cancellation record do not prove cleanup after a lost process
or transport.

## Final preflight source build

The complete isolated WebDriverAgent source compiled successfully for arm64 iOS
with the capability preflight integrated at both entry points. The minimum target
remains iOS 17. The unsigned framework and its embedded copy have identical bytes.
This was a source-build verification only; the revised preflight was not installed
or treated as a new physical playback result.
