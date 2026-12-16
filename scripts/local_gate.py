"""Local stand-ins for the CI jobs that run on macOS runners (see local-gate.sh).

Which lanes run comes from CI's own routing: `components()` in
.github/scripts/ci.py ("Changed components"), and the Windows App
workflow's `paths:` filter. Each lane runs the same workflow steps CI does,
read from the workflow files by step name, plus local substitutes where a
CI step can't run here as written (a throwaway CARGO_TARGET_DIR, an
xcodebuild of the macOS app).
"""

import argparse
import os
import re
import shlex
import signal
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / ".github" / "scripts"))
from ci import components  # noqa: E402  (CI's own path routing)

WORKFLOWS = ROOT / ".github" / "workflows"
HEAVY = str(ROOT / "scripts" / "heavy-build.sh")
# Never run here: it builds the macOS app, whose build phase replaces the
# pu-engine binary the daemon runs from (AGENTS.md).
MACOS_APP_PROJECT = "purepoint-macos.xcodeproj"
LOCK_HELPER = "cargo build --locked -p pu-cli --bin pu-point-guard-lock"
# heavy-build.sh's exit when it refuses to start: under its free-disk floor.
HEAVY_REFUSED = 75


def load(workflow):
    import yaml  # only the gate needs it; CI's ci.py does not

    return yaml.safe_load((WORKFLOWS / workflow).read_text())


def job_steps(workflow, job):
    return load(workflow)["jobs"][job]


def step(workflow, job, name):
    """A `run:` step of `job`, by its name (or, unnamed, its command)."""
    spec = job_steps(workflow, job)
    for s in spec["steps"]:
        if s.get("name") == name or (s.get("name") is None and s.get("run", "").strip() == name):
            cwd = s.get("working-directory") or spec.get("defaults", {}).get("run", {}).get("working-directory") or "."
            return {"label": name, "run": s["run"], "cwd": cwd, "env": s.get("env", {})}
    raise SystemExit(f"local-gate: no step {name!r} in {workflow} job {job}")


def local(label, run, cwd=".", heavy=False):
    return {"label": label, "run": run, "cwd": cwd, "env": {}, "heavy": heavy}


# ---- Which lanes ----


def github_glob(pattern):
    """A GitHub `paths:` filter pattern as a regex: `**` crosses `/`, `*` doesn't."""
    out = ""
    i = 0
    while i < len(pattern):
        if pattern.startswith("**", i):
            out += ".*"
            i += 2
        elif pattern[i] == "*":
            out += "[^/]*"
            i += 1
        else:
            out += re.escape(pattern[i])
            i += 1
    return re.compile(out + r"\Z")


def windows_app_paths():
    spec = load("windows-app.yml")
    triggers = spec.get("on", spec.get(True))  # PyYAML reads a bare `on:` as True
    return [github_glob(p) for p in triggers["pull_request"]["paths"]]


def lanes_for(paths):
    flags = components(paths)
    windows = any(rx.match(p) for p in paths for rx in windows_app_paths())
    return {
        "rust": flags["crates"],
        "windows": windows,
        "macos": flags["macos"],
        "mobile_swift": flags["mobile_swift"],
    }


def changed_paths(base):
    """Everything that differs from `base`'s merge base: commits, the working
    tree and untracked files, as a pull request from here would carry them."""
    merge_base = git("merge-base", base, "HEAD")
    tracked = git("diff", "--name-only", "--no-renames", merge_base).splitlines()
    untracked = git("ls-files", "--others", "--exclude-standard").splitlines()
    return sorted(set(p for p in tracked + untracked if p))


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, text=True).strip()


# ---- What each lane runs ----


