#!/usr/bin/env bash
set -euo pipefail

if [[ $# -gt 2 ]]; then
  echo "Usage: $0 [output-directory] [project-AAR]" >&2
  exit 2
fi

CALLER_DIR="$(pwd)"
AAR_PATH=""
if [[ $# -eq 2 ]]; then
  [[ -n "$2" ]] || exit 2
  case "$2" in
    /*) AAR_PATH="$2" ;;
    *) AAR_PATH="$CALLER_DIR/$2" ;;
  esac
fi

cd "$(dirname "$0")"
SDK="$HOME/Library/Android/sdk"
if printenv ANDROID_HOME >/dev/null; then SDK="$ANDROID_HOME"; fi
if ! printenv JAVA_HOME >/dev/null; then echo "Set JAVA_HOME to an installed JDK" >&2; exit 1; fi
JAVA="$JAVA_HOME"
BT="$SDK/build-tools/36.0.0"
JAR="$SDK/platforms/android-36/android.jar"
for f in "$JAR" "$BT/aapt2" "$BT/d8" "$BT/zipalign" "$BT/apksigner" "$JAVA/bin/javac"; do
  [[ -f "$f" ]] || { echo "Required Android SDK 36 / build-tools 36.0.0 or JDK missing." >&2; exit 1; }
done
OUT=build
if [[ $# -gt 0 ]]; then OUT="$1"; fi
mkdir -p "$OUT"
OUT="$(cd "$OUT" && pwd)"
TMP="$(mktemp -d "$OUT/.rdc-build.XXXXXX")"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/classes" "$TMP/dex"

if [[ -n "$AAR_PATH" ]]; then
  [[ -f "$AAR_PATH" ]] || { echo "Project AAR not found: $AAR_PATH" >&2; exit 1; }
  mkdir -p "$TMP/aar/lib/arm64-v8a" "$TMP/aar/lib/x86_64"
  unzip -p "$AAR_PATH" classes.jar > "$TMP/aar-classes.jar"
  unzip -p "$AAR_PATH" jni/arm64-v8a/librdc_mobile_status_jni.so > "$TMP/aar/lib/arm64-v8a/librdc_mobile_status_jni.so"
  unzip -p "$AAR_PATH" jni/x86_64/librdc_mobile_status_jni.so > "$TMP/aar/lib/x86_64/librdc_mobile_status_jni.so"
fi

"$BT/aapt2" compile --dir res -o "$TMP/resources.zip"
"$BT/aapt2" link -o "$TMP/base.apk" -I "$JAR" --manifest AndroidManifest.xml "$TMP/resources.zip"

GATEWAY_SOURCE=standalone/GatewaySummary.java
JAVAC_CP="$JAR"
if [[ -n "$AAR_PATH" ]]; then
  GATEWAY_SOURCE=packaged/GatewaySummary.java
  JAVAC_CP="$JAR:$TMP/aar-classes.jar"
fi

"$JAVA/bin/javac" --release 8 -classpath "$JAVAC_CP" -d "$TMP/classes" src/org/tocministries/rdc/mobile/*.java "$GATEWAY_SOURCE"
"$JAVA/bin/jar" cf "$TMP/classes.jar" -C "$TMP/classes" .

if [[ -n "$AAR_PATH" ]]; then
  "$BT/d8" --thread-count 1 --lib "$JAR" --min-api 26 --output "$TMP/dex" "$TMP/classes.jar" "$TMP/aar-classes.jar"
else
  "$BT/d8" --thread-count 1 --lib "$JAR" --min-api 26 --output "$TMP/dex" "$TMP/classes.jar"
fi

cp "$TMP/base.apk" "$TMP/unsigned.apk"
(cd "$TMP/dex"; /usr/bin/zip -q "$TMP/unsigned.apk" classes.dex)

if [[ -n "$AAR_PATH" ]]; then
  (cd "$TMP/aar"; /usr/bin/zip -q -0 "$TMP/unsigned.apk" lib/arm64-v8a/librdc_mobile_status_jni.so lib/x86_64/librdc_mobile_status_jni.so)
  "$BT/zipalign" -f -P 16 4 "$TMP/unsigned.apk" "$TMP/aligned.apk"
  "$BT/zipalign" -c -P 16 4 "$TMP/aligned.apk"
else
  "$BT/zipalign" -f -p 4 "$TMP/unsigned.apk" "$TMP/aligned.apk"
fi

mv "$TMP/aligned.apk" "$OUT/rdc-mobile-unsigned.apk"
echo "Created aligned unsigned APK: $OUT/rdc-mobile-unsigned.apk"
echo "Owner-held signing key required. No APK installed or published."
