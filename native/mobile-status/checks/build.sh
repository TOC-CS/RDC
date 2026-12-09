#!/bin/bash
# Build just the presentation bridge. No simulator launch, install or device access.
set -euo pipefail
if [[ ${1:-} == apple-check ]]; then
    shift
    exec bash "$(dirname "$0")/apple-package.sh" "$@"
fi
cd "$(dirname "$0")/.."
: "${CARGO_TARGET_DIR:?absolute build directory required}"
out="$CARGO_TARGET_DIR/mobile-status"
mkdir -p "$out"
build() {
    cargo build -j1 --release --offline --locked --target "$1"
}
case "${1:-}" in
host)
    : "${JAVA_HOME:?JDK required}"
    build aarch64-apple-darwin
    lib="$CARGO_TARGET_DIR/aarch64-apple-darwin/release/librdc_mobile_status.a"
    xcrun swiftc -I include apple/MobileStatus.swift apple/main.swift "$lib" -o "$out/check"
    "$out/check" "${@:2}"
    xcrun clang -Wall -Wextra -Werror -dynamiclib -Iinclude -I"$JAVA_HOME/include" \
        -I"$JAVA_HOME/include/darwin" android/mobile_status_jni.c "$lib" -o "$out/librdc_mobile_status_jni.dylib"
    "$JAVA_HOME/bin/javac" --release 8 -d "$out" android/MobileStatus.java checks/Check.java
    "$JAVA_HOME/bin/java" --enable-native-access=ALL-UNNAMED -Xcheck:jni -Djava.library.path="$out" -cp "$out" Check
    ;;
apple)
    args=()
    for target in aarch64-apple-darwin aarch64-apple-ios aarch64-apple-ios-sim; do
        build "$target"
        lib="$CARGO_TARGET_DIR/$target/release/librdc_mobile_status.a"
        args+=(-library "$lib" -headers "$PWD/include")
    done
    xcodebuild -create-xcframework "${args[@]}" -output "$out/RDCMobileStatus.xcframework"
    bash checks/apple-package.sh --keep-in "$out" "$out/RDCMobileStatus.xcframework" "${@:2}"
    ;;
android|android-x86)
    : "${ANDROID_NDK_HOME:?NDK required}"
    bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/darwin-x86_64/bin"
    case "$1" in
        android) target=aarch64-linux-android; abi=arm64-v8a; machine=AArch64 ;;
        android-x86) target=x86_64-linux-android; abi=x86_64; machine=X86-64 ;;
    esac
    build "$target"
    dest="$out/jniLibs/$abi"
    mkdir -p "$dest"
    so="$dest/librdc_mobile_status_jni.so"
    "$bin/${target}24-clang" -Wall -Wextra -Werror -fPIC -shared -Iinclude \
        -Wl,-z,defs,-z,max-page-size=16384,--exclude-libs,ALL,-soname,librdc_mobile_status_jni.so \
        android/mobile_status_jni.c "$CARGO_TARGET_DIR/$target/release/librdc_mobile_status.a" \
        -ldl -lm -llog -o "$so"
    "$bin/llvm-readelf" -h "$so" | grep -i "$machine"
    "$bin/llvm-readelf" --dyn-syms --wide "$so" | grep ' GLOBAL .*Java_org_tocministries_rdc_MobileStatus_project$'
    ;;
*) echo "Choose host, apple, apple-check, android or android-x86" >&2; exit 2 ;;
esac
