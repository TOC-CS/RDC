# TV and streaming-device package delivery

Installer-only scope. FC-6 and FC-7 retain discovery, communications, control,
voice and device execution ownership. This contract extends the existing
download selector and existing device catalogue; no second catalogue, gateway,
public endpoint, store submission or production installation authority.

## Required package routes

| Platform | Build/submission format | Shortest supported consumer delivery |
|---|---|---|
| Fire OS Fire TV / Firestick | Target-specific signed APK (Amazon also accepts AAB submissions) | Amazon Appstore first; one direct signed APK only when model/firmware policy explicitly permits the source and owner approves |
| Android TV / Google TV / Shield | AAB for Google Play; independently signed APK for a separately approved legacy/direct target | Official Play listing with device-specific generated splits; supported legacy/direct APK through one verified HTTPS download or permitted Downloader |
| Vega OS Fire TV | VPKG, separate from APK | Amazon Appstore release track; development tooling is a separate gated test path |
| Samsung Tizen TV | WGT under current companion profile | Samsung Apps TV certification/store; do not treat WGT as USB or Downloader install |
| LG webOS TV | IPK | LG store route after vendor approval; separate approved Developer Mode testing |
| Apple TV | Signed tvOS application | Apple App Store; TestFlight or registered-device development distribution separately approved |
| Roku | Vendor-packaged .pkg, prospective research only | Keep current restricted profiles held; public Streaming Store certification and approved beta route only if product capability is established |
| Adapter-only TV profiles | Existing signed adapter bundle on a qualified controller host | No native TV app required under that specific route |

For TV builds, remove tests, debug assets and unused features before signing.
Keep exact runtime/feature closure, native ABIs, accessibility/TV assets,
licenses and required signatures. Google Play TV submissions require AAB,
32/64-bit compatibility and applicable 16 KB page-size requirements. Never
unpack/recompress a signed APK/AAB to change its ABI. Build target variants
upstream and sign each using the established approved identity.

## Simplified direct delivery, where explicitly supported

One trusted, versioned, immutable target-specific HTTPS artifact and concise
metadata for its package identity, supported OS/ABI/model, exact byte size,
SHA-256 and independently trusted signing identity. A short link, QR or
Downloader code may resolve to that exact approved artifact after the public
release feed is reviewed; no archive-of-catalogue and no extra desktop runtime
on the TV. Do not hardcode an unverified Downloader provider, publish a
private QA artifact, enable developer mode, disable protections, or bypass a
store rejection. The installer never sets a permission or performs device
navigation. Store-only devices use an approved listing, not a fake APK link.
All available flags and URLs remain held until actual accepted package,
native qualification, vendor acceptance where applicable and release approval.

## Qualification

The package selector adds TV delivery metadata only for the 19 existing TV
profiles. Preserve all existing route restrictions: 7 companion plans,
6 adapter-only, 4 developer-test-only, 2 restricted. No new capability claim.
Future physical/native test receipts must include package bytes, installed
footprint, supported firmware/architecture, signing and accepted Core,
install/update/uninstall times, rollback and recovery, and actual user approval
steps. No target-specific package may be labeled installable from this plan.

Official vendor references reviewed 2026-12-07:
- https://developer.amazon.com/docs/app-submission/publish-app-login-and-add-app
- https://developer.amazon.com/docs/fire-tv/installing-and-running-your-app
- https://developer.amazon.com/docs/vega/latest/developer-mode
- https://developer.android.com/develop/adaptive-apps/quality-guidelines/tv-app-quality
- https://developer.samsung.com/smarttv/develop/faq/application-installation.html
- https://developer.samsung.com/tv-seller-office/guides/applications/tv-app-publication-process.html
- https://webostv.developer.lge.com/develop/tools/cli-dev-guide
- https://developer.apple.com/help/app-store-connect/get-started/app-store-connect-workflow/
- https://developer.roku.com/dev/docs/channel-publishing-guide


## Actual SDK package-only QA

