#!/usr/bin/env bash
# Checks a finished DMG as a Mac will before it opens it, and that the app in it is the version
# it is released as. Only Apple's tools: nothing in the DMG is started.
#
# Usage: check-macos-dmg.sh <PurePoint.dmg> <version> <build number>
set -euo pipefail

if [ "$#" -ne 3 ]; then
  echo "usage: $0 <PurePoint.dmg> <version> <build number>" >&2
  exit 2
fi
dmg=$1
version=$2
build=$3
# PurePoint's team at Apple, as in ExportOptions.plist.
team=M96WTV3CKX
signer="anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"$team\""

# `notarized` asks Apple's ticket, whatever Gatekeeper is set to on this Mac (a hosted runner
# can have it off, and then spctl accepts anything).
check() { /usr/bin/codesign --verify --strict --check-notarization -R="notarized and $1" "${@:2}"; }

/usr/bin/hdiutil verify -quiet "$dmg"
check "$signer" "$dmg"
/usr/bin/xcrun stapler validate -q "$dmg"

mount=$(mktemp -d)
trap '/usr/bin/hdiutil detach -quiet "$mount" || true; rmdir "$mount" || true' EXIT
/usr/bin/hdiutil attach -quiet -readonly -nobrowse -noautoopen -mountpoint "$mount" "$dmg"
app="$mount/PurePoint.app"

check "$signer and identifier \"com.2witstudios.PurePoint\"" --deep --all-architectures "$app"
check "$signer and identifier \"pu-engine\"" --all-architectures "$app/Contents/MacOS/pu-engine"
/usr/bin/xcrun stapler validate -q "$app"

for pair in "CFBundleShortVersionString $version" "CFBundleVersion $build"; do
  key=${pair% *}
  found=$(/usr/libexec/PlistBuddy -c "Print :$key" "$app/Contents/Info.plist")
  if [ "$found" != "${pair#* }" ]; then
    echo "::error::the app's $key is $found, not ${pair#* }" >&2
    exit 1
  fi
done
echo "Checked: $(basename "$dmg"), version $version, build $build"
