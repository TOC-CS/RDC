#!/usr/bin/env bash
set -eu

if [ "$#" -ne 1 ]; then
    echo "Usage: bash $0 path/to/MobileStatus.java" >&2
    exit 2
fi
: "${JAVA_HOME:?Set JAVA_HOME to a Linux or macOS JDK with Java 8 release support}"
fixture_dir=$(cd -- "$(dirname -- "$0")" && pwd)
out=$(mktemp -d)
trap 'rm -rf -- "$out"' EXIT

case "$(uname -s)" in
    Linux) platform=linux; link_flag=-shared; extension=so ;;
    Darwin) platform=darwin; link_flag=-dynamiclib; extension=dylib ;;
    *) echo 'The fixture supports Linux and macOS hosts.' >&2; exit 2 ;;
esac

"${CC:-cc}" -std=c11 -Wall -Wextra -Werror -fPIC "$link_flag" \
    -I"$JAVA_HOME/include" -I"$JAVA_HOME/include/$platform" \
    "$fixture_dir/native_reply_fixture.c" -o "$out/librdc_mobile_status_jni.$extension"
"$JAVA_HOME/bin/javac" --release 8 -Xlint:all,-options -Werror -d "$out" \
    "$1" "$fixture_dir/NativeReplyCheck.java"
"$JAVA_HOME/bin/java" -Xcheck:jni -Djava.library.path="$out" -cp "$out" NativeReplyCheck
