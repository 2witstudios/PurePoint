#!/usr/bin/env python3
"""Run the quarantined Rust tests (AOPS-3).

A quarantined test carries `#[ignore = "MESH-ISSUE.n: reason"]` (any `EPIC-ISSUE.n:` code)
and lives under crates/. Plain `cargo test -- --ignored` would also run the other ignored
tests (the perf suite, subprocess-only helpers, tests that need a real CLI), so this finds
the quarantined ones, resolves each to its exact test path with `--list`, and runs only those
with `--exact`. A quarantined test passes only if it ran and reported ok: one compiled out on
this platform, or one the scan cannot resolve, fails the run instead of looking fixed.

  python3 scripts/quarantined-rust-tests.py          # list them
  python3 scripts/quarantined-rust-tests.py --run    # run them
  … --run --report <file.json>      # one platform of the nightly: compiled-out tests are absent
  … --check-reports <dir>           # fail any test no platform's report ran
"""

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
QUARANTINE = re.compile(r'#\[ignore\s*=\s*"([A-Z][A-Z0-9]*-ISSUE\.\d+): [^"]+"\]')
TEST_FN = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")
# Rust outside the root workspace (the Tauri app); the nightly run cannot reach it.
OTHER_RUST = ("apps",)


def markers(directory):
    """Yield (path, line number, test name, issue code) for each quarantine marker."""
    for path in sorted(directory.glob("**/*.rs")):
        if "target" in path.parts or "node_modules" in path.parts:
            continue
        lines = path.read_text(encoding="utf-8").split("\n")
        for index, line in enumerate(lines):
            match = QUARANTINE.search(line)
            if not match:
                continue
            name = next(
                (m[1] for m in map(TEST_FN.search, lines[index + 1:index + 8]) if m), None
            )
            if name is None:
                raise SystemExit(f"{path}:{index + 1}: no test function after the quarantine")
            yield path, index + 1, name, match[1]


def quarantined(root=ROOT):
    """Yield (crate, test name, issue code) for every quarantined test under crates/."""
    for other in OTHER_RUST:
        for path, line, _, _ in markers(root / other):
            raise SystemExit(
                f"{path}:{line}: Rust quarantine markers are supported under crates/ only"
            )
    for path, _, name, code in markers(root / "crates"):
        yield path.relative_to(root / "crates").parts[0], name, code


def ignored_tests(crate):
    """Every ignored test path in the crate, as `cargo test -- --list --ignored` prints it."""
    output = subprocess.run(
        ["cargo", "test", "-p", crate, "--", "--list", "--ignored"],
        cwd=ROOT, check=True, capture_output=True, text=True,
    ).stdout
    return [line[: -len(": test")] for line in output.splitlines() if line.endswith(": test")]


def resolve(names, listed):
    """Map each quarantined fn name to its exact test path.

    Returns (paths, absent names, problems): a name with no ignored test on this
    platform is absent (compiled out here); one naming several tests is a problem.
    """
    paths, absent, problems = [], [], []
    for name in names:
        matches = sorted({path for path in listed if path.rsplit("::", 1)[-1] == name})
        if not matches:
            absent.append(name)
        elif len(matches) > len([n for n in names if n == name]):
            problems.append(f"{name}: ambiguous, also names {matches}; rename the test")
        else:
            paths.extend(matches)
    return sorted(set(paths)), absent, problems


def option(argv, flag):
    return argv[argv.index(flag) + 1] if flag in argv else None


def check_reports(tests, directory):
    """Fail any quarantined test that no platform's run compiled (the nightly's last job)."""
    ran = set()
    for report in Path(directory).glob("**/*.json"):
        ran |= {key for key, state in json.loads(report.read_text()).items() if state != "absent"}
    missing = [f"{crate}: {name}" for crate, name, _ in tests if f"{crate}::{name}" not in ran]
    for test in missing:
        print("QUARANTINE: not compiled on any nightly platform, so it never ran:", test)
    return 1 if missing else 0


def main(argv):
    tests = list(quarantined())
    for crate, name, code in tests:
        print(f"{code}\t{crate}\t{name}")
    if not tests:
        print("No quarantined Rust tests.")
    if "--check-reports" in argv:
        return check_reports(tests, option(argv, "--check-reports"))
    if "--run" not in argv:
        return 0
    # With --report, a test compiled out on this platform is recorded as absent rather
    # than failed: the nightly runs each platform and --check-reports requires one run.
    report_path = option(argv, "--report")
    states, problems = {}, []
    for crate in sorted({crate for crate, _, _ in tests}):
        names = [name for c, name, _ in tests if c == crate]
        paths, absent, unresolved = resolve(names, ignored_tests(crate))
        problems += [f"{crate}: {problem}" for problem in unresolved]
        for name in absent:
            states[f"{crate}::{name}"] = "absent"
            if report_path is None:
                problems.append(f"{crate}: {name}: not compiled on this platform, so it did not run")
        if not paths:
            continue
        command = ["cargo", "test", "-p", crate, "--", "--ignored", "--exact", *paths]
        print("+", " ".join(command), flush=True)
        run = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
        sys.stdout.write(run.stdout)
        sys.stderr.write(run.stderr)
        for path in paths:
            passed = f"test {path} ... ok" in run.stdout
            states[f"{crate}::{path.rsplit('::', 1)[-1]}"] = "ok" if passed else "failed"
            if not passed:
                problems.append(f"{crate}: {path} did not pass")
    if report_path:
        Path(report_path).write_text(json.dumps(states, indent=2, sort_keys=True))
    for problem in problems:
        print("QUARANTINE:", problem)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
