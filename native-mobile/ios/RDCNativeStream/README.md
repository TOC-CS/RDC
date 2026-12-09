# Owner-local native frame handoff

This is the first isolated source component for the continuous-feedback
architecture. It accepts already authorized app-owned CoreMedia video
samples and retains the native CoreVideo pixel-buffer reference in a
single-slot mailbox. It does not initiate capture, inspect other apps,
grant input authority, alter OS settings, or expose a remote input API.

The producer owns an epoch. Replacement, loss of consent or source changes
must invalidate that epoch; delayed callbacks cannot revive it. A newer
frame replaces an unread older one. Invalid samples clear pending content;
duplicate and out-of-order presentation timestamps cannot replace newer
content. The consumer takes each frame once, with a 50 ms maximum residence
measured using the local monotonic clock. A consumed pixel buffer remains
owned by its consumer until release: the caller must independently enforce
scope, revocation and freshness before processing or sharing it. Buffer
producers must preserve immutability for the retained reference lifetime.

The slot is neither a screen-capture API nor a privacy verifier. It does
not establish device render time or end-to-end frame age. Its metrics
describe only the local publication and consumption boundary.

## Source verification

The actual native Swift implementation was compiled on the owner Mac
using the installed Xcode toolchain. Its separate iPhoneOS 27.0 deployment
target typecheck passed using the 27.2 SDK.

Run the synthetic host contract with:

    xcrun swiftc -O -parse-as-library \
      native-mobile/ios/RDCNativeStream/RDCNativeFrameSlot.swift \
      tests/native_stream_frame_slot_check.swift -o /tmp/rdc-frame-slot-check
    /tmp/rdc-frame-slot-check

This uses generated CoreMedia samples, not a device screen. The 300 timed
exchanges share one preallocated 640x480 BGRA pixel buffer and verify that
the exact buffer reference is delivered. The test excludes frame capture,
pixel production, decoding, video transport, vision, and native input.
It is not a physical frame-rate or control-loop benchmark.

## Next integration boundary

Use Apple's public, user-consented ScreenCaptureKit picker for a dedicated
RDC-owned fixture app, on supported iOS/iPadOS versions. Consult the actual
SDK: the macOS minimumFrameInterval, pixelFormat and queueDepth stream
configuration properties are unavailable on the inspected iOS 27.2 SDK.
Do not blindly carry those options into the iOS implementation. Handle
screen-frame status, scope changes, stop events and consent loss before
publishing into this slot. Validate source identity and orientation,
measure actual capture-to-consumption latency, and test under sustained
backpressure before adding a transport or a controller.

Apple documents external pointer/assistive devices, not a general public
API that converts Mac-side virtual HID into independently controlled iPad
touch contacts. The proposed input transport is a separate feasibility
question. Do not assume arbitrary multitouch, sub-10-ms input, or an
automatic workaround for a refused device operation. Retain existing
qualified input routes and exact rollback. The 300 ms physical and hosted
acceptance gates remain open. The earlier blocked USB capture route remains
disabled. This source is not installed in the production companion.

Initial host-only result: 629 assertions passed, 300 exchanges; p50 0.001125 ms, p95 0.001167 ms, maximum 0.028000 ms. This is reference handoff only.
