#!/bin/bash
# Package only the ABIs explicitly selected for this build.
set -euo pipefail
cd "$(dirname "$0")/.."
: "${JAVA_HOME:?}" "${ANDROID_HOME:?}" "${ANDROID_NDK_HOME:?}" "${CARGO_TARGET_DIR:?}"
out="$CARGO_TARGET_DIR/mobile-status"
bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin"
sdk="$ANDROID_HOME/platforms/android-36/android.jar"
mkdir -p "$out"
stage=$(mktemp -d "$out/aar.XXXXXXXX")
mkdir -p "$stage/classes" "$stage/archive/jni" "$stage/dex"
"$JAVA_HOME/bin/javac" --release 8 -d "$stage/classes" android/MobileStatus.java
"$JAVA_HOME/bin/jar" cf "$stage/archive/classes.jar" -C "$stage/classes" .
"$ANDROID_HOME/build-tools/36.0.0/d8" --thread-count 1 --min-api 24 --lib "$sdk" \
    --output "$stage/dex" "$stage/archive/classes.jar"
test -s "$stage/dex/classes.dex"
cp android/consumer-rules.pro "$stage/archive/proguard.txt"
cp android/AndroidManifest.xml "$stage/archive/AndroidManifest.xml"
test "$#" -gt 0
for abi in "$@"; do
    case "$abi" in
        arm64-v8a|x86_64) ;;
        *) echo "Unknown ABI" >&2; exit 2 ;;
    esac
    so=librdc_mobile_status_jni.so
    mkdir "$stage/archive/jni/$abi"
    "$bin/llvm-strip" --strip-unneeded "$out/jniLibs/$abi/$so" -o "$stage/archive/jni/$abi/$so"
    "$bin/llvm-readelf" --dyn-syms --wide "$stage/archive/jni/$abi/$so" | grep ' GLOBAL .*Java_org_tocministries_rdc_MobileStatus_project$'
done
(cd "$stage/archive" && zip -qr "$stage/mobile-status.aar" .)
unzip -t "$stage/mobile-status.aar"
mv "$stage/mobile-status.aar" "$out/mobile-status.aar"
shasum -a 256 "$out/mobile-status.aar"
