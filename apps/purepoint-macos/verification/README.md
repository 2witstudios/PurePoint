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

## Command palette and agent names

The app's unit tests cover this (`CommandPaletteNamingTests`, `CommandPaletteOrderTests`,
`CommandPalettePanelIOSTests`, `OptimisticSpawnTests`, `SidebarOutlineViewControllerTests`): every
individual launch goes from the list straight to its prompt, Escape keeps the draft, inline prompt
definitions launch at once, worktrees still ask for a name, and an agent's new name reaches its row
and tab, also when it arrives during an inline rename.

Visual and keyboard acceptance is owner-run in Xcode: press Cmd+N, choose Claude and press Enter with
no prompt. The row appears at once as "New Claude" and nothing asks for a name. Send a message and
watch the row and its tab change to the message's opening words, then to a title. Do the same from a
pane tab, a split and the sidebar's New Terminal, and check that Settings → General has no naming
setting. Rename an agent, send another message, and check that the chosen name stays.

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
