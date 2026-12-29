#!/usr/bin/env bash
# feed.sh <old PurePoint.app> <new DMG> <version> <build> <folder>: a feed of its own for the update
# from the old app to the new DMG, which isn't signed with the release's update key. The old app is
# changed in place: the key and the address of the feed, and so the signature of the app and of its Sparkle. Its code isn't, nor
# is anything of the new app.
set -euo pipefail
old="$1" dmg="$2" version="$3" build="$4" at="$5" port="${PORT:-8765}"
mkdir -p "$at/tools" "$at/web"
if [ ! -x "$at/tools/bin/sign_update" ]; then
  curl -fsSL -o "$at/sparkle.tar.xz" https://github.com/sparkle-project/Sparkle/releases/download/2.9.0/Sparkle-2.9.0.tar.xz
  echo "01e0f0ebf6614061ea816d414de50f937d64ffa6822ad572243031ca3676fe19  $at/sparkle.tar.xz" | shasum -a 256 -c -
  tar -xf "$at/sparkle.tar.xz" -C "$at/tools"
fi
# A key for this one feed: the last 32 bytes of each form are the key itself.
python3 - "$at" <<'P'
import base64, os, subprocess, sys
at = sys.argv[1]
swift = """import CryptoKit
import Foundation
let key = Curve25519.Signing.PrivateKey()
print(key.rawRepresentation.base64EncodedString())
print(key.publicKey.rawRepresentation.base64EncodedString())
"""
open(f"{at}/key.swift", "w").write(swift)
private, public = subprocess.run(["swift", f"{at}/key.swift"], capture_output=True, text=True, check=True).stdout.split()
with open(os.open(f"{at}/key", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600), "w") as file:
    file.write(private)
open(f"{at}/key.pub", "w").write(public)
P
sign() { "$at/tools/bin/sign_update" "$@" --ed-key-file "$at/key"; }
cp "$dmg" "$at/web/new.dmg"
signed="$(sign "$at/web/new.dmg")"
cat > "$at/web/appcast.xml" <<X
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>PurePoint</title>
    <item>
      <title>PurePoint v$version</title>
      <sparkle:version>$build</sparkle:version>
      <sparkle:shortVersionString>$version</sparkle:shortVersionString>
      <enclosure url="http://127.0.0.1:$port/new.dmg" $signed type="application/octet-stream" />
    </item>
  </channel>
</rss>
X
sign "$at/web/appcast.xml" >/dev/null
sign --verify "$at/web/appcast.xml" >/dev/null
plist="$old/Contents/Info.plist"
engine="$(shasum -a 256 < "$(find "$old/Contents" -name pu-engine -type f | head -1)")"
plutil -replace SUFeedURL -string "http://127.0.0.1:$port/appcast.xml" "$plist"
plutil -replace SUPublicEDKey -string "$(cat "$at/key.pub")" "$plist"
plutil -replace NSAppTransportSecurity -json '{"NSAllowsArbitraryLoads":true}' "$plist"
# Without the hardened runtime, or it wouldn't load the frameworks that the release signed.
# Sparkle's installer listens only to an app of its own makers, so the two are signed alike. It then
# moves the old app away and the new one in, where the released one swaps them; both delete the old one.
kit="$old/Contents/Frameworks/Sparkle.framework/Versions/B"
for part in "$kit"/XPCServices/*.xpc "$kit/Updater.app" "$kit/Autoupdate" "$kit"; do codesign -f -s - "$part"; done
codesign -f -s - "$old"
codesign --verify --deep "$old"
[ "$engine" = "$(shasum -a 256 < "$(find "$old/Contents" -name pu-engine -type f | head -1)")" ]
rm "$at/key"
echo "the feed is ready: $version ($build) for $(plutil -extract CFBundleShortVersionString raw "$plist")"
