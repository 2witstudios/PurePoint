#!/usr/bin/env bash
# One heavy build per host (AOPS-5). Takes the host lock under ~/.pu/, waits while another
# heavy build holds it, refuses to start with less than 10 GiB free, then runs the command.
#
#   scripts/heavy-build.sh cargo test --workspace
#
# Use it for a full Rust build, a full workspace suite or any other multi-GiB build; targeted
# tests (`cargo test -p <crate> <filter>`) need no lock.
# PU_HEAVY_BUILD_LOCK and PU_HEAVY_BUILD_MIN_FREE_GIB override the lock path and the floor.
set -uo pipefail

if [ $# -eq 0 ]; then
  echo "usage: scripts/heavy-build.sh <command> [args...]" >&2
  exit 2
fi

LOCK="${PU_HEAVY_BUILD_LOCK:-$HOME/.pu/heavy-build.lock}"
MIN_FREE_GIB="${PU_HEAVY_BUILD_MIN_FREE_GIB:-10}"

mkdir -p "$(dirname "$LOCK")"

release() {
  if [ "$(cat "$LOCK/pid" 2>/dev/null)" = "$$" ]; then
    rm -rf "$LOCK"
  fi
}

waiting=""
while ! mkdir "$LOCK" 2>/dev/null; do
  holder="$(cat "$LOCK/pid" 2>/dev/null || true)"
  if [ -n "$holder" ] && ! kill -0 "$holder" 2>/dev/null; then
    # The holder exited without releasing the lock (killed): take it over.
    rm -rf "$LOCK"
    continue
  fi
  if [ -z "$waiting" ]; then
    echo "heavy-build: waiting for pid ${holder:-?} ($(cat "$LOCK/command" 2>/dev/null || echo unknown)) to finish" >&2
    waiting=1
  fi
  sleep 5
done
echo "$$" > "$LOCK/pid"
printf '%s ' "$@" > "$LOCK/command"
trap release EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Checked once the lock is held: the build that held it may have used the space.
free_gib="$(df -Pk . | awk 'NR == 2 { print int($4 / 1048576) }')"
if [ "$free_gib" -lt "$MIN_FREE_GIB" ]; then
  echo "heavy-build: refusing, ${free_gib} GiB free here (needs ${MIN_FREE_GIB} GiB). Free space or tell the point guard." >&2
  exit 75
fi

"$@"
