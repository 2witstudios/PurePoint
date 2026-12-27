#!/usr/bin/env bash
# Starts the daemon inside a built app in a throwaway home and checks its version:
#   smoke-macos-app.sh <PurePoint.app> <version>
# Remote updates compare that version with the release's (engine/machine_update.rs).
set -euo pipefail

bin="$(cd "$1/Contents/MacOS" && pwd)"
version="$2"
# Under /tmp: a socket's path has to stay short.
home="$(mktemp -d /tmp/pu-smoke.XXXXXX)"
run() { env -i HOME="$home" SHELL=/bin/sh PATH=/usr/bin:/bin "$@"; }
cleanup() {
  run "$bin/pu" daemon stop >/dev/null 2>&1 || true
  rm -rf "$home" || true
}
trap cleanup EXIT

"$(dirname "$0")/no-test-switches.sh" "$bin/pu-engine"
run "$bin/pu" daemon start
health="$(run "$bin/pu" health --json)"
echo "$health"
python3 -c 'import json, sys
found = json.loads(sys.argv[1]).get("daemon_version")
sys.exit(None if found == sys.argv[2] else f"daemon_version is {found}, not {sys.argv[2]}")' "$health" "$version"
