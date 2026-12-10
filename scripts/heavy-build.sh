#!/usr/bin/env bash
# One heavy build per host (AOPS-5). Takes the host lock under ~/.pu/, waits while another
# heavy build holds it, refuses to start with less than 10 GiB free, then runs the command.
#
#   scripts/heavy-build.sh cargo test --workspace
#
# Use it for a full Rust build, a full workspace suite or any other multi-GiB build; targeted
# tests (`cargo test -p <crate> <filter>`) need no lock.
# PU_HEAVY_BUILD_LOCK and PU_HEAVY_BUILD_MIN_FREE_GIB override the lock path and the floor.
#
# The lock is a kernel flock on an open file, inherited by the command: it is released only
# when the wrapper and everything it started have exited, so a killed wrapper never leaves a
# stale lock, and an orphaned build keeps holding it. Commands run under it see
# PU_HEAVY_BUILD_HELD=<wrapper pid>, so nested calls pass through.
set -uo pipefail

if [ $# -eq 0 ]; then
  echo "usage: scripts/heavy-build.sh <command> [args...]" >&2
  exit 2
fi

# Re-entrant: a command run under the lock (npm test, whose helper build calls this script
# again) already holds it, so a nested call runs straight through: no second lock, which
# would wait forever on its own holder, and no second disk check. The marker counts only
# while the wrapper that set it is alive, so a stale exported value never bypasses the lock.
if [ -n "${PU_HEAVY_BUILD_HELD:-}" ] && kill -0 "$PU_HEAVY_BUILD_HELD" 2>/dev/null; then
  exec "$@"
fi

LOCK="${PU_HEAVY_BUILD_LOCK:-$HOME/.pu/heavy-build.lock}"
MIN_FREE_GIB="${PU_HEAVY_BUILD_MIN_FREE_GIB:-10}"

mkdir -p "$(dirname "$LOCK")"
exec 9>>"$LOCK"

flock_fd9() {
  python3 -c 'import fcntl, sys
try:
    fcntl.flock(9, fcntl.LOCK_EX | (fcntl.LOCK_NB if sys.argv[1] == "try" else 0))
except BlockingIOError:
    sys.exit(1)' "$1"
}

if ! flock_fd9 try; then
  echo "heavy-build: waiting for: $(cat "$LOCK.holder" 2>/dev/null || echo 'another heavy build')" >&2
  flock_fd9 wait || exit 1
fi
printf 'pid %s: %s\n' "$$" "$*" > "$LOCK.holder"

# Checked once the lock is held: the build that held it may have used the space.
free_gib="$(df -Pk . 2>/dev/null | awk 'NR == 2 { print int($4 / 1048576) }')"
case "$free_gib" in
  '' | *[!0-9]*)
    echo "heavy-build: refusing, could not read free disk space here" >&2
    exit 75
    ;;
esac
if [ "$free_gib" -lt "$MIN_FREE_GIB" ]; then
  echo "heavy-build: refusing, ${free_gib} GiB free here (needs ${MIN_FREE_GIB} GiB). Free space or tell the point guard." >&2
  exit 75
fi

export PU_HEAVY_BUILD_HELD=$$
"$@" &
child=$!
trap 'kill -TERM "$child" 2>/dev/null; wait "$child"; exit 143' TERM
# A background child ignores SIGINT in a non-interactive shell, so it gets TERM.
trap 'kill -TERM "$child" 2>/dev/null; wait "$child"; exit 130' INT
wait "$child"
