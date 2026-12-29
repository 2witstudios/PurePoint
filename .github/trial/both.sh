#!/usr/bin/env bash
# The update with the daemon that the app started, and with one that was there before it.
set -uo pipefail
ONLY=cli
mkdir -p /tmp/trial; touch /tmp/trial/out.txt
bad=0
[ "${ONLY:-}" = cli ] || CASE=sparkle-app bash .github/trial/run.sh || bad=1
rm -rf /tmp/first; cp -R /tmp/trial /tmp/first; cp ~/.pu/daemon.log /tmp/first/ || true
CASE=sparkle-cli bash .github/trial/run.sh || bad=1
mv /tmp/first /tmp/trial/first
cat /tmp/trial/first/out.txt /tmp/trial/out.txt > /tmp/trial/both.txt; mv /tmp/trial/both.txt /tmp/trial/out.txt
exit $bad
