#!/usr/bin/env bash
# Builds the app sim_e2e.rs installs: build.sh <out.apk>. Needs $ANDROID_HOME and a JDK.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$1
newest() { find "$ANDROID_HOME/$1" -mindepth 1 -maxdepth 1 -name "$2" | sort -V | tail -1; }
tools=$(newest build-tools '[0-9]*')
jar=$(newest platforms 'android-[0-9]*')/android.jar
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/classes"
javac -nowarn -source 11 -target 11 -classpath "$jar" -d "$work/classes" "$here/Main.java"
"$tools/d8" --min-api 26 --lib "$jar" --output "$work" "$work"/classes/com/purepoint/simtest/*.class
"$tools/aapt2" link -I "$jar" --manifest "$here/AndroidManifest.xml" -o "$work/app.apk"
(cd "$work" && zip -q app.apk classes.dex)
"$tools/zipalign" -f 4 "$work/app.apk" "$work/aligned.apk"
keytool -genkeypair -keystore "$work/key" -storepass android -keypass android -alias key \
  -dname CN=test -keyalg RSA -validity 30 >/dev/null 2>&1
"$tools/apksigner" sign --ks "$work/key" --ks-pass pass:android --out "$out" "$work/aligned.apk"
