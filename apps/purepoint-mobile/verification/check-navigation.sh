#!/bin/sh
set -eu
module_root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
task_dir=$(mktemp -d /tmp/pi-mobile-navigation-XXXXXX)
trap 'rm -rf "$task_dir"' EXIT HUP INT TERM
cd "$module_root/.."
grep -v '^#' shared/AgentControl/check-sources.txt > "$task_dir/sources"
swiftc -parse-as-library -strict-concurrency=complete -warnings-as-errors -D DEBUG "@$task_dir/sources" "$module_root/verification/NavigationChecks.swift" -o "$task_dir/checks"
"$task_dir/checks"
python3 "$module_root/verification/check-xcode-project.py"
