# RDC TV status companion

This Java APK targets Android TV and Android-based Fire OS at API 26 or later. Its application ID is `org.tocministries.rdc.tv`, version code 1. It shares two Java helpers and the icon with the phone application. The phone build, installed identity and signing configuration remain separate.

Open **RDC TV** with the remote. Use Up, Down and Select to enter the trusted HTTPS gateway origin and a read-only mobile token with the TV keyboard. Choose **Check status**. The app requests one snapshot from the existing gateway over the device's network. It displays relay presence and pending operation count. Relay presence alone cannot establish device readiness.

Use **Clear screen** to erase the fields and discard the result. Leaving the screen also clears token input and discards the result. A request already sent can finish. No second check starts on that screen while one is pending. The app has no credential store, background polling, USB requirement, discovery, pairing, execution or installation controls. Use a trusted input method. Verify remote focus, keyboard entry, Back, clear during a request, relaunch, successful and failed HTTPS checks on each intended physical platform before claiming runtime support.

## Build the unsigned APK

Use the existing admitted build lane, JDK, Android SDK platform 36, Build Tools 36.0.0, Python 3 and zip. Set `JAVA_HOME`, `ANDROID_HOME` and a fresh absolute `OUT`. From the repository root run

```sh
bash native-mobile/android/tv/build.sh "$OUT"
```

The script checks alignment, both launchers, optional input features, the actual packaged activity descriptor and PNG resources. It writes `RDC-TV-1-unsigned.apk` and `tv-badging.txt`. Preserve the original unsigned bytes and their SHA-256. The output needs signing before installation.

## Owner-controlled signing and installer handoff

Follow the existing Android owner signing process. Confirm the established TV signing identity and trusted certificate digest independently. Preserve it for updates. If this is the first release, the owner selects the permanent identity. Phone build 5 provides precedent for local signing only. Its certificate does not authorize this package by itself. Never use a disposable installer fixture key for release.

Only the authorized signer runs the following on the approved signing host, using local prompts. Set `OWNER_TV_KEYSTORE` and `OWNER_TV_ALIAS` there. Keep any passwords out of commands, logs and source.

```sh
set -eu
BT="$ANDROID_HOME/build-tools/36.0.0"
UNSIGNED="$OUT/RDC-TV-1-unsigned.apk"
SIGNED="$OUT/RDC-TV-1.apk"
test ! -e "$SIGNED"
"$BT/apksigner" sign --ks "$OWNER_TV_KEYSTORE" --ks-key-alias "$OWNER_TV_ALIAS" \
  --min-sdk-version 26 --v2-signing-enabled true --v3-signing-enabled true \
  --out "$SIGNED" "$UNSIGNED"
"$BT/apksigner" verify --verbose --print-certs "$SIGNED"
"$BT/zipalign" -c 4 "$SIGNED"
shasum -a 256 "$UNSIGNED" "$SIGNED"
```

Compare the single signer against the approved pin. Preserve both hashes, signature schemes, version and channel. Pass the untouched signed APK to the existing selector's `android_apk_admission.verify_apk` with the signed artifact pin, trusted signer and SDK pins, actual target API and architecture, package above, `tv_activity="org.tocministries.rdc.tv.TvActivity"` and the applicable TV profile. Use separate evidence for any store-resigned delivery.

For Fire OS prefer the supported Amazon Appstore route. Direct signed APK delivery requires an authorized compatible device and its normal install confirmation. Vega OS needs its own package. Google Play bundle submission and older target systems require separate work. Metadata checks alone establish neither signed delivery nor installed acceptance.