The initial Fire OS and Android TV package-metadata gate is implemented in
`android_tv_package_admission.py` and wired into the existing pinned-APK SDK
review. It accepts only the three established Android-based TV companion
profiles, a reviewed launcher identity, explicit optional touchscreen/faketouch
features, declared Leanback support, an application version code, and actual
PNG icon/banner assets. The initial profile checks a 320 x 180 banner and
one reviewed launcher activity; other asset formats and multi-activity
packages require further review. The existing exact signature, ABI and
target API gates remain authoritative.

Two privately signed, ABI-independent TV QA packages built using retained
Android SDK 36.0.0 and JDK 25, with equivalent non-signature ZIP member
contents. Both measured 12,869 bytes. Before signing, DEFLATE reduced the
1,192-byte DEX member to 721 bytes, but alignment/signature overhead
eliminated any final package size reduction in this fixture. Do not extrapolate
the result to the actual Core or treat a recompressed signed APK as valid.
Six actual SDK reviews passed across the three TV profiles at APIs 26, 28
and 36; four wrong-signer/launcher/API/platform cases refused. The APKs use
a private ephemeral QA certificate and test-only package identity, not the
RDC product identity. No native TV execution or store submission is claimed.
No native library is included, so this test does not establish actual
native-code page-size compatibility. The Google Play AAB, target-specific
native libraries, physical/emulator runs, vendor acceptance, and final product
release remain separately gated.

Official package metadata references:
- https://developer.android.com/training/tv/get-started/create
- https://developer.amazon.com/docs/app-submission/device-filtering-and-compatibility
- https://developer.amazon.com/docs/fire-tv/differences-from-android-tv-development


## Installer delivery decision engine

The Python handoff helper reads the existing DEV-03 catalogue, covering all
19 exact profile IDs. It preserves adapter-only, developer-test-only and
restricted dispositions. Only fire-os-companion and android-tv-legacy-companion
may produce a direct APK handoff. Google Play TV remains store-only; Vega,
Samsung, LG and Apple TV companion plans use their designated stores. Roku
research/restricted profiles expose no consumer installation route. Developer
testing requires an existing explicit developer-test profile.

The direct handoff checks the exact target model, OS and ABI, canonical HTTPS
APK URL, package identity/version, byte count, artifact and signer digests,
and a separately supplied pin of the canonical reviewed release manifest.
It also requires explicit observed platform permission and owner approval.
These inputs must originate in an independently authorized review workflow;
this pure helper validates consistency, not authenticity of caller claims.
No production release availability, download or install authority is asserted.
Actual trusted release provenance, package signature verification, redirect
and final artifact verification, and permission observation remain mandatory
at the delivery boundary. No live release URL or short code is supplied.


## Tizen and Vega package-input staging

The vendor_tv_stage.py gates inspect independently pinned, regular source
file bytes. Tizen checks a narrow permission-free TV widget profile,
application and package identity, version, local entrypoint and icon.
No unsigned or synthetic widget is promoted to a signed WGT. Samsung
vendor SDK and certificate-profile signing remain required. The Vega gate
checks package identity and strict staging paths; it refuses libraries
that VPT would silently filter, ambiguous library flattening, debug
artifacts and source maps. This does not validate Vega manifest schema,
ABI, executable functionality, or build a VPKG.

The actual private source handoff archives are explicitly named
SOURCE-ONLY-NOT-INSTALLABLE. Vega's vendor VPT must validate a complete
SDK-built manifest and payload with strict ABI checks. The staging
fixtures are not product applications and contain no device APIs.

Official references:
https://developer.samsung.com/smarttv/develop/getting-started/using-sdk/command-line-interface.html
https://developer.samsung.com/smarttv/develop/guides/fundamentals/configuring-tv-applications.html
https://developer.amazon.com/docs/vega/2.0/vpt
https://developer.amazon.com/docs/vega/latest/install-vega-sdk

## Independent webOS IPK QA structure admission

