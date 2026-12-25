#!/usr/bin/env bash
# Builds the app sim_e2e.rs installs on an iPhone: build.sh <out.app>. Needs Xcode.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$1"
cp "$here/Info.plist" "$1/"
xcrun --sdk iphonesimulator clang -fobjc-arc -target "$(uname -m)-apple-ios17.0-simulator" \
  -framework UIKit -framework Foundation -framework AVFoundation -framework Contacts \
  -framework CoreLocation -framework EventKit -framework Photos -framework UserNotifications \
  "$here/main.m" -o "$1/SimTest"
codesign --force --sign - "$1"
