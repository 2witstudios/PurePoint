## Codex CLI 0.173.0 vs PurePoint chat: parity audit

**Sources.** I generated the app-server schema from the installed binary with `codex app-server generate-json-schema`, into `$TMPDIR/tmp.aCm6JzasPi/s`. It defines 110 client requests, 87 notifications, 10 server requests and 19 `ThreadItem` types. The PurePoint side comes from `crates/pu-core/src/conversation/codex.rs` and `apps/shared/AgentChat`. I did not fetch the web docs; everything below comes from the schema plus the code.

States: **(a)** the driver never parses it, **(b)** it is parsed into the model but not rendered or usable in the UI, **(c)** fully surfaced.

### Reasoning effort: how far it got
- **Driver (committed, EFF-4):** done. It reads `model/list.supportedReasoningEfforts`/`defaultReasoningEffort` (codex.rs:1330-1340) and the resumed thread's `reasoningEffort` (codex.rs:1209). It stages the effort and sends it as `effort` on the next `turn/start`, and inside `collaborationMode.settings` (codex.rs:814-847, 897-913). `capabilities.set_effort` is on only when the model lists efforts (codex.rs:2043).
- **IPC (uncommitted):** done. `Request::ConversationSetEffort` (protocol/mod.rs:306), `ChatSession::set_effort` validating against `session.efforts` (pu-engine/src/chat.rs:1309), the engine handler (engine/chat.rs:1037), and the mobile bridge allow-list.
- **UI:** not done. macOS `Conversation.swift:494,674-697` decodes `setEffort`, `efforts` and `currentEffort`, but nothing in `apps/shared/AgentChat` mentions effort. The REQ-CHATUI-061 chip is unbuilt. `PhoneConversation.swift:447 setEffort()` has no caller.
- **Overall:** state (b).

### Gap table

| Feature | Codex exposes via | State | PurePoint evidence |
|---|---|---|---|
| Reasoning effort | `turn/start.effort`, `model/list` | b | above |
| Reasoning summaries | `reasoning` item, `summaryTextDelta`/`textDelta`; `turn/start.summary` (auto/concise/detailed/none) | c for text; a for the summary control | codex.rs:1605, 2689. `summary` is never sent, so summaries were empty at low effort (findings doc line 35) |
| Model pick / reroute | `model/list`, `model/rerouted` | c | codex.rs:1342-1362, 1765 |
| Approval policy | `turn/start.approvalPolicy` | c, but only 3 presets | codex.rs:129-135. Granular `AskForApproval` and `approvalsReviewer` are not used (a) |
| Sandbox mode | `thread/start.sandbox`, `turn/start.sandboxPolicy` | b | Set from agent config only (codex.rs:1163-1169); there is no UI control |
| Plan / collaboration mode | `collaborationMode {mode: plan}` | b/partial | Plan is offered only when the configured permission is Plan (codex.rs:1139). The `plan` item becomes plain reply text (codex.rs:2686), with no sign-off step |
| Todo plan | `turn/plan/updated` | c | codex.rs:1678; plan panel in AgentChatHeaderModel.swift:185 |
| Token usage / context % | `thread/tokenUsage/updated` (`modelContextWindow`) | c | codex.rs:1705, 2434; AgentChatHeaderModel.swift:78-140 |
| Rate limits | `account/rateLimits/read` and `/updated` (primary + secondary windows) | b | Only the `primary` window is parsed (codex.rs:2445). The UI shows a banner only when the limit is reached (AgentChatTranscriptModel.swift:737). Utilization and the 90% warning are never shown |
| Account usage | `account/usage/read` | a | none |
| Account / plan | `account/read`, `account/updated` | c | codex.rs:1720, 1387; header popover |
| Per-file diffs | `fileChange.changes[].diff` | c | codex.rs:2557-2650; diff views |
| Whole-turn diff | `turn/diff/updated` | a | No match arm (codex.rs:1590-1815) |
| Streaming patch / output | `item/fileChange/patchUpdated`, `item/fileChange/outputDelta`, `item/commandExecution/terminalInteraction` | a | none |
| Command output | `commandExecution` + `outputDelta` | c | codex.rs:1607, 2699. `commandActions`, `cwd` and `durationMs` are dropped |
| Review mode | `review/start` (4 targets), entered/exited review items | c, partial | Only `uncommittedChanges` and `custom` targets (codex.rs:853-857). `baseBranch`/`commit` are unused. Review output is a notice |
| Web search | `webSearch {query, action, results}` | c, partial | Only `action.url` is kept; the `results` array is ignored (codex.rs:2731-2753) |
| MCP status | `mcpServerStatus/list`, `mcpServer/startupStatus/updated` | c | codex.rs:1745, 1418; popover |
| MCP tool calls | `mcpToolCall`, `item/mcpToolCall/progress` | c, but progress is a | codex.rs:2710 |
| MCP OAuth / reload / resources | `mcpServer/oauth/login`, `config/mcpServer/reload`, `mcpServer/resource/read` | a | none |
| Elicitation / user questions | `mcpServer/elicitation/request`, `item/tool/requestUserInput` | c | codex.rs:1869-1898, 2261-2282 |
| Compaction | `thread/compact/start`, `contextCompaction` | c | codex.rs:773, 2776 (`summary: None`) |
| Sub-agents | `subAgentActivity`, `collabAgentToolCall` | c | codex.rs:1490, 2762 |
| Skills | `skills/list`, `skill` input | c | codex.rs:1365, 1297 |
| Images in | `localImage` input | c | codex.rs:617, 684 |
| Image generation | `imageGeneration` item (`savedPath`, `revisedPrompt`) | b | Falls through to a generic empty tool row (codex.rs:2781) |
| Resume a thread | `thread/resume` | c | codex.rs:1174-1178 |
| Thread list / fork / revert / archive / rename | `thread/list`, `thread/fork`, `thread/revert`, `thread/archive`, `thread/name/set` | a | Only the title is read (`thread/name/updated`, codex.rs:1732) |
| Steer | `turn/steer` | c | codex.rs:451 |
| Shell (`!cmd`) | `thread/shellCommand`, `command/exec` | a | none |
| Service tier ("fast") | `turn/start.serviceTier` | a | none |
| Personality | `personality` | a; schema marks it deprecated | none |
| Goals | `thread/goal/*` | a | none |
| Hooks / auto-approval review | `hook/*`, `item/autoApprovalReview/*`, `guardianWarning` | a | none |
| Config / deprecation warnings | `configWarning`, `deprecationNotice`, `model/verification` | a | Only `warning`/`error` are handled (codex.rs:1612-1640) |
| Structured output | `turn/start.outputSchema` | a | none (not user-facing) |
| Cost | none from Codex | n/a | `cost: false` (codex.rs:2050) |

