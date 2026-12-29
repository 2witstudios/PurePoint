#!/usr/bin/env bash
# Everything after the app is in /Applications, so that a queued run takes it as the branch is then.
set -euo pipefail
[ "$RUNNER_ENVIRONMENT" = github-hosted ]
T="$RUNNER_TEMP"; export OLDV="${OLDV:-0.21.1}"; export OLD_APP="$T/old/PurePoint.app"
if [ ! -x "$T/drive" ]; then
(git clone -q --depth 1 https://github.com/2witstudios/thirdhand.git "$T/thirdhand"
 cd "$T/thirdhand" && git log -1 --oneline && SIGN_IDENTITY=- ./build.sh) &
hand=$!
(gh release download "v$OLDV" -R "$GITHUB_REPOSITORY" -p '*.dmg' -D "$T/old"; mkdir "$T/m"
 hdiutil attach -quiet -nobrowse -readonly -mountpoint "$T/m" "$T"/old/*.dmg
 ditto "$T/m/PurePoint.app" "$OLD_APP"; hdiutil detach -quiet "$T/m") &
old=$!
fi
swiftc -O .github/trial/drive.swift -o "$T/drive"
swiftc -O -parse-as-library .github/trial/prove.swift apps/purepoint-macos/purepoint-macos/Services/AppProof.swift -o "$T/prove"
[ -z "${hand:-}" ] || { wait $hand; wait $old; }
swiftc -O .github/trial/listen.swift -o "$T/listen"; export LISTEN="$T/listen"
db="/Library/Application Support/com.apple.TCC/TCC.db"
for who in "dev.purepoint.thirdhand|0" "$T/drive|1"; do
  sudo sqlite3 -cmd ".timeout 10000" "$db" "INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, indirect_object_identifier_type, indirect_object_identifier, flags) VALUES ('kTCCServiceAccessibility', '${who%|*}', ${who#*|}, 2, 4, 1, 0, 'UNUSED', 0);"
done
sudo pkill -x tccd || true
git config --global user.name trial; git config --global user.email trial@example.invalid
# From the beginning, also when this Mac has had a try before.
pkill -9 -x PurePoint || true; pkill -9 -x pu-engine || true; pkill -9 -x thirdhand || true; pkill -9 -x "System Settings" || true
rm -rf ~/.pu ~/trial-project /tmp/trial /Applications/PurePoint.app /Applications/thirdhand.app
defaults delete com.2witstudios.PurePoint >/dev/null 2>&1 || true
mkdir -p /tmp/trial
ditto ~/built/PurePoint.app /Applications/PurePoint.app
python3 -u .github/trial/trial.py "$T/drive" "$T/prove" "$T/thirdhand/build" 2>&1 | tee /tmp/trial/out.txt
