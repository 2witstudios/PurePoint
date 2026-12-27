#!/usr/bin/env bash
# Fails if a program that people get has one of the switches that tests turn:
#   no-test-switches.sh <pu-engine>...
# They have the daemon keep keys elsewhere, or end in the middle of a step.
# crates/pu-engine/tests/moving_keys.rs checks that a build for tests has them,
# so that this finds what it looks for.
set -euo pipefail

for program in "$@"; do
  for switch in PU_TEST_KEYS PU_TEST_DIES_AFTER; do
    found=0
    grep -aqF "$switch" "$program" || found=$?
    case "$found" in
      0) echo "$program is built for tests: it has $switch" >&2; exit 1 ;;
      1) ;;
      *) echo "$program can't be read" >&2; exit 1 ;;
    esac
  done
done
