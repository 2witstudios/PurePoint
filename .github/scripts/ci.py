"""Route component tests without skipping the required PR status."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path


RUST_ROOT = {"Cargo.toml", "Cargo.lock", "rust-toolchain.toml"}
MOBILE = "apps/purepoint-mobile/"
# Cross-client fixtures (C43 mesh errors, mesh devices, machine addresses, ...).
# The macOS, iPhone and Rust tests load them, so a change to one runs them all.
FIXTURES = "docs/reference/fixtures/"
# The address rule's shared table: pu-core compiles it in and the iPhone tests read it.
ADDRESS_RULE = MOBILE + "address-rule/"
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


def components(paths, full=False):
    """Decide which jobs run. `full` (push to main, schedule, dispatch) runs everything."""
    if full:
        return {"macos": True, "mobile_swift": True, "release_archive": True, "crates": True, "rust": True}
    shared = any(
        path in {".github/workflows/macos.yml", ".github/workflows/release-proof.yml", ".github/workflows/release.yml"} or path.startswith((".github/scripts/", "apps/shared/"))
        for path in paths
    )
    crates = any(path.startswith("crates/") or path in RUST_ROOT for path in paths)
    fixtures = any(path.startswith(FIXTURES) for path in paths)
    address_rule = any(path.startswith(ADDRESS_RULE) for path in paths)
    macos_app = any(path.startswith("apps/purepoint-macos/") for path in paths)
    return {
        "macos": shared or fixtures or macos_app or crates,
        # Everything the iOS job compiles or runs: the app and its tests, and
        # the verification checks.
        "mobile_swift": shared or fixtures or address_rule or any(
            path.startswith((MOBILE + "PurePoint", MOBILE + "verification/")) or path in MOBILE_SHARED_MAC
            for path in paths
        ),
        # The only pull-request job that builds the macOS app in Release for
        # both architectures and verifies its deep signature.
        "release_archive": shared or macos_app,
        # A step, not a job: the macOS job's run-lifetime proofs (C14) run
        # only when the Rust crates change.
        "crates": crates,
        "rust": shared or fixtures or address_rule or crates,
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
    ("mobile-swift", "mobile_swift"),
    ("rust-tests", "rust"),
)


# Components whose jobs run on macOS runners. Shared macOS runners are spent
# once per batch (AOPS-2): pull requests into an integration branch, and draft
# pull requests (an integration branch's standing PR to main), skip them; the
# batch gets them when its PR to main is ready for review, or by a manual run.
MACOS_RUNNER_COMPONENTS = ("macos", "mobile_swift", "release_archive")


def holds_back_mac(pr):
    """Whether a pull request gets no macOS runner yet: a draft, or not into main."""
    return pr["base"].get("ref", "main") != "main" or pr.get("draft", False)


def current(pr):
    """The pull request with its draft state and base as they are now.

    A push right before "Ready for review" can start its run last, with the draft
    state from before. That run replaces the ready one, and took the pull request
    to green without its macOS jobs (#829). A rerun has the same old event.
    """
    path = f"repos/{os.environ['GITHUB_REPOSITORY']}/pulls/{pr['number']}"
    now = json.loads(subprocess.check_output(["gh", "api", path]))
    if not isinstance(now.get("draft"), bool):
        raise ValueError("GitHub did not say whether the pull request is a draft")
    return {**pr, "draft": now["draft"], "base": {"ref": now["base"]["ref"], "sha": now["base"]["sha"]}}


def detect(event_name, event_path):
    """Return step outputs; only pull requests are routed by changed paths.

    `mac_held_back`: the pull request will need macOS jobs that this run leaves
    out. Such a run doesn't report under the required check's name, or its green
    would stand for the full run's until that one ends.
    """
    held_back = False
    if event_name == "pull_request":
        event = json.loads(Path(event_path).read_text())
        pr = event["pull_request"]
        if holds_back_mac(pr):
            pr = current(pr)
        flags = components(changed_paths({**event, "pull_request": pr}))
        if holds_back_mac(pr):
            # Into main, it can change other paths than into its base today.
            held_back = pr["base"].get("ref", "main") != "main" or any(flags[name] for name in MACOS_RUNNER_COMPONENTS)
            flags.update({component: False for component in MACOS_RUNNER_COMPONENTS})
    else:
        flags = components([], full=True)
    return {name: str(value).lower() for name, value in {**flags, "mac_held_back": held_back}.items()}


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
