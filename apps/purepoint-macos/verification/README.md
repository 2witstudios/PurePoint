# macOS standalone verification

Checks that run without building the app, replacing installed binaries or using a daemon.
From the repository root:

## Workspace files sidebar

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer python3 apps/purepoint-macos/verification/check-workspace-files-sidebar.py
```

It hosts the real workspace files sidebar and window chrome in a titled test window, with
synthetic files. It checks AppKit hit-testing at each header button in every mode, the
compact mode menu, and that long trees and diffs scroll beneath the pinned header.

## Command palette naming

```sh
DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer python3 apps/purepoint-macos/verification/check-command-palette-naming.py
```

The isolated temporary package tests the production AppKit palette controller, settings,
agent definitions and palette ordering without running app build phases or a daemon.
Checks cover preference defaults/persistence, all individual launch types, blank names,
name-before-prompt transitions, draft preservation, backward navigation/cancellation,
inline prompt definitions and unchanged automatic naming, worktree and file/swarm flows.
The package uses the app's MainActor isolation and approachable concurrency settings.
Full target compilation and visual/keyboard acceptance remain owner-run in Xcode:
turn off Settings → General → Name agents automatically, launch via Cmd+N, pane tabs/splits
and the sidebar's New Terminal action, then verify names and Escape navigation.

The bundle seal check runs against throwaway ad-hoc signed bundles (intact, modified bridge script, re-signed, missing):

```sh
python3 apps/purepoint-macos/verification/check-bundle-seal.py
```

## Performance signposts and the real-use perf log (PERF-MEASURE-2)

`AppPerf` (`purepoint-macos/Utilities/AppPerf.swift`) emits the performance budgets' intervals at
subsystem `dev.purepoint.perf`, category `PointsOfInterest`: `nav.switch`, `nav.terminal.firstPaint`,
`nav.chat.content` (click to a chat's transcript drawn, PERF-NAV-7), `nav.files.content`, `nav.worktree.review`, `launch.sidebar`, `launch.firstTerminal`,
`launch.daemonHealthy`, and a `sidebar.reload` event per sidebar `reloadData()`.

- **Instruments:** signposts are on in Debug. In Release set `PU_PERF_SIGNPOSTS=1` or
  `defaults write <bundle id> PUPerfSignposts -bool YES`.
- **Real use:** each interval is appended to `~/.pu/perf/macos.jsonl` (`ts`, `name`, `ms`, `build`,
  `config`, `projects`, `sidebarRows`, `liveAgents`, `streamingAgents`) on a background queue, rotating
  at 5MB into one `macos.jsonl.1`. On in Debug; in Release set `PU_PERF_LOG=1` or
  `defaults write <bundle id> PUPerfLog -bool YES`. `PU_PERF_LOG_PATH` redirects it. Unit-test hosts
  and UI-test fixtures do not write it. Read p50/p95 with:

  ```sh
  python3 apps/purepoint-macos/verification/perf-log-summary.py --config Release --min-projects 15
  ```
- **CI:** `purepoint-macosUITests/PerfUITests.swift` runs launch, first visits, 10 workspace switches
  and 5 worktree clicks against `PerfFixture` (15 projects, about 100 rows, 5 live agents, 2 streaming)
  with `XCTOSSignpostMetric`. The "Report perf metrics" step prints a `PERF` line per metric:
  `gh run view <run> --log | grep 'PERF '`.
