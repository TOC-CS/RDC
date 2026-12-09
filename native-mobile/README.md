# RDC native mobile companions (development source)

**Android downloads.** Choose a [signed build 5 release candidate](installers/android-build-5/README.md). The earlier development downloads below use a different signing certificate.

Native iOS SwiftUI and Android Java source for the independent RDC status
companion. These implement the same least-privilege gateway API as the
installable web companion, not mobile OS automation or a full-control client.

Both apps accept an owner-entered HTTPS origin and read-only status token,
use the platform's standard certificate trust, reject redirects, bound
response sizes, and avoid persisting tokens. No third-party tracking or
account login is required. Clear the session to discard entered state.
The app does not accept a device key or execute MCP commands. No ChatGPT,
Sites, Cloudflare, or hosted maintainer relay is required.

## Integrated status builds

The gateway reports whether any relay is connected and how many operations are pending. A connected relay alone cannot confirm worker readiness. The Xcode app and the Android build with an AAR use the same Rust formatter. The standalone SDK and Java builds use the same wording without the Rust dependency.

Start with [the included mobile status source](../native/mobile-status/). Follow its `native/mobile-status/README.md` to build the Apple XCFramework and two-ABI Android AAR. Set `STATUS` to the absolute directory containing these outputs. From this native-mobile directory in a fresh checkout, stage the Apple framework before regenerating the project.

```sh
mkdir -p ios/generated
cp -R "$STATUS/RDCMobileStatus.xcframework" ios/generated/
(cd ios && xcodegen generate --spec project.yml)
bash ios/build-xcode.sh unsigned
bash android/build.sh build-integrated "$STATUS/mobile-status.aar"
```

Keep the generated framework outside source control. Use a fresh staging directory when changing versions. The second Android argument selects the packaged ARM64 and x86_64 libraries. Omitting it keeps the standalone Java build. Both outputs are unsigned.

On Apple, **Check connection** displays the response. **Check and speak result** requests a new check and speaks only its successful summary. Leaving the screen, losing foreground activity or selecting **Stop and clear session** cancels pending delivery and requests speech stop. No microphone or voice account is needed. The existing version shortcut remains separate.

## Install a companion

Use the [Android build 5 downloads](installers/android-build-5/README.md) or build Apple targets from source with a current profile for your devices. The mobile apps provide status and selected local companion functions. Install a desktop worker separately. Native automation needs an authorized device adapter. The web companion is a separate option.

## Android

Prerequisites: JDK, Android SDK Platform 36, Build Tools 36.0.0. An owner
must review and accept the relevant SDK licenses before package installation.
The build script does not accept licenses, download dependencies, generate
signing secrets or install on a device.

Set JAVA_HOME and ANDROID_HOME for the approved SDK and run
./android/build.sh. The resulting aligned APK is unsigned.
Sign it with Android's apksigner using an owner-held development or release
key, verify its signature, and install only on the explicitly authorized
device. No keys or credentials belong in this repository. This project uses
JDK/Android SDK commands directly and does not require Gradle or Android Studio.

For the included development APK, inspect the adjacent SHA-256 manifest,
then use the owner-selected USB debugging serial:

```sh
adb -s "$RDC_ANDROID_SERIAL" install installers/android-build-5/RDC-Mobile-Android-5.apk
```

Set `RDC_ANDROID_SERIAL` locally to the intended authorized device. This is
an installation command for owner-authorized use, not a completed hardware
test. It deliberately omits replacement/reset/uninstall flags. If RDC is
already installed or its signing key differs, inspect the existing app and
obtain an explicit upgrade decision; never uninstall to bypass that conflict.

## iOS: standalone command-line packaging

The owner has authorized Xcode for packaging and native test-driver setup,
while retaining independent RDC runtime operation. The standalone packaging
helper remains an optional route using an explicit standalone Swift compiler
and a separately supplied, legitimately obtained iPhoneOS device SDK.
It rejects paths inside Xcode.app and does not download SDKs or accept
licenses. The Xcode project specification is also supported for packaging.

Inspect current readiness without an SDK or credentials:

    python3 ios/standalone.py doctor

