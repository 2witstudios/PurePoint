# OpenCode vs PurePoint: what's missing beyond `acp-opencode-gaps.md`

OpenCode sends four things over ACP that PurePoint drops or never asks for: provider retry status, LSP diagnostics after edits, compaction summaries, and (because PurePoint doesn't opt in) subagent activity. The effort chip, undo/redo, share, `!` shell, rename and saved-permission management are the biggest things ACP can't give us; the effort chip is UI work only. I ran no model turns and wrote nothing.

Evidence comes from three places: the ACP adapter and its schema bundled inside the opencode 2.1.3 binary (I pulled them out with `strings`), the committed fixtures in `crates/pu-core/tests/fixtures/conversation/`, and the docs at opencode.ai/docs/acp and /docs/tui.

The installed 2.x CLI no longer matches the 1.x docs. `export` and `import` now live under `opencode session`, and there are new `api`, `serve`, `pair` and `service` subcommands.

**Effort status:** the Rust side is done; the Swift UI is not.
- The driver parses the `thought_level` option, sends the change, and clears the list when the model changes (`acp.rs:629`, `:668–680`, `:765`). The `set_effort` capability is wired (`acp.rs:1569`).
- The macOS model decodes the effort fields (`Conversation.swift:493–731`), and the Windows TS types exist.
- The `ConversationSetEffort` request and `ChatSession::set_effort` are written but uncommitted (`protocol/mod.rs:306`, `pu-engine/src/chat.rs:+1309`).
- **There is no chip.** `AgentConversationControls.swift:86–87` has only `setModel` and `setMode`, and `AgentChatComposerModel.swift:169` builds only the mode chip.

Legend: (a) never parsed by the driver, (b) parsed but not shown or usable, (c) fully surfaced, (d) not reachable over ACP.

## Gap table

| Feature | OpenCode exposes via | State | Evidence |
|---|---|---|---|
| Agents (build/plan/custom primary agents) | ACP `mode` config option = every non-subagent, non-hidden agent | c | `acp.rs:655`; adapter `modes: T.filter(mode!=="subagent"&&!hidden)` |
| Slash commands (custom, skills, `/init`, `/review`, `/compact`) | `available_commands_update` | c (skills land under "Commands", not the "Skills" group) | `acp.rs:563–579` hard-codes `CommandKind::Command`; `AgentChatComposerModel.swift:60–61` |
| Plan / todo | ACP `plan` | c in the header strip (dropped from the transcript, `TranscriptModel.swift:460`), but **OpenCode 2.1.3 never sends `plan`**: `todowrite` is experimental and off | `acp.rs:500`, `HeaderModel.swift:198` |
| **Retry status** (`attempt`, `nextRetryAt`, `error`) | `session_info_update._meta["opencode/retry"]`, plus `PromptResponse._meta` | **a**: the turn just looks hung | dispatcher `acp.rs:461–483`; the turn-end path sets `retry_at_ms: None` (`:1310`) |
| Compaction summary text | `compaction_update {summary}` when the client declares `session.compaction` | a: the driver doesn't declare it, so only the `_meta` divider arrives and `summary: None` | `acp.rs:552–556`, `:1586` |
| **LSP diagnostics after edits** | `rawOutput.metadata.diagnostics` on edit/write tools | **a**: edit tools become a `FileChange` and their output is dropped | `acp.rs:2031–2074`; `acp-opencode-tools.ndjson` |
| Subagent (task tool) | tool kind `think`; child updates only with the `opencode/child-session-updates` opt-in | b: shown as a generic Think tool, never as a subagent card | `acp.rs:2086`, `:1586` |
| Tool diffs, kinds, locations | `content[type=diff]`, `locations` | c (only the first location is used; OpenCode sends no line numbers anyway) | `acp.rs:420–432` |
| Permission options | once / always / reject | c | fixture `opencode-controls`; `ApprovalModel.swift:91` |
| Saved "always" rules (view/revoke) | server `permission.saved.*` | d | binary op ids |
| Session title | ACP sends it only in `session/list` results | b: the title handler exists (`acp.rs:472`) but OpenCode never sends a title update | adapter emits no `title` |
| Rename, archive | server `session.rename`, `session.archived` | d | |
| Undo/redo/revert | TUI `/undo`, `/redo`; server `session.revert.*` | d (only `/compact` is a built-in ACP command) | docs/tui; adapter `Rt` map |
| Share/unshare | server `session.share` | d | |
| `!` shell mode, PTY | server `session.shell`, `pty.*` | d | docs/tui |
| `/btw` side question | TUI | d | docs/tui |
| `@file#20-45` line ranges | TUI | a (unverified whether a `resource_link` range is honoured) | `acp.rs:992` |
| Images, embedded files, mentions | prompt `image`, `resource`, `resource_link` | c | `acp.rs:941–993` |
| Image or other non-text content in agent output | content blocks | a: `content_text` reads text only (OpenCode currently sends only text, so latent) | `acp.rs:357` |
| Reasoning display | `agent_thought_chunk` | c | `TranscriptViews.swift:896` |
| Model list | `model` option, sorted `provider/name` | c (flat list, no provider grouping) | `acp.rs:1903` |
| Session diff, VCS status | server `session.diff`, `vcs.*` | d | |
| MCP status, connect, OAuth | server `mcp.*`, CLI `opencode mcp` | d (ACP only accepts servers on `session/new`) | docs/acp |
| Stats, per-tool reliability | `opencode stats --json`, server `session.stats` | d | CLI help |
| Export/import | `opencode session export/import` | d | CLI help |
| Provider connect/auth | server `provider.connect/auth`; ACP `authenticate` can't collect credentials | d | docs/acp |
| Remote pairing, SSE event bus | `opencode serve`, `pair`, `event.subscribe` | d (this is the only route to the d-rows) | CLI help |
| `session/close`, `session/resume` | ACP | a: the driver always uses `session/load`, which replays history | `acp.rs:1030` |

## Most valuable missing (merged with the earlier doc)

1. **Question forms (elicitation)**: declare the form capability and remove the Point-Guard-only gate. Without it OpenCode silently skips every question. **S**
2. **Effort chip**: the Rust side and IPC exist; it needs a Swift chip, a `setEffort` control and the IPC call, then a commit of the uncommitted IPC work. **S**
3. **Retry banner** from `_meta["opencode/retry"]`: map it to the turn's retry time and the existing banner (`TranscriptModel.swift:739`). Today rate-limited or overloaded providers look frozen. **S**
4. **Session usage totals and a reasoning row**: accumulate `usage.total` and add the reasoning row to the popover. **S**
5. **Subagent cards**: opt in to `opencode/child-session-updates` and map the child-session metadata to `parent_item_id`. It needs one capture first. **M**
6. **LSP diagnostics on file changes**: show `rawOutput.metadata.diagnostics` under the diff. **S–M** (the diagnostics shape is unverified, because the fixture's set is empty)
7. **Session list and fork**: use `session/list` (it also gives titles) and `session/fork` for a history picker and a fork action; add `additionalDirectories` while there. **M**
8. **Server-API sidecar** (`opencode serve` / `api`) for what ACP can't reach: undo/redo, share, rename, stats or quota, MCP status and OAuth, saved permissions. That means a second transport per chat. **L**

Smaller items: declare `session.compaction` to get the summary text (S), put skills in the Skills group (S), bump the stale 1.19.6 version pin (S).

**Not verified:** the shapes of the child-session and diagnostics payloads, whether `@file#range` is honoured, and whether custom primary agents show up in the mode list on this machine. The retry and compaction findings come from reading the bundled adapter code, not from a live capture.

