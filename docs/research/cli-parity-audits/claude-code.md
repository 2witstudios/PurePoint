# Claude Code (2.1.335) vs PurePoint chat: feature parity audit

PurePoint already handles the core loop: streaming, model and mode switching, approvals and questions, todos, subagents, compaction, context and cost. The biggest gaps are **reasoning effort**, which has no Claude surface at all, and several kinds of agent status that the driver sees and throws away.

## Effort for Claude specifically

There is no Claude effort surface.
- The driver advertises `set_effort: false` (`crates/pu-core/src/conversation/claude.rs:1612-1614`), and the comment there says no capture proved effort over stream-json.
- It never parses `initialize.models[].supportsEffort` or `supportedEffortLevels` (`claude.rs:648-674`).
- `launch_args` never passes `--effort` (`claude.rs:1623-1655`).
- The spec's Claude column is "—" (`docs/product/conversation.md:196-197`).
- The trait's default `set_effort` returns Unsupported (`driver.rs:241`).
- The uncommitted `conversation_set_effort` IPC (`protocol/mod.rs:307`, `pu-engine/src/engine/chat.rs`) would therefore refuse Claude with `NOT_SUPPORTED`.
- The Swift side decodes `efforts`, `currentEffort` and `setEffort` (`apps/purepoint-macos/.../Models/Conversation.swift:494,674`), but no effort chip exists in `AgentChatComposerBox.swift`. So effort has no UI for any agent yet.

