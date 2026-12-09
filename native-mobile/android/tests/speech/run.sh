#!/bin/bash
# Host-only callback tests. These doubles never enter the application package.
set -euo pipefail
cd "$(dirname "$0")"
out=${1:?Supply an absolute class output directory}
mkdir -p "$out"
src=../../src/org/tocministries/rdc/mobile
javac --release 8 -d "$out" ./*.java "$src/AndroidSpeaker.java" "$src/SpokenCheck.java" ../SpokenCheckTest.java
java -cp "$out" org.tocministries.rdc.mobile.SpokenCheckTest
java -cp "$out" org.tocministries.rdc.mobile.SpeakerTest
