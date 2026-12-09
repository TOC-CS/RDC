# Single fresh native-frame sample candidate

Private, default-off WebDriverAgent 17.0.13 candidate. This is based on the
previous independently guarded stable-record geometry source, not on the
stock WDA release or the rejected shared-anchor experiment.

The original native trace measured approximately 1,477 ms of record
construction, including 634 ms of origin-frame work and 612 ms of dynamic
screen-point work. The category implementation of wdFrame calls self.frame
and converts that value with CGRectIntegral, including its existing broken
rectangle treatment. The bounded stable record had already read the same
native frame immediately before calling the coordinate helper.

Extract the exact conversion into a shared pure function, and derive the
reported frame from the current contact's own fresh native frame sample.
Use that same conversion for the independently fresh final validation.
Do not cache frames across contacts, records or sessions. Preserve native
coordinate resolution, element existence, snapshot UID, snapshot geometry,
display, screen bounds, orientation and native input submission checks.

The rdcSingleFrameSampleEnabled setting defaults to false and accepts only
a boolean. It is captured for a single stable record and checked again
before submission. It has no effect on ordinary or unsupported action
shapes. Native/reported/snapshot frame representations remain separately
validated. Original driver source is preserved. Do not automatically
activate this candidate.

## New qualification

The source-extraction harness compiled and executed the actual native
methods against controlled boundary objects. The unmodified source failed
four new assertions as expected; the candidate passed all 32 assertions.
For two contacts and final validation, native frame reads fell from six to
three while snapshot reads remained three and existence checks remained
two. Both normalized coordinates exactly matched the original calculations,
including a fractional frame with a distinct snapshot geometry. Tests also
cover changed second-contact geometry, replaced snapshot UID, changed final
geometry, settings changes, native exceptions and nonfinite geometry.

This is an operation-count result, not a physical latency percentage.
Independent unsigned iPhoneOS build-for-testing completed successfully
with Xcode 27.2. No device installation or live input was performed.

The earlier native JPEG capture candidate shares an identical screenshot
source preimage. The two source patches can be composed without modifying
the original geometry or JPEG stages. The combined manifest identifies the
exact 13 files. The combined iPhoneOS unsigned build-for-testing also
completed successfully. Its 32 new geometry assertions passed, as did the
eight bridge boundary tests using the actual restored Appium dependency.
Neither unsigned build establishes physical driver or end-to-end speed.

The earlier Appium 4.0.1 runtime was restored offline into private QA using
its original integrity-bearing lockfile and without executing package
lifecycle scripts. The eight bridge tests passed again with the actual
Appium error dependency, replacing the earlier synthetic dependency stub.
The tests still use controlled driver boundary objects. The runtime has
not been connected to a physical device.

Physical dispatch latency, continuous multitouch, verified feedback rate
and complete app-navigation acceptance remain open. Keep prior failed
trials and rollback packages intact. Do not reuse rejected shared geometry
or restricted playback paths.
