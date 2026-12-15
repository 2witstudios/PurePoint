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
set -euo pipefail
exec python3 "$(dirname "$0")/local_gate.py" "$@"
