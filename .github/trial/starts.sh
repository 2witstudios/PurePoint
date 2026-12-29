#!/usr/bin/env bash
# Starts each released app again and again with Sparkle's question open, and once each round with it
# answered: is the main window there?
set -uo pipefail
[ "$RUNNER_ENVIRONMENT" = github-hosted ]
T="$RUNNER_TEMP"; id=com.2witstudios.PurePoint; out=/tmp/trial/out.txt; mkdir -p /tmp/trial
window() { "$T/drive" $id tree 2>/dev/null | grep -q "id=pane-action-Hide Sidebar"; }
asks() { "$T/drive" $id tree 2>/dev/null | grep -q "Check for updates automatically"; }
end() { pkill -TERM -x PurePoint; for _ in $(seq 40); do pgrep -x PurePoint >/dev/null || return 0; sleep 0.1; done; pkill -9 -x PurePoint; sleep 0.5; }
start() { # <version> <asks|answered>
  defaults delete $id SUEnableAutomaticChecks 2>/dev/null; defaults write $id SUHasLaunchedBefore -bool true
  [ "$2" = asks ] || defaults write $id SUEnableAutomaticChecks -bool false
  open -a /Applications/PurePoint.app; local seen=no
  for _ in $(seq 16); do sleep 0.4; window && { seen=yes; break; }; done
  echo "START $1 $2 window:$seen asks:$(asks && echo yes || echo no)" | tee -a "$out"
  [ $seen = yes ] || screencapture -x "/tmp/trial/$1-$2-$RANDOM.png"
  end
}
end; pkill -9 -x pu-engine; pkill -9 -x UserNotificationCenter
for v in 0.21.2 0.22.0 0.22.1; do
  app="$T/released-$v/PurePoint.app"; [ "$v" != 0.22.1 ] || app="$T/new/PurePoint.app"
  [ -d "$app" ] || { echo "NO APP $v" | tee -a "$out"; continue; }
  end; pkill -9 -x pu-engine; rm -rf /Applications/PurePoint.app ~/.pu; ditto "$app" /Applications/PurePoint.app
  [ "$(plutil -extract CFBundleShortVersionString raw /Applications/PurePoint.app/Contents/Info.plist)" = "$v" ] || { echo "WRONG APP $v" | tee -a "$out"; continue; }
  start "$v" first; for _ in $(seq 14); do start "$v" asks; done; for _ in 1 2 3 4; do start "$v" answered; done
done
sort "$out" | uniq -c
