#!/usr/bin/env bash
set -euo pipefail
[[ $# == 1 && "$1" == /* ]] || { echo "Supply an absolute output directory" >&2; exit 2; }
tv="$(cd "$(dirname "$0")" && pwd)"
sdk="${ANDROID_HOME:-$HOME/Library/Android/sdk}"
bt="$sdk/build-tools/36.0.0"
jar="$sdk/platforms/android-36/android.jar"
java="${JAVA_HOME:?Set JAVA_HOME}/bin"
mkdir -p "$1"
out="$1/RDC-TV-1-unsigned.apk"
[[ ! -e "$out" ]] || { echo "Choose a fresh output directory" >&2; exit 2; }
tmp="$(mktemp -d "$1/.rdc-tv.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$tmp/classes" "$tmp/dex" "$tmp/res/drawable-nodpi"
cp -R "$tv/res/." "$tmp/res/"
cp "$tv/../res/drawable-nodpi/rdc_icon.png" "$tmp/res/drawable-nodpi/"
"$bt/aapt2" compile --dir "$tmp/res" -o "$tmp/res.zip"
"$bt/aapt2" link -I "$jar" --manifest "$tv/AndroidManifest.xml" -o "$tmp/base.apk" "$tmp/res.zip"
"$java/javac" --release 8 -classpath "$jar" -d "$tmp/classes" \
    "$tv/../src/org/tocministries/rdc/mobile/GatewayContract.java" \
    "$tv/../standalone/GatewaySummary.java" "$tv/StatusRequest.java" "$tv/TvActivity.java"
"$java/jar" cf "$tmp/classes.jar" -C "$tmp/classes" .
"$bt/d8" --thread-count 1 --lib "$jar" --min-api 26 --output "$tmp/dex" "$tmp/classes.jar"
(cd "$tmp/dex" && zip -q "$tmp/base.apk" classes.dex)
"$bt/zipalign" 4 "$tmp/base.apk" "$tmp/aligned.apk"
"$bt/zipalign" -c 4 "$tmp/aligned.apk"
"$bt/aapt2" dump badging "$tmp/aligned.apk" > "$1/tv-badging.txt"
python3 -IB "$tv/check_package.py" "$tmp/aligned.apk" "$1/tv-badging.txt"
mv "$tmp/aligned.apk" "$out"
echo "$out"
