#!/usr/bin/env bash
# One update through Sparkle's own windows, from a feed of its own: OLDV to the app in .github/trial/candidate-run,
# which is a release (v0.22.0) or the run ID of a candidate. CASE is sparkle-app or sparkle-cli: who started the daemon.
set -euo pipefail
[ "$RUNNER_ENVIRONMENT" = github-hosted ]
T="$RUNNER_TEMP"; from="$(tr -cd a-z0-9.- < .github/trial/candidate-run)"
app_of() { # <dmg> <app>
  local at; at="$(mktemp -d "$T/m.XXXX")"; mkdir -p "$(dirname "$2")"
  hdiutil attach -quiet -nobrowse -readonly -mountpoint "$at" "$1"; ditto "$at/PurePoint.app" "$2"; hdiutil detach -quiet "$at"
}
if [ ! -d "$T/thirdhand/build/thirdhand.app" ]; then
  rm -rf "$T/thirdhand"; git clone -q --depth 1 https://github.com/2witstudios/thirdhand.git "$T/thirdhand"
  (cd "$T/thirdhand" && git log -1 --oneline && SIGN_IDENTITY=- ./build.sh)
fi
if [ ! -d "$T/new/PurePoint.app" ]; then
  case "$from" in
    v*) gh release download "$from" -R "$GITHUB_REPOSITORY" -p '*.dmg' -D "$T/new" ;;
    *) gh run download "$from" -R "$GITHUB_REPOSITORY" -n macos-candidate-dmg -D "$T/new" ;;
  esac
  app_of "$T"/new/*.dmg "$T/new/PurePoint.app"
fi
if [ ! -d "$T/released-$OLDV/PurePoint.app" ]; then
  gh release download "v$OLDV" -R "$GITHUB_REPOSITORY" -p '*.dmg' -D "$T/released-$OLDV"
  app_of "$T/released-$OLDV"/*.dmg "$T/released-$OLDV/PurePoint.app"
fi
if [ ! -x "$T/listen" ]; then
  swiftc -O .github/trial/drive.swift -o "$T/drive"
  swiftc -O -parse-as-library .github/trial/prove.swift apps/purepoint-macos/purepoint-macos/Services/AppProof.swift -o "$T/prove"
  swiftc -O .github/trial/listen.swift -o "$T/listen"
fi
export LISTEN="$T/listen" OLD_APP="$T/old/PurePoint.app"
db="/Library/Application Support/com.apple.TCC/TCC.db"
for who in "dev.purepoint.thirdhand|0" "$T/drive|1"; do
  sudo sqlite3 -cmd ".timeout 10000" "$db" "INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, indirect_object_identifier_type, indirect_object_identifier, flags) VALUES ('kTCCServiceAccessibility', '${who%|*}', ${who#*|}, 2, 4, 1, 0, 'UNUSED', 0);"
done
sudo pkill -x tccd || true
git config --global user.name trial; git config --global user.email trial@example.invalid
# From the beginning, also when this Mac has had a try before.
pkill -9 -x PurePoint || true; pkill -9 -x pu-engine || true; pkill -9 -x thirdhand || true; pkill -9 -x "System Settings" || true
# And a prompt of macOS that an earlier try left in front of everything.
pkill -9 -x UserNotificationCenter || true
rm -rf ~/.pu ~/trial-project /tmp/trial /Applications/PurePoint.app /Applications/thirdhand.app "$T/old" "$T/feed/web" ~/Library/Caches/com.2witstudios.PurePoint
defaults delete com.2witstudios.PurePoint >/dev/null 2>&1 || true
[ -z "${ANSWERED:-}" ] || defaults write com.2witstudios.PurePoint SUEnableAutomaticChecks -bool true
mkdir -p /tmp/trial
is() { plutil -extract "$1" raw "$T/new/PurePoint.app/Contents/Info.plist"; }
real="$(is CFBundleShortVersionString)"; export NEWV="${SAYS:-$real}"
build="$(is CFBundleVersion)"; [ "$NEWV" = "$real" ] || build=$((build + 1))
ditto "$T/released-$OLDV/PurePoint.app" "$OLD_APP"
if [ -z "${REAL:-}" ]; then
  bash .github/trial/feed.sh "$OLD_APP" "$(ls "$T"/new/*.dmg)" "$NEWV" "$build" "$T/feed"
  python3 -u .github/trial/serve.py "$T/feed/web" 8765 >/tmp/trial/web.txt 2>&1 & web=$!
  trap 'kill $web' EXIT
  curl -fsS --retry 20 --retry-delay 1 --retry-connrefused -o /dev/null http://127.0.0.1:8765/appcast.xml
else
  # As it was released, and from the feed that everybody has.
  codesign --verify --deep --strict "$OLD_APP"; spctl -a "$OLD_APP"
  [ "$(plutil -extract SUFeedURL raw "$OLD_APP/Contents/Info.plist")" = https://github.com/2witstudios/purepoint/releases/download/appcast/appcast.xml ]
fi
python3 -u .github/trial/trial.py "$T/drive" "$T/prove" "$T/thirdhand/build" 2>&1 | tee /tmp/trial/out.txt
