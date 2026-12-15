"""Route component tests without skipping the required PR status."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path


RUST_ROOT = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml"}
LOCK_HELPER = {"crates/pu-cli/Cargo.toml", "crates/pu-cli/src/bin/point_guard_lock.rs"}
MOBILE = "apps/purepoint-mobile/"
# Cross-client fixtures (C43 mesh errors, mesh devices, machine addresses, ...).
# The macOS, iPhone and bridge tests load them, so a change to one runs them all.
FIXTURES = "docs/reference/fixtures/"
# macOS files the iPhone project compiles (CHAT-3.1: the conversation model;
# C43 and C46: the mesh models, errors, invite and enrolment, and their
# tests), read from its `../purepoint-macos/` references so a new shared
# file is routed without a second list to keep in step.
MOBILE_PROJECT = Path(__file__).resolve().parents[2] / MOBILE / "PurePoint.xcodeproj" / "project.pbxproj"


def mobile_shared_mac(pbxproj_text):
    """Repository paths of the `../purepoint-macos/` files a pbxproj references."""
    return {
        "apps/purepoint-macos/" + path
        for path in re.findall(r'path = "?\.\./purepoint-macos/([^";]+)"?;', pbxproj_text)
    }


MOBILE_SHARED_MAC = mobile_shared_mac(MOBILE_PROJECT.read_text())
RUNTIME_TARGETS = [
    {"runner": "macos-26", "architecture": "arm64"},
    {"runner": "macos-26-intel", "architecture": "x64"},
]


def components(paths, full=False):
    """Decide which jobs run. `full` (push to main, schedule, dispatch) runs everything."""
    if full:
        return {
            "macos": True, "mobile": True, "mobile_swift": True,
            "packaging": True, "release_archive": True, "universal": True,
            "linux_phone": True, "runtime_targets": RUNTIME_TARGETS,
            "crates": True,
        }
    shared = any(
        path in {".github/workflows/macos.yml", ".github/workflows/release-proof.yml", ".github/workflows/release.yml"} or path.startswith((".github/scripts/", "apps/shared/"))
        for path in paths
    )
    packaged_rust = any(path.startswith("crates/") or path in RUST_ROOT for path in paths)
    # Everything the iOS job compiles or runs: the app and its tests, the
    # verification checks, the bridge its trust/machine fixtures start, and
    # the lock helper those fixtures build.
    fixtures = any(path.startswith(FIXTURES) for path in paths)
    mobile_swift = shared or fixtures or any(
        path.startswith((MOBILE + "PurePoint", MOBILE + "verification/", MOBILE + "bridge/"))
        or path in {
            MOBILE + "package.json", MOBILE + "package-lock.json",
            MOBILE + "runtime/verify-simulator-signing.py",
        } | LOCK_HELPER | RUST_ROOT | MOBILE_SHARED_MAC
        for path in paths
    )
    # Inputs staged into the packaged runtime, including the lock helper it
    # signs and launches. Other Rust changes are proven by the ordinary jobs
    # and by full runs on main.
    packaging = shared or any(
        path.startswith((
            ".github/workflows/release", MOBILE + "runtime/", MOBILE + "support/", MOBILE + "docs/",
        ))
        or (path.startswith(MOBILE + "bridge/") and not path.endswith(".test.js"))
        or path in {MOBILE + "package.json", MOBILE + "package-lock.json"} | LOCK_HELPER
        or path.endswith(("/project.pbxproj", "/Package.resolved"))
        for path in paths
    )
    # The Linux phone access payload: everything it stages, the installer
    # that unpacks it, and the pu CLI (`pu phone`) that runs it.
    linux_phone = packaging or any(
        path == "scripts/install.sh"
        or path.startswith(("crates/pu-cli/", "crates/pu-engine/src/engine/fs_ops/"))
        or path in {
            "crates/pu-core/src/private_fs.rs",
            "crates/pu-core/src/protocol/mod.rs",
            "crates/pu-engine/src/engine/fs_ops.rs",
        }
        or path == MOBILE + "verification/check-workspace-placement.js"
        or path in RUST_ROOT
        for path in paths
    )
    return {
        "macos": shared or fixtures or any(
            path.startswith((
                MOBILE + "bridge/", MOBILE + "runtime/", MOBILE + "docs/", MOBILE + "support/",
                "apps/purepoint-macos/",
            )) or path in {MOBILE + "package.json", MOBILE + "package-lock.json"}
            for path in paths
        ) or packaged_rust,
        "mobile": shared or fixtures or packaged_rust or any(path.startswith(MOBILE) for path in paths),
        "mobile_swift": mobile_swift,
        "packaging": packaging,
        # The only pull-request job that builds the macOS app in Release for
        # both architectures and verifies its deep signature.
        "release_archive": packaging or any(path.startswith("apps/purepoint-macos/") for path in paths),
        # The universal proof needs the Intel slice, which pull requests skip.
        "universal": False,
        "linux_phone": linux_phone,
        "runtime_targets": RUNTIME_TARGETS[:1],
        # A step, not a job: the macOS job's run-lifetime proofs (C14) run
        # only when the Rust crates change.
        "crates": packaged_rust,
    }


def changed_paths(event):
    if "pull_request" in event:
        pr = event["pull_request"]
        revisions = [pr["base"]["sha"] + "..." + pr["head"]["sha"]]
    elif event["before"] == "0" * 40:
        return subprocess.check_output(
            ["git", "ls-tree", "-r", "--name-only", "-z", event["after"]]
        ).decode().split("\0")
    else:
        revisions = [event["before"], event["after"]]
    # Include both sides of renames and all files, avoiding GitHub path-filter limits.
    return subprocess.check_output(
        ["git", "diff", "--name-only", "--no-renames", "-z", *revisions, "--"]
    ).decode().split("\0")


CHECKS = (
    ("macos", "macos"),
    ("ipad", "macos"),
    ("release-archive", "release_archive"),
    ("mobile-bridge", "mobile"),
    ("mobile-swift", "mobile_swift"),
    ("runtime-package", "packaging"),
    ("runtime-universal", "universal"),
    ("runtime-rust", "mobile"),
    ("runtime-linux", "linux_phone"),
)


# Components whose jobs run on macOS runners. Shared macOS runners are spent
# once per batch (AOPS-2): pull requests into an integration branch, and draft
# pull requests (an integration branch's standing PR to main), skip them; the
# batch gets them when its PR to main is ready for review, or by a manual run.
MACOS_RUNNER_COMPONENTS = ("macos", "mobile_swift", "packaging", "release_archive", "universal")


def detect(event_name, event_path):
    """Return step outputs; only pull requests are routed by changed paths."""
    if event_name == "pull_request":
        event = json.loads(Path(event_path).read_text())
        flags = components(changed_paths(event))
        pr = event["pull_request"]
        if pr["base"].get("ref", "main") != "main" or pr.get("draft", False):
            flags.update({component: False for component in MACOS_RUNNER_COMPONENTS})
    else:
        flags = components([], full=True)
    return {
        name: json.dumps(value) if name == "runtime_targets" else str(value).lower()
        for name, value in flags.items()
    }


def require_checks(results):
    if results["changes"]["result"] != "success":
        raise ValueError("Changed-component detection did not succeed")
    if results.get("windows-parity", {}).get("result") != "success":
        raise ValueError("Windows parity matrix did not pass")
    if results.get("lint", {}).get("result") != "success":
        raise ValueError("Format and lint did not pass")
    for job, component in CHECKS:
        flag = results["changes"]["outputs"].get(component)
        if flag not in ("true", "false"):
            raise ValueError("Missing component decision: " + component)
        expected = "success" if flag == "true" else "skipped"
        actual = results[job]["result"]
        if actual != expected:
            raise ValueError(f"{job}: expected {expected}, received {actual}")


if __name__ == "__main__":
    if sys.argv[1] == "changes":
        flags = detect(os.environ["GITHUB_EVENT_NAME"], os.environ["GITHUB_EVENT_PATH"])
        with open(os.environ["GITHUB_OUTPUT"], "a") as output:
            for component, value in flags.items():
                print(f"{component}={value}", file=output)
                print(f"{component}: {value}")
    elif sys.argv[1] == "gate":
        require_checks(json.loads(os.environ["CI_RESULTS"]))
        print("Every applicable build and test job passed.")
    else:
        raise SystemExit("Usage: ci.py changes|gate")