webos_ipk_admission.py independently reviews the retained development IPK
against exact archive and seven payload member pins, bounded ar/gzip/tar
structure, exact app/package identity, local entry and icon declarations,
empty requiredACG, and control-file-only metadata. No extraction or
execution. No alternate payload, control script, duplicate, special
permission bits, unsupported member type or unexpected file is admitted.
The existing vendor package uses group/world-writable archive modes on
nine entries including six directories. These are explicitly reported;
installed ownership and modes remain unverified, and production release
requires a native permission review. This fixture-specific validator does
not establish publisher trust, store acceptance or installation authority.

## Fire OS native packaging-only qualification

A separate ABI-independent Fire OS development QA APK was built with the
existing Android SDK 36 and a disposable QA certificate. Manifest minimum
API 22, target API 36, ordinary and leanback launchers, optional touchscreen,
no declared permissions or Google services, no native libraries. Independent
SDK signature, metadata and alignment admission passed at APIs 25, 28, 29,
30, 31, 32, 33, 34, 35 and 36. API 22 SDK JAR signature verification passed
but existing RDC modern signature policy held admission. No signature
policy exception, physical Fire TV execution, Appstore acceptance,
publisher trust, direct download approval or production install claim.
The earlier central selected QA inventory is unchanged; adding the Fire OS
route requires a separately pinned selected manifest and delivery review.
Amazon platform references:
https://developer.amazon.com/docs/fire-tv/fire-os-overview
https://developer.amazon.com/docs/fire-tv/fire-os-16
https://developer.amazon.com/docs/app-submission/device-filtering-and-compatibility

## Vendor package admission prerequisites

The narrow WGT structural reviewer checks the exact unsigned source closure
plus the two expected XML signature envelopes. It does not authenticate
XML signatures or certificates; genuine vendor signing and independent
signature verification remain mandatory. Actual retained unsigned source
is rejected by this WGT gate. Vega source preflight reports missing
schema-version, os.version, components and runtime payload before vendor
validation. The old source archive remains unchanged and source-only.
Vega SDK 2.0 requires OS version range and components. Use official SDK
generation and strict VPT validation; do not substitute fabricated binaries.
Apple Silicon iMac has Node 24, Rosetta receipt and sufficient space.
Eight listed Homebrew formulae and both SDKs were absent at intake.
No automatic license acceptance, credential creation or SDK installation.
References:
https://developer.samsung.com/tv-seller-office/checklists-for-distribution/launch-checklist.html
https://developer.amazon.com/docs/vega/2.0/app-manifest
https://developer.amazon.com/docs/vega/2.0/vpt
https://developer.amazon.com/docs/vega/latest/install-vega-sdk

### Unsigned Vega native-build evidence

The private readiness inventory optionally accepts a separately pinned
`vega_build` receipt for the official ARM64 vendor-template build. It requires
strict vendor validation and both JavaScript and Hermes bundle entries. This
records QA build availability separately from source-only staging; no download
route, publisher trust, device installation or production release is granted.
The actual RDC runtime and supported signing and physical qualification remain
required before release eligibility.

### Unsigned Samsung native web-build evidence

The same private readiness inventory optionally accepts a pinned `tizen_build`
receipt for the exact five-file Samsung TV QA web-build closure. Source and
build bytes must match the independently reviewed file pins. Successful
web compilation remains separate from a signed WGT, device installation,
publisher verification and release authorization. Existing source and Vega
evidence remains independent and unchanged.

### Exact legacy Android TV API 26 QA handoff

The retained 12,869-byte compact TV fixture is selectable only for the
observed ARM64 API 26 legacy-TV QA route. Its independent SDK receipt
requires matching bytes, modern QA signature, alignment, TV launcher
metadata and exact API/ABI. The Play companion remains store-only; no
nearest-API fallback or physical installation approval is implied.

### Android mobile development package handoff

The separate 12,705-byte mobile lab APK is selectable for its three
observed SDK review pairs only: ARM64 API 26, ARMv7 API 28 and x86-64
API 36. Each route references identical APK bytes and an exact selected
manifest. The absence of release-version metadata is preserved as a
development-only constraint. No physical runtime, release, Play Store
or unreviewed API/ABI compatibility is claimed.
