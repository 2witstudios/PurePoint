#!/usr/bin/env bash
# Runs locally what the backed-up macOS runners would, for the paths changed since <base>
# (plan §10, "Merge without queued CI"), and prints one PASS/FAIL summary to paste when
# reporting a PR ready.
#
#   scripts/local-gate.sh origin/main
#   scripts/local-gate.sh origin/main --dry-run           # the plan only
#   scripts/local-gate.sh origin/main --lanes macos,rust  # override the routing
#
# Routing is CI's own: ci.py's components() and the Windows App workflow's paths. Lanes:
# rust (full workspace suite via heavy-build.sh), windows (parity, protocol types, tsc,
# lint, vitest), macos (UI-test typecheck and the verification check-* harnesses) and
# mobile_swift (the mobile-swift job, iOS simulator tests included, via the mobile project
# only). It never builds the macOS app.
#
# Like heavy-build.sh, under PU_HEAVY_BUILD_MIN_FREE_GIB (10) GiB free it trims idle
# worktree targets (scripts/trim_targets.py) and, if still under, refuses with 75 (BLOCKED). Its scratch (SwiftPM checkouts, derived data, logs) is one fresh
# directory, removed on every exit; failing steps' log tails are printed in the summary.
set -euo pipefail

dry_run=0
for arg in "$@"; do
  [ "$arg" = "--dry-run" ] && dry_run=1
done

if [ "$dry_run" = 0 ]; then
  min_free_gib="${PU_HEAVY_BUILD_MIN_FREE_GIB:-10}"
  free_gib() { df -Pk "$(dirname "$0")" 2>/dev/null | awk 'NR == 2 { print int($4 / 1048576) }'; }
  free_gib="$(free_gib)"
  if [ -n "$free_gib" ] && [ "$free_gib" -lt "$min_free_gib" ] 2>/dev/null; then
    echo "local-gate: ${free_gib} GiB free here (needs ${min_free_gib} GiB); trimming idle worktree targets" >&2
    python3 "$(dirname "$0")/trim_targets.py" local-gate || true
    free_gib="$(free_gib)"
  fi
  case "$free_gib" in
    '' | *[!0-9]*)
      echo "LOCAL GATE BLOCKED: could not read free disk space here" >&2
      exit 75
      ;;
  esac
  if [ "$free_gib" -lt "$min_free_gib" ]; then
    echo "LOCAL GATE BLOCKED: ${free_gib} GiB free here (needs ${min_free_gib} GiB). Free space or tell the point guard." >&2
    exit 75
  fi
fi

scratch="$(mktemp -d "${TMPDIR:-/tmp}/pu-local-gate.XXXXXX")"
child=""
cleanup() {
  set +e  # a killed child's status must not stop the removal below
  if [ -n "$child" ]; then
    kill -TERM "$child" 2>/dev/null
    wait "$child" 2>/dev/null
  fi
  rm -rf "$scratch"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# A waited-on child, not exec: the traps must outlive it, and `wait` (unlike a foreground
# command) lets a signal's trap run at once.
LOCAL_GATE_SCRATCH="$scratch" python3 "$(dirname "$0")/local_gate.py" "$@" &
child=$!
status=0
wait "$child" || status=$?
child=""
exit "$status"
