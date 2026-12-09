#!/bin/bash
set -euo pipefail
export LC_ALL=C

keep=
if [[ ${1:-} == --keep-in ]]; then
    keep=$(cd -- "$2" && pwd -P)
    shift 2
fi
if [[ $# != 1 && $# != 3 ]]; then
    echo "usage: bash checks/apple-package.sh FRAMEWORK_PATH [FIRST_HEX SECOND_HEX]" >&2
    exit 2
fi
package=$(cd -- "$1" && pwd -P)
shift
cd "$(dirname "$0")/.."

scratch=$(mktemp -d "${TMPDIR:-/tmp}/rdc-apple-package.XXXXXX") || exit 1
trap 'rm -rf "$scratch"' EXIT

link_slice() {
    local name expected sdk target slice binary sdk_path actual
    name=$1
    expected=$2
    sdk=${3-}
    target=${4-}
    slice=$package/$name
    binary=$scratch/$name/rdc_mobile_status

    mkdir -p "$scratch/$name"

    if [ -n "$sdk" ]; then
        sdk_path=$(xcrun --sdk "$sdk" --show-sdk-path)
        xcrun --sdk "$sdk" swiftc -j 1 \
            -target "$target" \
            -sdk "$sdk_path" \
            apple/MobileStatus.swift apple/main.swift \
            -I "$slice/Headers" \
            "$slice/librdc_mobile_status.a" \
            -o "$binary"
    else
        xcrun swiftc -j 1 \
            apple/MobileStatus.swift apple/main.swift \
            -I "$slice/Headers" \
            "$slice/librdc_mobile_status.a" \
            -o "$binary"
    fi

    actual=$(xcrun vtool -show-build "$binary" |
        awk '$1 == "platform" { print $2 }')
    if [ "$actual" != "$expected" ]; then
        printf 'error: %s: expected platform %s, got %s\n' \
            "$name" "$expected" "${actual:-<none>}" >&2
        return 1
    fi
    printf '[verified] %s: Mach-O platform %s\n' "$name" "$actual"
}

printf '[coverage] macos-arm64: link, platform verification, and CLI execution\n'
link_slice macos-arm64 MACOS

printf '[coverage] ios-arm64: link and platform verification only\n'
link_slice ios-arm64 IOS iphoneos arm64-apple-ios17.0

printf '[coverage] ios-arm64-simulator: link and platform verification only\n'
link_slice ios-arm64-simulator IOSSIMULATOR iphonesimulator arm64-apple-ios17.0-simulator

printf '[coverage] executing only the macos-arm64 saved-status CLI\n'
/usr/bin/time -l "$scratch/macos-arm64/rdc_mobile_status" "$@"

if [[ -n $keep ]]; then
    cp "$scratch/ios-arm64/rdc_mobile_status" "$keep/iphoneos"
    cp "$scratch/ios-arm64-simulator/rdc_mobile_status" "$keep/iphonesimulator"
fi
printf 'Passed macOS execution and both iOS links without booting a simulator.\n'
