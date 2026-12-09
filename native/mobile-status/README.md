# Mobile status replies

This library renders a saved, read-only app presence or device reachability observation. The Swift and Java interfaces use the same Rust wording and decision logic as Connect Core. The build compiles the shared voice_status.rs directly so mobile clients can link this small library without the desktop transport. Build from the repository layout. The ABI uses only fixed-size values and keeps no caller memory.

## Host responsibilities

Use this library inside the trusted host. Resolve the exact target and capability, verify the current route and access, and look up the original in the host's own records. Keep the app identifier bound to the original for app queries. Only present an allowed result after the host has validated the current route and the observation together. Recheck after reconnect, suspension or an account change. Never treat provider input as an access decision or a verified observation.

Supply the current time and the original presentation deadline in milliseconds from the same monotonic clock. Equality expires the request. Preserve cancellation and the original deadline across retries. A missing record is unknown. A negative answer requires a verified negative observation. A confirmation response requires the normal on-screen flow. Do not speak empty text. Recheck cancellation and access immediately before playing any queued speech.

The interface renders text only. It opens no connection, creates no device grant, starts no microphone and launches no provider. The caller owns persistent recovery, routing, audio and any further consent.

## Gateway snapshots

For the separate read-only gateway screen, use `rdc_gateway_summary_v1` or Java `MobileStatus.gatewaySummary` only after validating the current gateway response. The gateway reports relay presence and the count of pending operations. Neither field proves that a particular worker is ready. This function takes no identifiers and grants no authority. Discard stale or cancelled replies before display or speech. Keep the original, bound status API for device-specific observations.

## Apple

Link RDCMobileStatus.xcframework and add apple/MobileStatus.swift to the app target. Import RDCMobileStatus, zero-initialize RdcStatusInput and populate the fields defined in include/rdc_mobile_status.h. Call renderMobileStatus and use its code and text. Keep apple/main.swift in the test executable only. The ARM64 framework contains separate macOS, device and simulator slices.

### Check an existing Apple package

Run the saved-status cases directly on an Apple Silicon Mac. The same Swift caller links against all three packaged Rust libraries. Only the macOS executable runs. This exercises the response code without creating or booting an iOS device, which can start expensive background services unrelated to the check.

```sh
bash checks/build.sh apple-check /path/to/RDCMobileStatus.xcframework
```

Use the matching source revision and Swift wrapper. Omit inputs for the synthetic pair or append two saved binding records in the hex format consumed by `apple/main.swift`. The command uses temporary output and needs neither a Cargo rebuild nor a Java environment. The normal `apple` build runs this same check on the new package and retains the linked iOS executables. Report host execution and mobile linking separately. Use physical devices for transport, lifecycle and assistant behavior.

## Android

Add mobile-status.aar as an Android library dependency. Kotlin and Java can call org.tocministries.rdc.MobileStatus.binding and MobileStatus.render. Pass exact 32-byte principal and target values, a 16-byte original and the requested kind. Use a separate binding from the saved observation. The archive includes consumer rules for the JNI entry point. Match the target ABI before installing. The minimum Android API is 24.

## Reproduce on the Apple Silicon build host

Use a fresh absolute CARGO_TARGET_DIR. Set JAVA_HOME to a recent JDK, ANDROID_HOME to the SDK and ANDROID_NDK_HOME to the NDK. The checks use Rust 1.89, Xcode, JDK 25, NDK 29, Android SDK 36 and build tools 36.0.0. Select the Rust targets for the builds you need. Run serially inside the existing admitted build lane.

```sh
cargo test --locked --offline --lib
cargo clippy --locked --offline --lib --tests -- -D warnings
bash checks/build.sh host
bash checks/build.sh apple
bash checks/build.sh android
bash checks/build.sh android-x86
bash checks/aar.sh arm64-v8a x86_64
```

For an ARM-only Android archive omit the x86 build and pass only arm64-v8a to aar.sh. Outputs go under $CARGO_TARGET_DIR/mobile-status. The host check runs synthetic Swift and JVM callers. The Apple and Android build commands cross-compile and package without starting simulators, installing applications or invoking voice providers. A successful host check or cross-build cannot establish target runtime support.
