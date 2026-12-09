#!/bin/sh
# Standalone proof for apps/shared/Notifications without the app build: the shared push
# sources compile for macOS and iOS (and the Notification Service Extension's entry point
# with its flag), and open the daemon's own sealed vector.
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
repo=$(CDPATH= cd -- "$here/../../.." && pwd)
out=$(mktemp -d "${TMPDIR:-/tmp}/purepoint-push-check.XXXXXX")
trap 'rm -rf "$out"' EXIT HUP INT TERM
shared="$here/PushPayload.swift $here/PushKeys.swift $here/PushDevice.swift"
flags="-swift-version 5 -default-isolation MainActor -strict-concurrency=complete -warnings-as-errors"
# shellcheck disable=SC2086
xcrun swiftc $flags -parse-as-library $shared "$here/checks/PushChecks.swift" -o "$out/checks"
"$out/checks" "$repo/crates/pu-engine/src/push/seal_vector.txt" "$repo/crates/pu-engine/src/push/seal_vector_key.txt"
sdk=$(xcrun --sdk iphonesimulator --show-sdk-path)
# shellcheck disable=SC2086
xcrun --sdk iphonesimulator swiftc -typecheck $flags -parse-as-library -sdk "$sdk" -target arm64-apple-ios26.0-simulator \
  -D PUREPOINT_PUSH_EXTENSION $shared "$here/NotificationService.swift"
echo "push sources typecheck for iOS"
