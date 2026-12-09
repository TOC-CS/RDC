# macOS USB preview transport preflight

This source candidate uses the public CoreMediaIO and AVFoundation APIs to
inspect the exact owner-selected wired capture source. It does not start a
capture, request permission, alter discovery settings, select a fallback
camera, pair a device, or authorize input.

A compatible discovery result is only a candidate for separate, consented
capture qualification. Device identity alone cannot establish foreground-app
identity, privacy, current geometry, verified frame freshness, or input
authority. No denied or unknown platform permission may be overridden.

The compiled native admission contract passed its six controlled fixture
cases. An attempt to run the actual device-inspection preflight was blocked
by the execution safety check. No physical capture capability or latency was
established. Do not reissue the blocked operation through another transport.

This helper is not installed, invoked by RDC's production worker, or exposed
as a remote tool.
