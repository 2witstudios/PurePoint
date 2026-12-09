# GitHub issue triage: December 2026

All 22 open issues in `2witstudios/purepoint` were checked against `origin/main` at `30ceab16` on 2026-12-07.
Four child agents did the triage, each in a nested worktree of `pu/gh-issue-triage`. The lead checked their evidence afterwards.
**Status update (2026-12-08):** the four FIXED issues (#57, #67, #161, #162) were closed on GitHub, each with a comment citing its fixing commit. #58 is fixed on this branch (c9478de7, 11a8154c) and is awaiting review. 17 issues remain open.

| Batch | Issues | Result |
|---|---|---|
| triage-cli-reliability | #162 #161 #65 | 2 FIXED, 1 PARTIAL |
| triage-rust-dedup | #51 #50 #49 #48 | 3 CURRENT, 1 PARTIAL |
| triage-macos-state | #53–#58, #67–#69 | 2 FIXED, 6 CURRENT, 1 PARTIAL |
| triage-macos-views | #59–#64 | 2 CURRENT, 4 PARTIAL |
| **Total** | **22** | **4 FIXED · 0 OBSOLETE · 11 CURRENT · 7 PARTIAL** |

Paths are relative to the repository root. Swift paths are relative to `apps/purepoint-macos/purepoint-macos/`.
Since these issues were filed, several things have moved. The Rust protocol now lives in `crates/pu-core/src/protocol/` (`mod.rs`, `payloads.rs`, `workspace.rs`). The engine's definition handlers are in `crates/pu-engine/src/engine/definitions/`. `pu grid` was replaced by workspace commands (2a42e67e).

## Fixed and closed (4)

These were closed on 2026-12-08.

| Issue | Evidence |
|---|---|
| #162 pu spawn/send can drop the start of a Claude prompt, submit a fragment, or never submit it | b98be5a1 (PR #166) adds screen-confirmed delivery. `crates/pu-engine/src/delivery.rs:405` (`deliver_prompt_watching`) retypes until the input box shows the full text and sends Enter only then. Spawn, send and triggers all go through `engine/pty_operations.rs:339`. Slow fake-TUI tests are in `crates/pu-engine/tests/delivery.rs:131-215`. |
| #161 pu clean silently orphans worktree directories | c9d60e70. `crates/pu-engine/src/engine/worktree_ops.rs:376-430` falls back to `fs_retry::remove_dir_all`, and if that also fails it marks the worktree `Failed` and keeps it retryable. cab40847 later moved removal to a trash folder that is swept on daemon restart. |
| #57 Replace Thread.sleep with async sleep in DaemonLauncher.killExistingDaemon | f6a5d8ab removed the `Thread.sleep` loop. `killExistingDaemon` has no hits left. `Services/DaemonLifecycle.swift:175-187` polls with `await Task.sleep`. |
| #67 DiffState: deduplicate loadForWorktree / loadForProject | 35a8f0de. Both loaders call the shared private `load(path:branch:base:)` at `State/DiffState.swift:115-123`. |

## Close as obsolete (0)

No issue is fully obsolete. The obsolete parts of #49, #56 and #65 (the `GridCommand` axis/direction fields and `pu grid`, both removed in 2a42e67e / 3d22aa11) are listed under Partial below.

## Still current (10), ranked by value and size

#58 was in this list. It is now fixed on this branch; see below.

The ranking puts high value for small effort first.

| Rank | Issue | Size | Evidence (still present) | Proposed fix |
|---|---|---|---|---|
| 1 | #48 Generic DefinitionStore for template/agent_def/swarm_def | M | `crates/pu-core/src/agent_def.rs:31-140` and `swarm_def.rs:36-145` are identical once names are swapped, and `template.rs:78-260` repeats the same pattern. **It has spread:** `trigger_def.rs:134,160` and `schedule_def/mod.rs:288,317` copy it too, so there are now 5 copies. | Add a generic `ScopedStore<T>` (extension, local and global dirs, parse fn, scope setter). Migrate agent_def, swarm_def and trigger_def first, then template and schedule_def. |
| 2 | #50 Deduplicate SwarmRosterEntryPayload and SwarmRosterEntry | S | `protocol/payloads.rs:8` and `swarm_def.rs:28` have the same fields. The engine converts between them field by field at `definitions/swarm_defs.rs:23,64`. | Keep one struct with the ts derive and make the other a `pub type` alias. The JSON is unchanged. |
| 3 | #69 SettingsState UserDefaults boilerplate | S | `State/SettingsState.swift:34-105`: 7 properties repeat the `didSet` write and init read. | Add `load/persist` helpers or a `@Persisted` wrapper. |
| 4 | #68 StreamEvent.parse → Codable | S | `StreamEvent.swift:17-121` still uses `JSONSerialization` and `[String: Any]` with four helpers. | Add Codable wire structs and an `init(from:)` that switches on `type`. |
| 5 | #51 Protocol DTOs duplicate domain types | M | `AgentDefInfo` (`payloads.rs:30`) and `SwarmDefInfo` (`:45`) copy the domain types. The `*Detail` responses repeat the same fields inline at `protocol/mod.rs:1089,1102,1117`, and the engine builds them by hand. | Make the `*Detail` variants wrap the `*Info` structs with `#[serde(flatten)]` (same JSON) and add `From` impls. Check ts-rs output and the Swift decoders. |
| 6 | #53 Shared FileWatcher for ManifestWatcher / WorktreeWatcher | S–M | `ManifestWatcher.swift:7-146` and `WorktreeWatcher.swift:5-68` duplicate the queue, DispatchSource, fd close and debounce code. WorktreeWatcher now watches several paths (`:36-47`). | Extract a small `FileWatchSource` helper rather than a base class. |
| 7 | #61 Shared CreationSheet wrapper | S–M* | There is still no wrapper. Five sheets repeat the header and footer layout: `Views/Agents/{Agent,Prompt,Swarm}CreationSheet.swift`, `Views/Triggers/TriggerCreationSheet.swift`, `Views/Schedule/ScheduleEventSheet.swift`. | Add a `CreationSheet(title:onCancel:onSave:content:)` container and adopt it in all five. |
| 8 | #54 Shared daemon reconnection loop | M | `DaemonWorkspaceSubscription.start` (`:23-66`) and `DaemonStatusSubscription.start` (`:30-82`) duplicate the backoff loop. `waitForMachine` is copied at `:79-86` and `:95-102`. (`DaemonGridSubscription` was renamed in 2a42e67e.) | Add a generic retry driver with policy hooks. Attach keeps its replay handling. |
| 9 | #55 DaemonRequest parameter sprawl | M | `Services/DaemonProtocol.swift:173`: `spawn` takes 11 associated values and `saveAgentDef` 10. The encoding switch starts at `:324`. | Give the large cases Encodable payload structs. |
| 10 | #64 Reduce AnyView in PaneGridView | M* | `PaneGridView.swift:26,52` wrap every node in `AnyView`. The impact is lower now because `TerminalViewCache` keeps terminals alive. | Try `@ViewBuilder` with an indirect `PaneNodeView` struct. Do it only if profiling shows a cost. |

\* Lead estimate. The macos-views child posted verdicts and evidence but no sizes.

## Fixed on this branch (1)

| Issue | Fix |
|---|---|
| #58 Unify ISO8601 date parsing | c9478de7 adds `Utilities/DateParsing.swift` (`DateParsing.iso8601`, fractional seconds then plain) and uses it in `ClaudeConversationIndex` and `TranscriptParser`. This fixes a real bug: `TranscriptParser` replaced valid timestamps that had no fractional seconds with `Date()`. 11a8154c marks the helper `nonisolated` (the app defaults to MainActor). Tests: `DateParsingTests` and a `TranscriptParserTests` regression. It still needs an Xcode build and test run. |

## Partial (7)

| Issue | Done | Still open (size, fix) |
|---|---|---|
| #65 Simplify pu-cli deferred refactors | Item 5 was done in 196c30cb (`crates/pu-core/src/serde_defaults.rs`). Items 6 and 7 are obsolete because `pu grid` was deleted in 2a42e67e. | **1** daemon RPC steps repeated in ~27 commands (e.g. `commands/kill.rs:46-63`): M, add a `daemon_rpc` helper. **2** `too_many_arguments` on `spawn.rs:11`, `swarm.rs:19`, `agent_def.rs:31`, `schedule.rs:21`, `conversation.rs:457`: S, pass option structs. **3** scope is a `String` (`main.rs:576`): M, see the enums batch. **4** `skill.rs:9` hashes the plugin at runtime: S, compute it in `build.rs`. **8** `prompt.rs:33` local list output differs from `output/definitions.rs:4`: S, reuse `print_template_list`. |
| #49 Rust stringly-typed scope/axis/direction | axis/direction: `GridCommand` was removed and `FocusDirection` (`protocol/workspace.rs:82`) and `PaneSide` (`:74`) were added in 3d22aa11. | M. `scope: String` remains at `agent_def.rs:21`, `swarm_def.rs:24`, `trigger_def.rs:44`, `schedule_def/mod.rs:69` and `payloads.rs:36,51,65,121`. `source` and `agent_type` are also still `String`. Add `enum Scope { Local, Global }` (lowercase serde). Make agent_type an enum only if adapters are a closed set. |
| #56 Swift stringly-typed statusCode/scope/agentType | The `GridCommandPayload` axis/direction part is obsolete (removed in 2a42e67e). | L. `FileDiff.statusCode` (`Models/DiffModel.swift:11`), `scope` (`AgentsHubModels.swift:48,93`, `ScheduleEvent.swift:171`, `TriggerItem.swift:46`) and `agentType` (`ManifestModel.swift:68`, `WorkspaceModel.swift:20`) are still raw strings. Add `FileStatus`, `Scope` and `AgentType` enums at the decode boundary. |
| #62 Hardcoded agent type strings → enum | Agent types now live in one list, `enum AgentTypes` (`Models/AgentsHubModels.swift:145`, 37bfc526). | S–M*. Scope literals are still compared as strings (`AgentsHubView.swift:650,741,768` use `== "global"`), as are review decisions and diff status. This merges into the #56 enums work. |
| #60 Decompose AgentsHubView | Shared row and list-panel components were extracted in 84128725 (#134). | M*. `Views/Agents/AgentsHubView.swift` is now **877 lines**, up from 785, and the four tab bodies are still inline. Extract one view per tab. |
| #59 Unify ProjectDetailView and WorktreeDetailView | b4ad8bc6 rewrote `ProjectDetailView` as a 123-line overview, which removed that overlap. | M*. The duplication moved: the new `RootCheckoutDetailView.swift` (255 lines) now overlaps `WorktreeDetailView.swift` (292 lines). Extract a shared checkout detail body. |
| #63 NSTableView/NSOutlineView cell reuse | CommandPalette reuses cells via `makeView(withIdentifier:)` (`CommandPalettePanel.swift:840`, since 7b72dbb6 / #140). | S*. The sidebar still allocates a new cell for every row (`Views/Sidebar/SidebarOutlineViewController.swift:379`, `SidebarMacCell()`). Switch it to `makeView(withIdentifier:owner:)`. |

## Recommended next batches

Each batch is one worktree and one PR. They are listed in the suggested order.

1. **Rust definition store and DTO dedup**: #48, #50, #51 (M). These all touch `pu-core` definitions and `protocol/payloads.rs`. Do #48's `ScopedStore<T>` first, then the alias and `From` impls. Check that the ts-rs bindings and Swift decoders are unchanged.
2. **Typed scope and enums across the stack**: #49 (rest), #65 item 3, #56, #62 (rest) (L). Add one `Scope` enum in Rust with the same wire format, then the matching Swift enums (`Scope`, `FileStatus`, `AgentType`). It can be split into a Rust PR and a Swift PR if it gets too big. Do it after batch 1 so it changes the deduplicated types.
3. **pu-cli tidy**: #65 items 1, 2, 4, 8 (M). Add the `daemon_rpc` helper, option structs, the build-time plugin hash and a shared prompt list printer.
4. **macOS small dedups**: #69, #68, #53 (S each, about M in total). #58 is done on this branch. These are self-contained Swift helpers, and the best value for effort in this list.
5. **macOS daemon client plumbing**: #54, #55 (M). Add a shared reconnection driver and request payload structs, both in `Services/`.
6. **macOS views cleanup**: #61, #60 (rest), #59 (rest), #63 (rest) (M). Add the sheet wrapper, split the AgentsHub tabs, share the checkout detail body and add sidebar cell reuse. Leave #64 as a profiling task unless it shows up in the perf UI tests.

The four FIXED issues (#57, #67, #161, #162) were closed on 2026-12-08. #58 closes when this branch merges.
