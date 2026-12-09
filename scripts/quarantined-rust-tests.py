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
"""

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
    """Map each quarantined fn name to its one exact test path; collect the problems."""
    paths, problems = [], []
    for name in names:
        matches = sorted({path for path in listed if path.rsplit("::", 1)[-1] == name})
        if not matches:
            problems.append(f"{name}: not compiled on this platform, so it did not run")
        elif len(matches) > len([n for n in names if n == name]):
            problems.append(f"{name}: ambiguous, also names {matches}; rename the test")
        else:
            paths.extend(matches)
    return sorted(set(paths)), problems


def main(argv):
    tests = list(quarantined())
    for crate, name, code in tests:
        print(f"{code}\t{crate}\t{name}")
    if not tests:
        print("No quarantined Rust tests.")
    if "--run" not in argv:
        return 0
    problems = []
    for crate in sorted({crate for crate, _, _ in tests}):
        names = [name for c, name, _ in tests if c == crate]
        paths, unresolved = resolve(names, ignored_tests(crate))
        problems += [f"{crate}: {problem}" for problem in unresolved]
        if not paths:
            continue
        command = ["cargo", "test", "-p", crate, "--", "--ignored", "--exact", *paths]
        print("+", " ".join(command), flush=True)
        run = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
        sys.stdout.write(run.stdout)
        sys.stderr.write(run.stderr)
        for path in paths:
            if f"test {path} ... ok" not in run.stdout:
                problems.append(f"{crate}: {path} did not pass")
    for problem in problems:
        print("QUARANTINE:", problem)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
