# PurePoint — Agent Instructions

PurePoint is an agent-first coding workspace: the `pu` CLI and the `pu-engine` daemon run agents in isolated git worktrees.

## The goal

Results, fast, without lowering quality. Dead time is the enemy: when you're blocked on CI, review or another agent, find the next useful thing to do. Read the actual context (sessions, plans, PRs) and use judgment. Don't follow procedure for its own sake.

## Facts you can't work out by reading the code

- **Never run `xcodebuild` or `swift build` for the macOS app from an agent session.** Its build phase overwrites the `pu-engine` binary the daemon is running from, and macOS kills the daemon and your own session. Ask the user to build and test in Xcode.
- **Don't override `CARGO_TARGET_DIR` or pass `--target-dir`.** The daemon already gives each worktree its own build cache. Caches anywhere else are left behind and fill the disk.
- **Plans and tasks live in PageSpace, not in the repository:** the **Pure Point** drive (`nmyzsuuo4kc1u4y2e9vsndft`). Use the `pagespace` CLI.
- **Run full builds and full suites through `scripts/heavy-build.sh <command>`.** It allows one heavy build per host (a lock under `~/.pu/`) and, under 10 GiB free, trims idle worktree targets before refusing. Targeted tests need no lock.
- **Before reporting a PR ready, run `scripts/local-gate.sh origin/main` and paste its summary.** It runs locally what the backed-up macOS runners would for your changed paths (CI's own routing); PRs merge on green Linux and Windows checks without waiting for macOS.
- **A flaky test may be quarantined to unblock a merge, but it still gets investigated: flakes are often real bugs** (on Dec 9, five of them were). A test that passes on one rerun with untouched code, or fails the same way on the base branch, can be quarantined with an issue leaf (`<EPIC>-ISSUE.n`) and a marker with its code: Rust (under `crates/`) `#[ignore = "MESH-ISSUE.n: reason"]`; Windows vitest `it.skipIf(quarantined('MESH-ISSUE.n: reason'))`; wdio `(quarantined('MESH-ISSUE.n: reason') ? it.skip : it)`, from `ui/src/test/quarantine.ts`; macOS XCTest `try skipIfQuarantined("MESH-ISSUE.n: reason")` (in `purepoint_macosUITests.swift`). The nightly **Quarantine** workflow runs them all (Swift: the nightly Build & Test); drop the marker once it passes there.
- **One way to do each thing; no legacy compatibility.** When a format, location or interface changes, migrate existing state once, automatically (the daemon or app on startup), and delete the old path in the same change: no fallbacks, dual readers, compatibility shims or migration commands.
