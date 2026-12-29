#!/usr/bin/env bash
# Every update that has to work, one after the other: from each version, with a daemon that the app
# started and with one that `pu` started.
set -uo pipefail
bad=0; rm -rf /tmp/kept; mkdir -p /tmp/kept
one() { # <old version> <case> [VAR=value]...
  local name="$1-$2${ROUND:-}"; echo "=== $name ${*:3}"
  env OLDV="$1" CASE="$2" "${@:3}" bash .github/trial/run.sh || { bad=1; echo "FAIL $name"; }
  cp ~/.pu/daemon.log /tmp/trial/ || true
  mkdir -p /tmp/trial; mv /tmp/trial "/tmp/kept/$name"
}
run="$(tr -cd a-z0-9.- < .github/trial/candidate-run)"
if [ "$run" = v0.22.1 ]; then
  # Released: unchanged apps, from the real feed.
  # The other three passed in try 1. Then: does the main window come back after the update, and on what does it depend?
  one 0.21.2 sparkle-cli REAL=1
  for n in 1 2 3; do
    ROUND="-asks-$n" one 0.21.2 sparkle-cli REAL=1 WINDOW=1
    ROUND="-answered-$n" one 0.21.2 sparkle-cli REAL=1 WINDOW=1 ANSWERED=1
    ROUND="-asks-$n" one 0.22.0 sparkle-app REAL=1 WINDOW=1
    ROUND="-answered-$n" one 0.22.0 sparkle-app REAL=1 WINDOW=1 ANSWERED=1
  done
elif [ "$run" = v0.22.0 ]; then
  # 0.22.0 has the fault that 0.22.1 mends: this way of trying has to show it.
  one 0.21.2 sparkle-cli FAULT=1
  one 0.21.2 sparkle-app
  # Nothing is newer than it yet: only as far as the offer.
  one 0.22.0 sparkle-app SAYS=0.22.1 ONLY_OFFER=1
  one 0.22.0 sparkle-cli SAYS=0.22.1 ONLY_OFFER=1
else
  for old in 0.21.2 0.22.0; do one "$old" sparkle-app; one "$old" sparkle-cli; done
fi
mkdir -p /tmp/trial; mv /tmp/kept/* /tmp/trial/
for out in /tmp/trial/*/out.txt; do echo "== $(basename "$(dirname "$out")")"; cat "$out"; done > /tmp/trial/out.txt
exit $bad