def lane_steps(lane):
    mac = "macos.yml"
    if lane == "rust":
        # The macOS runner runs the engine_state proofs; Linux and Windows run
        # the rest. Here: the whole workspace, under the host's build lock.
        return [local("cargo test --workspace --all-targets", "cargo test --locked --workspace --all-targets", heavy=True)]
    if lane == "windows":
        win = "windows-app.yml"
        return [
            step(mac, "windows-parity", "node scripts/check-parity-matrix.mjs --no-todo"),
            step(mac, "windows-parity", "node --test scripts/check-parity-matrix.test.mjs"),
            step(win, "build", "npm ci --ignore-scripts"),
            step(win, "build", "Protocol TypeScript types are up to date"),
            step(win, "build", "npm run typecheck"),
            step(win, "build", "npm run lint"),
            step(win, "build", "npm test"),
        ]
    if lane == "macos":
        platform = "$(xcrun --show-sdk-platform-path)"
        return [
            # The UI-test target imports only XCTest, so it typechecks alone.
            local(
                "swiftc -typecheck macOS UI tests",
                f"swiftc -typecheck -sdk \"$(xcrun --show-sdk-path)\" -F \"{platform}/Developer/Library/Frameworks\" "
                f"-I \"{platform}/Developer/usr/lib\" apps/purepoint-macos/purepoint-macosUITests/*.swift",
            ),
            local("npm ci (mobile bridge)", "npm ci --ignore-scripts --prefix apps/purepoint-mobile"),
            step(mac, "macos", "Check shared actual phone and desktop Point Guard integration"),
            step(mac, "macos", "Check managed Point Guard service model"),
            step(mac, "macos", "Check pane-local Point Guard conversation sidebar"),
            step(mac, "macos", "Check app bundle seal before bridge launch"),
            step(mac, "macos", "Check native agent signal policy, wire and routing"),
        ]
    if lane == "mobile_swift":
        job = "mobile-swift"
        return [
            step(mac, job, "npm ci --ignore-scripts"),
            step(mac, job, "Shared chat Markdown parser tests"),
            step(mac, job, "Shared agent chat tests (composer, highlighter, tokens)"),
            step(mac, job, "Shared push sources (preview decryption, registration, extension typecheck)"),
            step(mac, job, "Swift domain and recovery checks"),
            step(mac, job, "Prepare pinned iPhone tree-sitter grammars"),
            step(mac, job, "Resolve pinned iOS Swift packages"),
            dict(step(mac, job, "iOS simulator tests"), heavy=True),
        ]
    raise ValueError(lane)


LANES = ("rust", "windows", "macos", "mobile_swift")
NEEDS_LOCK_HELPER = {"macos", "mobile_swift"}


# ---- Running ----


def runner_temp():
    """This run's scratch (SwiftPM checkouts, derived data, logs): the
    directory local-gate.sh made and removes on exit."""
    scratch = os.environ.get("LOCAL_GATE_SCRATCH")
    if not scratch:
        raise SystemExit("local-gate: run scripts/local-gate.sh, which owns the scratch directory")
    path = Path(scratch)
    (path / "logs").mkdir(parents=True, exist_ok=True)
    return path


def tail(log, lines=40):
    """The end of a step's log, for the summary: the log itself goes with the scratch."""
    try:
        text = log.read_text(errors="replace").splitlines()
    except OSError:
        return []
    return text[-lines:]


def target_dir():
    """The worktree's own cargo target directory (never a new one)."""
    import json

    meta = subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--no-deps"], cwd=ROOT)
    return json.loads(meta)["target_directory"]


def run(item, env, log):
    if MACOS_APP_PROJECT in item["run"]:
        raise SystemExit(f"local-gate: refusing {item['label']!r}: it builds the macOS app")
    command = item["run"]
    if item.get("heavy"):
        command = f"{shlex.quote(HEAVY)} bash -eo pipefail -c {shlex.quote(command)}"
    step_env = dict(env, **{k: str(v) for k, v in item["env"].items() if "${{" not in str(v)})
    started = time.monotonic()
    with open(log, "w") as out:
        # Its own process group, so a stopped gate ends the whole step (npm,
        # xcodebuild, cargo), not just its shell.
        proc = subprocess.Popen(
            ["bash", "-eo", "pipefail", "-c", command],
            cwd=ROOT / item["cwd"],
            env=step_env,
            stdout=out,
            stderr=subprocess.STDOUT,
            start_new_session=True,
        )
        try:
            code = proc.wait()
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()
    return code, time.monotonic() - started


