#!/usr/bin/env bash
# One heavy build per host (AOPS-5). Takes the host lock under ~/.pu/, waits while another
# heavy build holds it, then runs the command. Under 10 GiB free it first trims idle worktree
# targets (scripts/trim_targets.py, MESH-ISSUE.70) and refuses if that is not enough.
#
#   scripts/heavy-build.sh cargo test --workspace
#
# Use it for a full Rust build, a full workspace suite or any other multi-GiB build; targeted
# tests (`cargo test -p <crate> <filter>`) need no lock.
# PU_HEAVY_BUILD_LOCK and PU_HEAVY_BUILD_MIN_FREE_GIB override the lock path and the floor.
#
# The lock is a kernel flock on an open file that only this wrapper's shell holds: the command
# runs with that descriptor closed, so the lock is released when the wrapper exits, even if the
# command left background processes behind (MESH-ISSUE.72: orphaned git-daemons from a
# workspace suite held it for 30 minutes), and a killed wrapper never leaves a stale lock.
# Commands run under it see PU_HEAVY_BUILD_HELD=<wrapper pid>, so nested calls pass through.
set -uo pipefail

if [ $# -eq 0 ]; then
  echo "usage: scripts/heavy-build.sh <command> [args...]" >&2
  exit 2
fi

LOCK="${PU_HEAVY_BUILD_LOCK:-$HOME/.pu/heavy-build.lock}"
MIN_FREE_GIB="${PU_HEAVY_BUILD_MIN_FREE_GIB:-10}"

# Whether the lock file is held right now: a try-lock on a fresh open of it fails.
lock_is_held() {
  [ -e "$LOCK" ] || return 1
  python3 -c 'import fcntl, sys
with open(sys.argv[1], "a") as f:
    try:
        fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        sys.exit(0)
sys.exit(1)' "$LOCK"
}

# Re-entrant: a command run under the lock (npm test, whose helper build calls this script
# again) already holds it, so a nested call runs straight through: no second lock, which
# would wait forever on its own holder, and no second disk check. The marker counts only
# while it names a live heavy-build.sh and the lock is really held: a stale exported value,
# or one whose pid the system has since given to another process, never bypasses the lock
# or the disk floor.
if [ -n "${PU_HEAVY_BUILD_HELD:-}" ] && kill -0 "$PU_HEAVY_BUILD_HELD" 2>/dev/null \
  && case "$(ps -o command= -p "$PU_HEAVY_BUILD_HELD" 2>/dev/null)" in *heavy-build.sh*) true ;; *) false ;; esac \
  && lock_is_held; then
  exec "$@"
fi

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

# Checked once the lock is held: the build that held it may have used the space. Under the
# floor, idle worktree targets are trimmed first (never one a cargo or rustc is using).
free_gib() { df -Pk . 2>/dev/null | awk 'NR == 2 { print int($4 / 1048576) }'; }
free_gib="$(free_gib)"
if [ -n "$free_gib" ] && [ "$free_gib" -lt "$MIN_FREE_GIB" ] 2>/dev/null; then
  echo "heavy-build: ${free_gib} GiB free here (needs ${MIN_FREE_GIB} GiB); trimming idle worktree targets" >&2
  python3 "$(dirname "$0")/trim_targets.py" heavy-build || true
  free_gib="$(free_gib)"
fi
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
# fd 9 closed: nothing the command starts can keep the lock after the wrapper is gone.
"$@" 9>&- &
child=$!
trap 'kill -TERM "$child" 2>/dev/null; wait "$child"; exit 143' TERM
# A background child ignores SIGINT in a non-interactive shell, so it gets TERM.
trap 'kill -TERM "$child" 2>/dev/null; wait "$child"; exit 130' INT
wait "$child"