With a compatible owner-supplied SDK:

    python3 ios/standalone.py doctor --sdk /OWNER/SDK/iPhoneOS.sdk
    python3 ios/standalone.py build --sdk /OWNER/SDK/iPhoneOS.sdk --out ios/build/RDCMobile-unsigned.app

The build step produces an unsigned app bundle only. To sign a physical-device
development package, obtain a valid Apple-issued development certificate and
an explicit RDC provisioning profile covering the exact selected phone. The
certificate and its private key must already be present in the owner's local
keychain. Do not revoke other certificates, export private keys, use ad hoc
signatures, disable ATS, or override certificate validation.

    python3 ios/standalone.py sign --app ios/build/RDCMobile-unsigned.app --profile /OWNER/PRIVATE/RDC.mobileprovision --device OWNER_DEVICE_ID --identity OWNER_CERTIFICATE_SHA1 --out ios/build/RDCMobile.ipa

Use local private variables for the owner device and signing identity values,
not shared logs. This verifies the profile's expiry, iOS platform, explicit
bundle entitlement, registered device and authorized certificate, then signs
a temporary copy, checks minimal entitlements and strict local signature
verification, and creates a fresh IPA. Apple's device installation service
remains the authority for signing and provisioning. The helper never installs
an application. A compatible SDK/toolchain and Apple signing prerequisites
are still required. The November 23 Xcode route produced a signed development
app and IPA, installed it on the owner-selected iPhone and, after owner
developer-profile trust, independently verified successful launch and its
running process. See [the dated evidence](../docs/releases/RDC-MOBILE-INSTALL-20261123.md).
The direct USB developer-service path is separate and does not require Xcode.

For the optional owner-approved Xcode route, install the compatible official
Apple release, review and accept the first-launch license, finish the required
platform setup, and sign into Xcode with the owner's development account.
Run ios/build-xcode.sh unsigned to compile without signing. The signed mode
requires the exact owner-selected development team and iPhone in local
environment variables RDC_APPLE_TEAM and RDC_IOS_DEVICE. It does not install
the application or accept agreements. Provisioning updates are disabled by default.
After owner authorization, set RDC_ALLOW_PROVISIONING=1 to let Xcode manage
the development profile and register only the explicitly selected device.
The helper requires the existing signed-in Apple account and never exports
private keys or revokes certificates.

If Xcode shows a certificate but security find-identity reports zero valid
code-signing identities, compare matching identities with valid identities
before creating another certificate. A missing Apple intermediate can cause
this discrepancy. Obtain only the matching intermediate from
https://www.apple.com/certificateauthority/, verify its chain, and install
it with normal Keychain trust; do not override trust or revoke the identity.

The Xcode signed mode produces
`OUT/DerivedData-signed/Build/Products/Debug-iphoneos/RDCMobile.app`;
it does not create an IPA or install it. With the exact selected device in
`RDC_IOS_DEVICE` and signed app path in `RDC_IOS_APP`, an authorized owner can
install and launch through Xcode's command-line device service:

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcrun devicectl device install app --device "$RDC_IOS_DEVICE" "$RDC_IOS_APP"
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer xcrun devicectl device process launch --device "$RDC_IOS_DEVICE" org.tocministries.rdc.mobile
```

Check the installation result, owner trust, launch result and an independent
exact-bundle process readback separately. Do not automatically repeat an
uncertain install/launch. For an IPA, the standalone signing helper above
requires an unsigned input `.app`; do not pass the signed Xcode output to it.

Physical iOS installation may still require the owner to trust the developer
profile in Settings > General > VPN & Device Management. An installed bundle
is not evidence of a successful launch. Preserve the launch result and verify
the running process independently. Personal Team development profiles expire;
inspect the actual embedded profile expiration before reuse.

The independent gateway /mobile/ PWA remains the lower-friction installation
option on either platform. Physical device acceptance, full native UI control,
signed distribution and production release gates remain separate.

## Local terminal preview

The development preview adds a private on-device workspace and fixed commands
(help, pwd, ls, mkdir, write, cat, sha256, echo). The gateway status credential
remains read-only. The companion does not become a system-wide automation
service or unrestricted OS shell. Its output identifies device-local
execution. See [the command engine guide](../docs/MOBILE-COMMAND-ENGINE.md).
The earlier installer inventory and hardware evidence describe previous
builds. Use the new versioned manifest when selecting a preview package.
