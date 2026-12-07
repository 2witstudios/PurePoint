# CLI parity: completion checklist

Every row ships in the one `pu/opencode-features` PR. A row is done only when it works end to end:
driver → conversation model → daemon IPC → macOS/iPad/iPhone shared chat (`apps/shared/AgentChat`)
→ Windows chat (`apps/purepoint-windows/ui`), with tests and, where marked **LIVE**, a live capture
committed under `crates/pu-core/tests/fixtures/conversation/live/`.

The Evidence column gets the commit, the test names and the fixture or capture file.

Harnesses: **C** = Claude Code (stream-json driver `claude.rs`), **X** = Codex (app-server driver
`codex.rs`), **O** = OpenCode (ACP driver `acp.rs` plus the new `opencode serve` server-API connection).

## Effort

| ID | Item | Harness | Evidence |
|---|---|---|---|
| EFF-A | `conversation_set_effort` IPC (Tony Archibald's work) committed | all | 417c1239 |
| EFF-B | Claude driver: parse `initialize.models[].supportedEffortLevels`, current effort, `set_effort` via `apply_flag_settings {effortLevel}`, `set_effort` capability | C | |
| EFF-C | **LIVE**: an effort change applies on the next real Claude turn | C | |
| EFF-D | Selection stays valid when the model changes (re-derive levels, clear or clamp invalid) | C X O | |
| EFF-E | Effort control in the UI (macOS/iPad/iPhone + Windows), model-aware, applies to the next turn | C X O | |

## Keyboard

| ID | Item | Harness | Evidence |
|---|---|---|---|
| KEY-A | Shift+Tab in the composer matches each harness's verified native TUI behaviour (**LIVE**/docs evidence per harness) | C X O | |

## Shared visibility

| ID | Item | Harness | Evidence |
|---|---|---|---|
| VIS-A | Usage-limit % used, reset time and a warning before blocking | C X | |
| VIS-B | Both Codex limit windows (primary and secondary) | X | |
| VIS-C | Retry / overloaded status visible during a pause | C X O | |
| VIS-D | Compaction-in-progress status visible | C X O | |
| VIS-E | Error status visible (provider errors) | C X O | |
| VIS-F | Session titles carried into the UI | C X O | |
| VIS-G | Agent questions and answer delivery reliable; OpenCode questions fixed | C X O | |

## Sessions

| ID | Item | Harness | Evidence |
|---|---|---|---|
| SES-A | Session listing | C X O | |
| SES-B | Session forking | C X O | |
| SES-C | Claude rewind with file restoration (`rewind_files`, checkpointing) | C | |
| SES-D | Codex conversation-history rewind (`thread/rollback`/revert), labelled as not restoring files | X | |
| SES-E | OpenCode undo/redo (server API `session.revert` / `unrevert`) | O | |
| SES-F | Each rewind action describes what it does and does not restore | C X O | |

## Claude

| ID | Item | Evidence |
|---|---|---|
| CL-A | List background shells and stop one (`stop_task`) | |
| CL-B | Context-window breakdown (`get_context_usage`) | |
| CL-C | Live subagent cards/progress (`task_progress`) | |
| CL-D | Hook output (`hook_started`/`hook_response`) | |
| CL-E | Permission denials | |
| CL-F | Output-style setting | |
| CL-G | Fast-mode setting | |
| CL-H | MCP reconnect | |
| CL-I | MCP sign-in (`mcp_authenticate`) | |
| CL-J | MCP server questions (elicitation answered, not refused) | |

## Codex

| ID | Item | Evidence |
|---|---|---|
| CX-A | Request and display reasoning summaries | |
| CX-B | Whole-turn diff (`turn/diff/updated`) | |
| CX-C | Plan mode selectable at any time, with an explicit approve-plan → execute step | |
| CX-D | `/review` against a base branch or a commit | |
| CX-E | Sandbox control | |
| CX-F | Fast service-tier control | |
| CX-G | Web-search results rendered | |
| CX-H | Generated images rendered | |
| CX-I | **LIVE**: full slash-command inventory verified; supported equivalents exposed | |

## OpenCode

| ID | Item | Evidence |
|---|---|---|
| OC-A | Provider errors shown | |
| OC-B | Overload/retry status (`_meta["opencode/retry"]`) | |
| OC-C | **LIVE**: post-edit LSP diagnostics shown | |
| OC-D | **LIVE**: subagents rendered as subagent cards (child-session updates) | |
| OC-E | Session usage totals and reasoning tokens | |
| OC-F | `opencode serve` server-API connection, managed alongside ACP, on the same sessions | |
| OC-G | Undo/redo (via server API) | |
| OC-H | Share | |
| OC-I | Rename | |
| OC-J | Stats | |
| OC-K | MCP sign-in | |
| OC-L | Saved permissions (view/revoke) | |
