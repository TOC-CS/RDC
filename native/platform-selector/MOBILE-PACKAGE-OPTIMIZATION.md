# Mobile device installation and package optimization

Mandatory installer scope for FC-6 and the unified RDC/EQUIP package family.
Preserve existing mobile-owner identities and permissions; wait for the exact
accepted mobile runtime revision for release packaging. No complete catalogue
download, no duplicate gateway, no production signing or physical device
deployment from a fixture receipt.

## Per-platform delivery

| Target | Package and optimization | Required native acceptance |
|---|---|---|
| iPhone / iPad | Signed device IPA using actual bundle OS/family metadata; retain exact code, entitlements, provisioning; app thinning via platform-supported distribution where applicable; compare ZIP size and pack/verify time | Independent code-sign checks, physical iPhone 11 and engineering iPad; accepted Core, onboarding, permission, upgrade/recovery/uninstall and cold/warm measurements |
| Android phones/tablets | Signed target-ABI APK for direct delivery; AAB for managed store split generation; never rezip an already signed APK/AAB | Actual SDK verification, OS/API and ABI admission, physical/emulator evidence separately; compare package bytes, install and launch times, installed footprint |
| Additional supported mobile/embedded | OS-supported native, companion, or adapter-specific distribution; no unsupported packages | Exact capability, signing, OS and hardware/simulator evidence, explicit gaps |

The actual app metadata and native SDK decide minimum OS and architecture;
a planned catalogue entry never overrides an actual binary requirement.
For direct Android delivery, a multiple-ABI APK must be rebuilt upstream
for the selected target before signing, not stripped after signing. AABs
remain opaque signed store inputs, never direct-install APKs. ABI-independent
packages can be reused when native SDK and OS admission pass. Do not assume
archive structure or SHA-256 alone proves a publisher identity or signature.

## Implemented transport gate

`mobile_package_transport.py` checks a reviewed Apple file inventory,
exact hashes, file modes, bounded ZIP contents, safe member paths and
case aliases, and a new private restore root. It refuses symlinks and
special files in this initial development profile. Independent native
code-sign verification of both input and restored app is required. Device
compatibility uses the actual app Info.plist and rejects simulator-only
builds, wrong device family and too-old OS. Android APK/AAB checks inspect
the original pinned bytes, structural format and native ABI; they neither
repackage nor claim signature verification. Android native signing/OS
admission remains a separate gate.

Actual private iOS/iPadOS M26 diagnostic runner, not RDC Mobile release:
20 pinned files, 3,271,847 expanded bytes, 34 archive entries including
directories, iPhone/iPad metadata and minimum iOS 17.0. Compared stored
and levels 1/6/9, three samples each. Selected level 6 (within 1% of
smallest measured archive): 1,237,800 bytes vs stored 3,280,659 bytes,
62.27% smaller; level 9 only 3,324 bytes smaller with greater measured
packing time. Native source and restored signatures, nested runner
entitlements, exact provisioning profile and byte/mode inventory passed.
The archive is private developer QA; never publish it or claim physical
install. Host-only provenance xattrs were not transported, and strict
code-sign checks passed. Android SDK tools and existing JDK 25 available
via explicit JAVA_HOME. No accepted Android product package or native
device qualification is implied by synthetic transport tests.

For every supported mobile release record exact source revision,
target-specific compressed bytes, installed logical and allocated bytes,
cold/standard/ready startup, install/update/uninstall times, actual OS
approval delays, rollback/recovery and original-ID evidence, memory/CPU,
battery/thermal and transport overhead where measurable. Optimize against
matched baselines; never trade correctness or trust for size. Preserve
mandatory FC-6 device matrix and physical test ownership.


## Native ELF load alignment

The APK SDK admission now examines each packaged lib/<abi>/*.so after
signature and target metadata verification, in addition to zipalign.
The reviewed Android profile rejects wrong ELF machine/class, unsupported
byte order, malformed/truncated program-header tables or LOAD extents,
and insufficient or incongruent LOAD alignment. Its static policy requires
at least 16 KiB for arm64-v8a/x86_64 and 4 KiB for armeabi-v7a/x86.
These checks do not prove full runtime page-size or GNU_RELRO compatibility.
A package without native libraries is explicitly not applicable, not
native-compatible. The existing ZIP alignment and independent signature
checks remain mandatory. AAB/Play-generated splits and actual native
runtime execution must be qualified separately.

Actual retained NDK r29 libc++_shared.so for all four ABIs passed the
static checks and agreed with llvm-objdump LOAD alignment. In-memory
ZIP library fixtures exercised inventory inspection, not signed APK
installation. The existing signed Java TV QA APK passed updated SDK
admission. No new native product build, device install or download.

Official reference: https://developer.android.com/guide/practices/page-sizes


## Native extraction policy

The pinned Android SDK admission checks the actual binary manifest's
application extractNativeLibs declaration against the exact native member
inventory. Compressed libraries with explicit false are refused. Explicit
true permits an extraction candidate, while explicit false with stored
libraries permits a direct-mapping candidate subject to existing ELF and
ZIP alignment checks. Missing declarations are held by RDC's conservative
review policy, not asserted to be Android installation failures. The
logical potential extracted-library bytes are an estimate, not measured
installed footprint. No native libraries yields not applicable.

All five earlier signed native TV QA variants were reverified and held
because their manifests omit the explicit declaration. No historical
package bytes were changed. Three explicit-policy signed QA variants have
a prepared harness; actual builds are deferred by active Core compilation.
Runtime extraction, mmap, device install, AAB split delivery and actual
startup/footprint qualification remain separate. Do not choose compressed
libraries as the production default solely from download-size savings.

Official references: https://developer.android.com/guide/topics/manifest/application-element
and https://developer.android.com/guide/practices/page-sizes


## Device-selected Android App Bundle delivery

The base-module selected APK-set gate checks the independently pinned .apks
archive, exact split names, one base master, one target ABI split, exact DEX
and native hashes, stored native ELF libraries and aggregate expansion bounds.
Universal APKs, feature modules, foreign ABI splits, duplicate/missing payloads
and malformed archive members are refused. This initial scope supports
native base-only packages; future feature modules need their own review.
TOC protobuf semantics, SDK signatures, package metadata, ZIP alignment,
trusted publisher identity, device execution and store acceptance are distinct
gates. The .aab submission package is never a direct-install payload.

The private QA toolchain uses official bundletool 1.18.3 with its GitHub
published digest, exact existing SDK and NDK fixture bytes, and a prepared
device-specific split qualification harness. No public release or actual
installation. See https://developer.android.com/tools/bundletool and
https://developer.android.com/guide/practices/page-sizes.
