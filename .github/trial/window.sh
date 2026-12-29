#!/usr/bin/env bash
# Starts the same development build without and with the mend, in turns, with Sparkle's question open:
# is the main window there, and does the question still come?
set -uo pipefail
[ "$RUNNER_ENVIRONMENT" = github-hosted ]
T="$RUNNER_TEMP"; id=com.2witstudios.PurePoint; mkdir -p /tmp/trial; out=/tmp/trial/out.txt; : > "$out"
tree() { "$T/drive" $id tree 2>/dev/null; }
end() { pkill -TERM -x PurePoint; for _ in $(seq 40); do pgrep -x PurePoint >/dev/null || return 0; sleep 0.1; done; pkill -9 -x PurePoint; sleep 0.5; }
start() { # <old|new> <asks|answered>
  defaults delete $id SUEnableAutomaticChecks 2>/dev/null; defaults write $id SUHasLaunchedBefore -bool true
  [ "$2" = asks ] || defaults write $id SUEnableAutomaticChecks -bool false
  open "$T/$1/PurePoint.app"; local w=no q=no t
  for _ in $(seq 14); do
    sleep 0.4; t="$(tree)"
    grep -q "id=pane-action-Hide Sidebar" <<<"$t" && w=yes; grep -q "Check for updates automatically" <<<"$t" && q=yes
    [ $w = yes ] && { [ $q = yes ] || [ "$2" = answered ]; } && break
  done
  echo "START $1 $2 window:$w question:$q" >> "$out"
  [ $w = yes ] || screencapture -x "/tmp/trial/$1-$2-$RANDOM.png"
  end
}
for app in old new; do start $app answered; done
for n in $(seq "$ROUNDS"); do start old asks; start new asks; [ $((n % 10)) != 0 ] || start new answered; done
sort "$out" | uniq -c | tee /tmp/trial/count.txt
cp ~/.pu/daemon.log /tmp/trial/ 2>/dev/null || true
