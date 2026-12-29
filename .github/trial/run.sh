#!/usr/bin/env bash
# Everything after the app is in /Applications, so that a queued run takes it as the branch is then.
set -euo pipefail
[ "$RUNNER_ENVIRONMENT" = github-hosted ]
T="$RUNNER_TEMP"; export OLD_APP="$T/old/PurePoint.app"
mkdir -p /tmp/trial
(git clone -q --depth 1 https://github.com/2witstudios/thirdhand.git "$T/thirdhand"
 cd "$T/thirdhand" && git log -1 --oneline && SIGN_IDENTITY=- ./build.sh) &
hand=$!
(gh release download v0.21.2 -R "$GITHUB_REPOSITORY" -p '*.dmg' -D "$T/old"; mkdir "$T/m"
 hdiutil attach -quiet -nobrowse -readonly -mountpoint "$T/m" "$T"/old/*.dmg
 ditto "$T/m/PurePoint.app" "$OLD_APP"; hdiutil detach -quiet "$T/m") &
old=$!
swiftc -O .github/trial/drive.swift -o "$T/drive"
swiftc -O -parse-as-library .github/trial/prove.swift apps/purepoint-macos/purepoint-macos/Services/AppProof.swift -o "$T/prove"
wait $hand; wait $old
db="/Library/Application Support/com.apple.TCC/TCC.db"
for who in "dev.purepoint.thirdhand|0" "$T/drive|1"; do
  sudo sqlite3 -cmd ".timeout 10000" "$db" "INSERT OR REPLACE INTO access (service, client, client_type, auth_value, auth_reason, auth_version, indirect_object_identifier_type, indirect_object_identifier, flags) VALUES ('kTCCServiceAccessibility', '${who%|*}', ${who#*|}, 2, 4, 1, 0, 'UNUSED', 0);"
done
sudo pkill -x tccd || true
git config --global user.name trial; git config --global user.email trial@example.invalid
python3 -u .github/trial/trial.py "$T/drive" "$T/prove" "$T/thirdhand/build"
