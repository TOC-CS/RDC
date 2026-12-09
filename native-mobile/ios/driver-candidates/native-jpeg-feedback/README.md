# Native JPEG feedback candidate

Default-off, source-qualified candidate for the exact prior private
WebDriverAgent 17.0.13 and Appium XCUITest 13.6.1 development source.
Apply native-jpeg-feedback.patch only after verifying every preimage in
source-manifest.json. The patch contains the Objective-C and TypeScript source
changes; compile the matching Appium package and native runner before use.

The stock native screenshot command converts captured data to PNG even when
Core ultimately needs compact JPEG feedback. This route instead requests
one original-resolution JPEG through the existing XCTest screenshot API.
It binds the operation to the exact native session, foreground bundle/PID,
primary display and request UUID, and returns bounded bytes with SHA-256.
Core continues its two full hierarchy/privacy checks, foreground and geometry
checks, complete decode, resize and metadata-stripping JPEG re-encode.

Owner profile opt-in is rdc:nativeJPEGFeedback=true on an explicitly scoped
iOS profile using loopback HTTP. The marker is consumed by Core. It applies
only to compact frames of the initial configured app. Full-resolution
screenshots, switched owner app profiles and default settings retain the
stock path. A refused or malformed optimized capture never triggers an
automatic alternate capture. Unknown JPEG orientation is refused.

## Qualification

- First seven Core contract cases reproduced the absent feature, then passed.
- Appium bridge: eight boundary fixture tests against transpiled source.
  fixture-errors.mjs supplies only the error-class dependency; this is not
  a running Appium service or a complete Appium package typecheck.
- Native iPhoneOS runner: unsigned build-for-testing succeeded under Xcode
  27.2. No signed driver installation, device changes, input or gameplay.
- Host synthetic encoding benchmark: 30 matched samples per variant at
  each of two sizes. Both variants produced identical final compact JPEGs.

| Synthetic size | Prior encoding p50 | New encoding p50 | Wire reduction |
| --- | ---: | ---: | ---: |
| 1080 x 810 | 189.322 ms | 25.727 ms | 84.95% |
| 2532 x 1170 | 587.590 ms | 56.761 ms | 87.90% |

The benchmark models only elimination of the redundant JPEG-to-PNG stage
with Pillow, not actual native capture cost. The added native scope checks,
physical screen orientation, real driver transport, device latency and
continuous verified feedback have not been qualified. The current live RDC
mobile profile inventory is empty. Prior driver and device installations are
preserved. Do not activate the candidate from these synthetic measurements.
No gameplay data or private device identifiers are included in this patch.
