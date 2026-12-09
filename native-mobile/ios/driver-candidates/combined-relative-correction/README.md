# Combined native relative-motion correction

The previous combined JPEG/single-frame candidate was built from the
stable-record geometry source before the independently qualified native
relative-motion correction. A physical two-contact fixture trial reproduced
the resulting landscape direction regression even with the single-frame
optimization disabled. Both contacts began at the expected locations,
overlapped for 267 ms, and were released without cancellation, but the
moving endpoints were incorrect. The comparison was stopped at the first
incorrect result; there is no speedup claim from that experiment.

The exact previously approved native relative-motion patch applies cleanly
to the previous combined source. It preserves the native coordinate basis
for nonzero relative offsets by letting XCTest resolve each moving waypoint.
Only stationary waypoints and non-moving items reuse the predecessor's
resolved point. This preserves the per-contact native identity, geometry,
snapshot and pre-submission checks. The new single-frame sampling option
remains separate and defaults off. No change permits restricted playback,
unverified screen capture or a fallback after a refused operation.

Apply combined-relative-correction.patch only to the exact preimage pinned
in source-manifest.json. combined-source-manifest.json records all 13
composed source identities, including the previous combined hash of the
corrected synthesizer. Do not rebuild a candidate from an earlier geometry
base without this relative-motion correction.

Source verification:

    python3 tests/native_relative_point_check.py /path/to/candidate/wda
    python3 tests/native_single_frame_sample_check.py /path/to/candidate/wda

The first test compiles the actual native screenPoint method against
controlled native-coordinate boundary objects, including rotated bases,
nonzero movement, stationary points and nonfinite refusal. The uncorrected
combined source failed 7 of 12 assertions. The corrected source passed all
12, and all 32 existing single-frame assertions passed. These are source
semantics, not physical endpoints or a measured latency improvement.

The earlier startup attempt also exposed insufficient readiness diagnostics.
Its original package restoration was independently verified and retained in
the private campaign receipt. A second private harness uses the previously
verified explicit signed-runner installation procedure, records owned
service logs, polls actual readiness under a bounded deadline, and verifies
restoration even when candidate session creation never started. That
procedure successfully reached the fixture and reproduced the geometry
defect. The original companion and runner were restored and their runtime
was verified again; temporary control ports were closed.

The native JPEG extension remains disabled during geometry qualification.
No attempt was made to circumvent the prior blocked USB-capture preflight.
The physical and hosted 300 ms full-loop requirements remain unqualified.

The composed iPhoneOS signed build-for-testing completed in 139.31 seconds using the existing development signing configuration. Its code signature, bundle identity and all 13 source-manifest entries were verified. The corrected artifact is staged but has not been installed; its physical endpoint correctness and latency remain to be measured.

## Physical qualification follow-up

The exact signed corrected candidate was tested with the dedicated instrumented
iPad companion and stock guarded capture. Six matched two-contact movement
trials passed, including both endpoints, overlapping duration, path length,
and simultaneous starts and releases. No contacts were cancelled. The
native relative-coordinate correction is physically verified within this
fixture scope. Only the single-frame sample option differed between groups.

| Median latency (ms) | Single-frame option off | Single-frame option on |
| --- | ---: | ---: |
| Origin-frame processing | 652.413 | 306.816 |
| Record construction | 1500.692 | 1238.036 |
| Native dispatch | 2065.63 | 1807.91 |
| Action-to-observation | 4227.131 | 4578.928 |

Three samples per variant establish preliminary physical correctness and
native phase attribution, not release performance. The total observation
cycle regressed despite lower native dispatch time. Do not enable the
single-frame option by default. Keep the relative-motion correction in any
subsequent candidate. The original companion and driver were restored,
their runtime verified, and all owned services closed.

The physical ledger sums thirteen measured driver calls for each action.
Time outside those calls was variable (median 306.741 ms off, 749.128 ms
on); that interval includes qualification accounting and host processing.
It cannot be attributed entirely to any one component. The 300 ms full
control-cycle target, production deployment, and continuous visual
feedback remain unqualified. The USB capture restriction was not bypassed.
