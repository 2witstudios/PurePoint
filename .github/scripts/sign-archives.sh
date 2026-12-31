#!/usr/bin/env bash
# Signs a release's archives and installers with the release key, each into <file>.minisig:
#   sign-archives.sh <file>...
# RELEASE_MINISIGN_KEY holds the key, whose public half install.sh and install.ps1 embed.
# With TRIAL=true (a dry run, which gets no secrets) a key that is made here signs instead, and the
# signatures are taken away again: nobody could check them.
#
# First a key that is made here signs, and install.sh's own check looks at that, with the OpenSSL
# that this machine has. So a new version that does something else stops this before the real key
# is written to disk.
set -euo pipefail

here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
fail() { echo "::error::$*"; exit 1; }

[ $# -gt 0 ] || fail "usage: sign-archives.sh <file>..."
for file in "$@"; do [ -f "$file" ] || fail "$file is not a file"; done

openssl version
by_sh=$(sed -n 's/^RELEASE_PUBLIC_KEY="\(.*\)"$/\1/p' "$repo/scripts/install.sh")
by_ps1=$(sed -n "s/^\$ReleasePublicKey = '\(.*\)'\$/\1/p" "$repo/scripts/install.ps1")
[ -n "$by_sh" ] && [ "$by_sh" = "$by_ps1" ] || fail "scripts/install.sh and scripts/install.ps1 don't embed the same public key"

mkdir "$work/try"
trial=$("$here/minisign.sh" keygen "$work/trial.pem")
printf 'any file\n' > "$work/try/file"
"$here/minisign.sh" sign "$work/trial.pem" "$work/try/file"
"$here/check-signatures.sh" "$work/try" "$trial" || fail "$(openssl version) doesn't sign as install.sh checks it"

if [ "${TRIAL:-}" = true ]; then
  key="$work/trial.pem"
else
  [ -n "${RELEASE_MINISIGN_KEY:-}" ] ||
    fail "RELEASE_MINISIGN_KEY is not set in the release environment. See docs/architecture/distribution.md."
  key="$work/release.pem"
  (umask 077 && printf '%s\n' "$RELEASE_MINISIGN_KEY" > "$key")
  [ "$("$here/minisign.sh" pubkey "$key")" = "$by_sh" ] ||
    fail "RELEASE_MINISIGN_KEY does not match the public key in scripts/install.sh and scripts/install.ps1"
fi
"$here/minisign.sh" sign "$key" "$@"

mkdir "$work/signed"
for file in "$@"; do cp "$file" "$file.minisig" "$work/signed"; done
if [ "${TRIAL:-}" = true ]; then
  "$here/check-signatures.sh" "$work/signed" "$trial"
  for file in "$@"; do rm "$file.minisig"; done
else
  "$here/check-signatures.sh" "$work/signed" "$by_sh"
fi
