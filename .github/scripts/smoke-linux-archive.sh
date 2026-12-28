#!/usr/bin/env bash
# Installs a release tarball with install.sh into a throwaway home and runs both binaries:
#   smoke-linux-archive.sh <purepoint-*.tar.gz> <version>
# The daemon must start from the installed pu-engine and report the release's version.
set -euo pipefail

archive="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
version="$2"
root="$(cd "$(dirname "$0")/../.." && pwd)"
home="$(mktemp -d)"
bin="$home/.pu/bin"
run() { env -i HOME="$home" SHELL=/bin/sh PATH=/usr/bin:/bin "$@"; }
cleanup() {
  run "$bin/pu" daemon stop >/dev/null 2>&1 || true
  rm -rf "$home" || true
}
trap cleanup EXIT

run PU_ARCHIVE="$archive" sh "$root/scripts/install.sh"
"$root/.github/scripts/no-test-switches.sh" "$bin/pu-engine"
run "$bin/pu" --help >/dev/null
run "$bin/pu" daemon start
health="$(run "$bin/pu" health --json)"
echo "$health"
python3 -c 'import json, sys
found = json.loads(sys.argv[1]).get("daemon_version")
sys.exit(None if found == sys.argv[2] else f"daemon_version is {found}, not {sys.argv[2]}")' "$health" "$version"
