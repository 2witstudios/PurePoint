#!/usr/bin/env bash
# Checks each .minisig of a release the two ways a person's machine does, before the release is
# public: with minisign, and with the OpenSSL check of scripts/install.sh itself.
#   check-signatures.sh <dir>
# check-release.mjs has looked before that there is one for every archive and installer.
#   check-signatures.sh <dir> <public key>
# checks with OpenSSL alone, against this key: for sign-archives.sh, where there may be no minisign.
set -euo pipefail

dist="$1"
install="$(cd "$(dirname "$0")/../.." && pwd)/scripts/install.sh"
RELEASE_PUBLIC_KEY=${2:-$(sed -n 's/^RELEASE_PUBLIC_KEY="\(.*\)"$/\1/p' "$install")}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# Its functions from b64decode up to openssl_can_verify: the code that runs on a server.
sed -n '/^b64decode() {$/,/^openssl_can_verify() {$/p' "$install" | sed '$d' > "$tmp/verify.sh"
# Never what comes after them: that would run the installer here.
! grep -qx 'tmp=$(mktemp -d)' "$tmp/verify.sh" ||
  { echo "::error::install.sh has changed: its OpenSSL check can't be taken out of it"; exit 1; }
# shellcheck source=/dev/null
. "$tmp/verify.sh"
declare -F openssl_minisign_verify > /dev/null

shopt -s nullglob
signatures=("$dist"/*.minisig)
if [ ${#signatures[@]} -eq 0 ]; then
  echo "::error::there are no .minisig files, and every release is signed"
  exit 1
fi

failed=0
for signature in "${signatures[@]}"; do
  file="${signature%.minisig}"
  [ $# -gt 1 ] || minisign -Vm "$file" -x "$signature" -P "$RELEASE_PUBLIC_KEY" > /dev/null ||
    { echo "::error::minisign refuses $(basename "$file")"; failed=1; }
  openssl_minisign_verify "$file" "$signature" ||
    { echo "::error::install.sh's OpenSSL check refuses $(basename "$file")"; failed=1; }
done
[ "$failed" = 0 ] || exit 1
with="minisign and OpenSSL accept"
[ $# -eq 1 ] || with="OpenSSL accepts"
echo "$with all ${#signatures[@]} signatures"
