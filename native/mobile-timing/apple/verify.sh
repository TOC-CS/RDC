#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")" && pwd)
bundle=${1:?Supply the RDC mobile timing XCFramework}
out=$(mktemp -d "${TMPDIR:-/tmp}/rdc-mobile-swift.XXXXXX")
device=""
cleanup_device() {
    if [[ -n "$device" ]]; then
        xcrun simctl shutdown "$device" || true
        xcrun simctl delete "$device" || return 1
        device=""
    fi
}
trap 'cleanup_device; rm -f "$out"/{macosx,iphoneos,iphonesimulator}; rmdir "$out"' EXIT
link() {
    local sdk=$1 target=$2 slice=$3
    xcrun --sdk "$sdk" swiftc -sdk "$(xcrun --sdk "$sdk" --show-sdk-path)" -target "$target" \
        -I "$bundle/$slice/Headers" "$root/check.swift" "$bundle/$slice/librdc_mobile_timing.a" -o "$out/$sdk"
    xcrun vtool -show-build "$out/$sdk"
}
link macosx arm64-apple-macosx14.0 macos-arm64
"$out/macosx"
link iphoneos arm64-apple-ios17.0 ios-arm64
link iphonesimulator arm64-apple-ios17.0-simulator ios-arm64-simulator
if [[ ${2:-} == --simulate ]]; then
    for type in iPhone-17-Pro-Max iPad-Pro-11-inch-M4-8GB; do
        device=$(xcrun simctl create "RDC mobile timing $type" "com.apple.CoreSimulator.SimDeviceType.$type" "${SIM_RUNTIME:-com.apple.CoreSimulator.SimRuntime.iOS-27-2}")
        xcrun simctl boot "$device"
        echo "Testing $type"
        xcrun simctl spawn "$device" "$out/iphonesimulator"
        cleanup_device
    done
fi
