# Native macOS component metadata preflight

This read-only installer check reviews a separately pinned, thin 64-bit
Mach-O native executable. It does not run, install, sign or select the
component. Supply the artifact SHA-256, intended architecture and
maximum permissible deployment version from independent reviewed evidence.

```sh
rdc-platform-selector --review-native-macos /absolute/path/to/component \
  INDEPENDENTLY_REVIEWED_SHA256 arm64 11.0.0
```

Use `x86_64` for a generic thin Intel executable. Universal/fat binaries,
ARM64e, x86_64h, non-macOS binaries, unknown load-command kinds and components
requiring non-system library paths need separate packaging review. A stated
minimum macOS version is a binary metadata observation, not proof of runtime
compatibility with that operating system. The SDK version is not the minimum.

The review binds the bytes to the supplied pin, bounds the file and
load-command table, checks the exact generic CPU and executable format,
checks the macOS deployment version and SDK relationship, identifies the
system dynamic loader and named dependencies, rejects unexpected path
forms, and bounds recognized segment and link-edit ranges. It reports
whether a code-signature blob is present, not whether the signature is
valid, trusted, or belongs to an approved publisher.

The parser deliberately reviews a limited command vocabulary and is not
a complete Mach-O validator, loader, signature verifier, dependency
resolver, or code security audit. The system-path check is not a complete
library allowlist. It reads a static local owner-controlled file; the
independently reviewed digest is its identity boundary, not a guarantee of
later filesystem use. Separate installer role binding, publisher trust,
native execution, dependency and OS compatibility, lifecycle qualification,
and Session 1 release approval remain mandatory. All review authority
flags remain false.

The reference ARM64 peer qualification executable from S1's 09a293a
packet was inspected without execution: exact SHA-256
904ef1ec0667e7c7644ef65b3e89c2c108440c572bf7aa8c9ce118a7646bf964,
2,183,568 bytes, thin ARM64, minimum macOS 11.0, SDK 27.2, system
libSystem and libiconv dependencies, ad hoc signature observed separately
with the native codesign tool. The identical pinned binary was rejected
for x86_64 and for a 10.15.0 deployment ceiling. It remains a diagnostic
fixture, not a distributable native transport component. The sealed Intel
peer QA receipt is separate evidence; native Intel binary metadata has not
been independently inspected by this installer gate. No production
installer or additional OS support claim follows from this review.