**How Claude would do it** (I checked this with a no-turn probe):
- The live fixtures show `initialize.models[]` carrying `supportedEffortLevels: [low, medium, high, xhigh, max]`, and `system/init` carrying `per_turn_effort_active: true` (`tests/fixtures/conversation/live/claude-startup.ndjson`).
- Sending the control request `{"subtype":"apply_flag_settings","settings":{"effortLevel":"low"}}` returned `success`, and a following `get_settings` showed `effective.effortLevel: "low"`.
- The Agent SDK docs (code.claude.com/docs/en/agent-sdk/typescript, `applyFlagSettings`) say `effortLevel` applies "by next turn" and that `null` resets to the model's default.
- There is also `--effort <level>` at launch.
- **Not verified:** that a following model turn actually ran at the new effort. That needs one real turn (or watching for the `per_turn_effort_changed` frame, a name I only found in the binary's strings).

States: **(a)** = Claude sends it but the driver never parses it; **(b)** = parsed into the model but not shown or not actionable in the UI; **(c)** = fully surfaced.

## Gap table

| Feature | Claude exposes via | PurePoint state | Evidence |
|---|---|---|---|
| Streaming text, tools, diffs | stream_event, assistant, `structuredPatch` | c | `claude.rs:927-1105, 2287-2390` |
| Thinking | `thinking` blocks (text empty), `system/thinking_tokens` | c for duration only; thinking_tokens is (a) | parity doc `:35`; nothing handles `thinking_tokens` (`claude.rs:1723-1728`) |
| **Effort** | `--effort`, `apply_flag_settings.effortLevel`, `supportedEffortLevels` | **a** | above |
| Model switch | `initialize.models`, `set_model` | c | `claude.rs:313, 648-690`; model chip `AgentChatComposerBox.swift:117` |
| Permission modes, plan mode | `--permission-mode`, `set_permission_mode`, ExitPlanMode | c | `claude.rs:318, 567, 1402`; mode chip `ComposerBox:110` |
| AskUserQuestion | `can_use_tool` | c | `claude.rs:1395` |
| "Always allow" | `permission_suggestions` / `updatedPermissions` | c | `claude.rs:1911` |
| Todos | TodoWrite | c (plan panel) | `claude.rs:2344`, `AgentChatHeaderModel.swift:198` |
| Subagents | `task_started` / `task_notification`, `parent_tool_use_id` | c | `claude.rs:1223-1292`, `TranscriptViews.swift:660` |
| Subagent live progress (tokens, last tool) | `system/task_progress` | a | not in the dispatch at `claude.rs:1726` |
| Background shells | `run_in_background`, `background_tasks_changed`, `stop_task` control | a (left to the Bash item; no list or stop) | `claude.rs:1220-1222` |
| Context % | per-call usage plus `modelUsage.contextWindow` | c | `claude.rs:1007, 1478-1510`; `HeaderModel.swift:74` |
| Context breakdown | `get_context_usage` categories | a | appears only in fixtures; the driver never sends it |
| Cost, tokens | `result.total_cost_usd`, `modelUsage` | c | `HeaderBar.swift:51, 192` |
| Rate limit: blocked | `rate_limit_event` status `rejected` | c (banner) | `claude.rs:1325`; `TranscriptModel.swift:737` |
| Rate limit: warning, utilization | `allowed_warning`, `utilization: 0.93` | b (parsed; the banner only appears when blocked) | `TranscriptModel.swift:737` |
| Rate limit: window type, overage | `rateLimitType`, `unifiedWindows`, `overage*` | a | `claude.rs:1325-1347` |
| Compaction, manual compact | `compact_boundary`, `/compact` | c | `claude.rs:390, 1298` |
| "Compacting…" status, `--autocompact` | `system/status: compacting` | a (only used as a "working" signal) | `claude.rs:1706` |
| API retry / overloaded | `system/api_retry` | a | not handled |
| MCP status | `system/init.mcp_servers` | c (count) | `HeaderBar.swift:202` |
| MCP actions (reconnect, toggle, auth) | `mcp_reconnect`, `mcp_toggle`, `mcp_authenticate` | a | none |
| MCP elicitation | `elicitation` control request | a (refused with an error) | `claude.rs:1737-1747` |
| Account | `initialize.account.subscriptionType` | c | `claude.rs:676`, `HeaderBar.swift:208` |
| Slash commands, skills, agents | `initialize.commands`, `slash_commands` | c (palette) | `claude.rs:513`, `ComposerModel.swift:40` |
| Local command output (`/cost`, `/context`) | `<local-command-stdout>` | c | `claude.rs:1121` |
| Images, @mentions | image blocks, `@path` | c | `claude.rs:2036-2070` |
| Steer, queue, interrupt | `priority`, `cancel_async_message`, `interrupt` | c | `claude.rs:327, 355, 1863` |
| Resume | `--resume` / `--session-id` | c (PurePoint's own sessions) | `claude.rs:1637` |
| Fork, continue, browse native sessions | `--fork-session`, `-c`, `-r` picker | a | none |
| Rewind / checkpoints | `rewind_files` control, file checkpointing | a | none |
| Session title | `-n`, `generate_session_title`, `session_title_changed` | a (falls back to the agent name) | parity doc `:26` |
| Hooks output | `hook_started` / `hook_response` (`--include-hook-events`) | a (dropped) | `claude.rs:1723-1728` |
| Permission denials | `result.permission_denials`, `system/permission_denied` | a | `claude.rs:1478` |
| Output styles | `initialize.output_style`, `available_output_styles` | a | `claude.rs:628` |
| Fast mode | `fast_mode_state`, `supportsFastMode` | a | none |
| Prompt suggestions | `--prompt-suggestions` | a | not launched with it |
| Notifications, informational, model refusal fallback | `system/notification`, `informational`, `model_refusal_fallback` | a | none |
| Memory / CLAUDE.md | `memory_saved`, `memory_recall`, `instruction_size_warning` | a | none |
| Budget, add-dir, fallback model | `--max-budget-usd`, `--add-dir`, `--fallback-model` | a | `launch_args` only |
| Statusline | the TUI runs a script | not applicable (the header covers model, context and cost) | — |

**Not verified:**
- Whether `/effort`, `/memory` or `/rewind` work as local commands in stream mode.
- The shape of `per_turn_effort_changed`.
- The full SDKMessage union. The docs page was cut off, so some message names come from strings in the binary.

## Most valuable missing, ranked

1. **Claude effort.** Parse `supportedEffortLevels` per model, send `apply_flag_settings {effortLevel}`, and read the current value from `get_settings` or `--effort`. Set `set_effort: true`. This also needs the shared composer effort chip, which no agent has yet. **M** (S for the driver, M with the UI and one verification turn.)
2. **Rate-limit warning and window.** Show a warning chip with utilization and the 5-hour or 7-day window before the user gets blocked. The data is already partly parsed. **S**
3. **Background shells.** List running background tasks and stop them via `stop_task`, using `background_tasks_changed` and `task_*` for non-agent tasks. **M**
4. **"Compacting…" and API-retry status.** Map `system/status` and `api_retry` to a transient status line so long pauses don't look like hangs. **S**
5. **Rewind / checkpoints** via `rewind_files`, with a per-user-message "restore files" action. Needs the checkpointing opt-in. **L**
6. **Session title** via `generate_session_title` or `session_title_changed` (maps to the existing `title` field). **S**
7. **MCP actions.** Reconnect, toggle and authenticate from the popover, and answer MCP elicitations instead of refusing them. **M**
8. **Context breakdown** from `get_context_usage` categories in the usage popover, plus subagent `task_progress` (tokens and last tool) on subagent cards. **S–M**

Smaller items: permission denials as notices, hook output, fork session, output-style and fast-mode pickers.

**Effort probe:** I ran one no-turn `claude -p --input-format stream-json` session: initialize, then `apply_flag_settings`, then `get_settings`. No model call was made. I deleted the temporary probe directory afterwards. No repo files were changed.