TUI slash commands: strings in the vendored binary confirm `model`, `approvals`/`permissions`, `review`, `compact`, `fork`, `resume`, `plan`, `fast`, `mcp`, `status`, `statusline`, `skills`, `agent`, `apps`, `title`, `clear`. The full list and descriptions are **unverified**. PurePoint advertises only `/compact`, `/review` and the skills (codex.rs:1282-1312).

### Most valuable missing, ranked

1. **Effort chip in the shared UI** (REQ-CHATUI-061). The driver and IPC are ready; add the chip to AgentConversationControls and the phone UI. **S**
2. **Reasoning summary control.** Send `summary: "auto"`/`"detailed"` on `turn/start` or `thread/start`, so the "Thought" rows have text instead of only a duration. **S**
3. **Rate-limit meter.** Show used % and reset time for both windows in the usage popover, plus the warning state the driver already computes. **S**
4. **Whole-turn diff** (`turn/diff/updated`). This gives a per-turn "changes" view and fits PurePoint's worktree review flow. **M**
5. **Thread fork / revert.** Map PurePoint's fork or rewind onto `thread/fork` and `thread/revert`. Note that revert only changes history, not files. **M**
6. **Plan-mode sign-off.** Offer Plan whatever the configured permission is, and render the `plan` item as a proposal with an "implement" action, as Claude has. **M**
7. **Review targets.** Expose `baseBranch` (the natural choice for `pu/*` branches) and `commit` in `/review`, and render the review result as structured findings instead of a notice. **S–M**
8. **Sandbox and fast-tier controls.** A sandbox chip (read-only / workspace-write / full) and `serviceTier`. Also live command output (`terminalInteraction`) and MCP OAuth login for servers that need auth. **M**

Smaller items worth folding in: the `webSearch.results` list, `imageGeneration` rendering (`savedPath`), and surfacing `configWarning`/`deprecationNotice` as notices.

Nothing was edited, committed or built, and no model turns were run.