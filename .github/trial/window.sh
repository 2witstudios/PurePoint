#!/usr/bin/env bash
# Starts the same development build without and with the mend, in turns, with Sparkle's question open:
# is the main window there, and does the question still come?
set -uo pipefail
[ "$RUNNER_ENVIRONMENT" = github-hosted ]
T="$RUNNER_TEMP"; id=com.2witstudios.PurePoint; mkdir -p /tmp/trial; out=/tmp/trial/out.txt; : > "$out"
tree() { "$T/drive" $id tree 2>/dev/null; }
end() { pkill -TERM -x PurePoint; for _ in $(seq 40); do pgrep -x PurePoint >/dev/null || return 0; sleep 0.1; done; pkill -9 -x PurePoint; sleep 0.5; }
start() { # <old|new|later> <asks|answered>
  defaults delete $id SUEnableAutomaticChecks 2>/dev/null; defaults write $id SUHasLaunchedBefore -bool true
  [ "$2" = asks ] || defaults write $id SUEnableAutomaticChecks -bool false
  open "$T/$1/PurePoint.app"; local w=no q=no t order
  for _ in $(seq 14); do
    sleep 0.4; t="$(tree)"
    grep -q "id=pane-action-Hide Sidebar" <<<"$t" && w=yes; grep -q "Check for updates automatically" <<<"$t" && q=yes
    [ $w = yes ] && { [ $q = yes ] || [ "$2" = answered ]; } && break
  done
  sleep 1; order="$("$T/order" 2>>/tmp/trial/frames.txt)"
  echo "START $1 $2 window:$w question:$q front-first:$order" >> "$out"
  n_shot=$((n_shot + 1)); if [ $n_shot -le 9 ] || [ "$2:$order" != "asks:question>main" ]; then screencapture -x "/tmp/trial/$n_shot-$1-$2-${order//>/-}.png"; fi
  end
}
n_shot=0
start later answered
for _ in $(seq "$ROUNDS"); do for app in old new later; do start $app asks; done; done
sort "$out" | uniq -c | tee /tmp/trial/count.txt