def uncommitted() -> list[str]:
    """`git status --porcelain` lines: tracked changes and untracked, unignored files."""
    return [line for line in git("status", "--porcelain").splitlines() if line.strip()]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("base", help="the ref a pull request would merge into, e.g. origin/main")
    parser.add_argument("--lanes", help="comma-separated lanes to run instead of the routed ones: " + ",".join(LANES))
    parser.add_argument("--dry-run", action="store_true", help="print the plan, run nothing")
    args = parser.parse_args()
    # Stopped by local-gate.sh (or Ctrl-C): unwind, so the running step's group is ended.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))

    paths = changed_paths(args.base)
    routed = lanes_for(paths)
    chosen = args.lanes.split(",") if args.lanes else [lane for lane in LANES if routed[lane]]
    for lane in chosen:
        if lane not in LANES:
            raise SystemExit(f"local-gate: unknown lane {lane!r}")

    head = git("rev-parse", "--short", "HEAD")
    unclean = uncommitted()
    if unclean and not args.dry_run:
        # A PASS names a commit, so it must be that commit's tree: an uncommitted Cargo.lock
        # once let `cargo --locked` pass here while CI refused the commit (16a25775).
        raise SystemExit(
            f"local-gate: refusing, the tree is not {head}; commit or remove these first:\n  "
            + "\n  ".join(unclean)
        )
    print(f"local-gate: {head} against {args.base} ({len(paths)} changed paths)")
    print("routed: " + ", ".join(f"{lane}={'yes' if routed[lane] else 'no'}" for lane in LANES))

    plan = [(lane, item) for lane in chosen for item in lane_steps(lane)]
    if args.dry_run:
        for lane, item in plan:
            print(f"  {lane:13} {item['label']}")
        return 0

    target = target_dir()
    temp = runner_temp()
    env = dict(os.environ, RUNNER_TEMP=str(temp), CI="true")
    if NEEDS_LOCK_HELPER & set(chosen):
        plan.insert(0, ("setup", local("pu-point-guard-lock helper", LOCK_HELPER)))
        env["POINT_GUARD_LOCK_HELPER_PATH"] = f"{target}/debug/pu-point-guard-lock"
        env["PP_WORKSPACE_FILES_EVIDENCE"] = str(temp / "macos-diagnostics" / "sidebar" / "fixture")
        (temp / "macos-diagnostics" / "sidebar").mkdir(parents=True, exist_ok=True)

    results = []
    for n, (lane, item) in enumerate(plan):
        log = temp / "logs" / f"{n:02d}-{lane}-{re.sub(r'[^A-Za-z0-9]+', '-', item['label'])[:60]}.log"
        print(f"... {lane}: {item['label']}", flush=True)
        code, seconds = run(item, env, log)
        results.append((lane, item["label"], code, seconds, log))

    failed = [r for r in results if r[2] not in (0, HEAVY_REFUSED)]
    blocked = [r for r in results if r[2] == HEAVY_REFUSED]
    verdict = "FAIL" if failed else "BLOCKED" if blocked else "PASS"
    print()
    print(f"LOCAL GATE {verdict}: {head} against {args.base}")
    if not chosen:
        print("  no macOS-runner, Windows or Rust lane is routed for these paths")
    for lane, label, code, seconds, log in results:
        status = "PASS" if code == 0 else "BLOCKED" if code == HEAVY_REFUSED else "FAIL"
        print(f"  {status:7} {lane:13} {label} ({seconds:.0f}s)")
    for lane in LANES:
        if lane not in chosen:
            print(f"  skip    {lane:13} not routed")
    for lane, label, _, _, log in failed + blocked:
        print()
        print(f"--- {lane}: {label} (last lines of its log)")
        for line in tail(log):
            print(f"    {line}")
    if blocked:
        print("  BLOCKED: heavy-build.sh refused: under 10 GiB free on this host; rerun once there is room")
    return 1 if failed or blocked else 0


if __name__ == "__main__":
    sys.exit(main())
