#!/usr/bin/env python3
"""Run the quarantined Rust tests (AOPS-3).

A quarantined test carries `#[ignore = "MESH-ISSUE.n: reason"]` (any `EPIC-ISSUE.n:` code).
Plain `cargo test -- --ignored` would also run the other ignored tests (the perf suite,
subprocess-only helpers, tests that need a real CLI), so this finds the quarantined ones and
runs only those, per crate.

  python3 scripts/quarantined-rust-tests.py          # list them
  python3 scripts/quarantined-rust-tests.py --run    # cargo test -p <crate> -- --ignored <names>
"""

import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
QUARANTINE = re.compile(r'#\[ignore\s*=\s*"([A-Z][A-Z0-9]*-ISSUE\.\d+): [^"]+"\]')
TEST_FN = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")


def quarantined(root=ROOT):
    """Yield (crate, test name, issue code) for every quarantined test under crates/."""
    for path in sorted((root / "crates").glob("*/**/*.rs")):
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
            yield path.relative_to(root / "crates").parts[0], name, match[1]


def main(argv):
    tests = list(quarantined())
    for crate, name, code in tests:
        print(f"{code}\t{crate}\t{name}")
    if not tests:
        print("No quarantined Rust tests.")
    if "--run" not in argv:
        return 0
    failed = []
    for crate in sorted({crate for crate, _, _ in tests}):
        names = [name for c, name, _ in tests if c == crate]
        # Filters match by substring of the test path; every quarantined name is passed.
        command = ["cargo", "test", "-p", crate, "--", "--ignored", *names]
        print("+", " ".join(command), flush=True)
        if subprocess.call(command, cwd=ROOT) != 0:
            failed.append(crate)
    if failed:
        print("Quarantined tests still failing in: " + ", ".join(failed))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
