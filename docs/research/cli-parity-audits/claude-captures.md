# Claude Code 2.1.335: live captures for the CLI-parity items

All captures were recorded on 2026-12-06 with `claude` 2.1.335. A scripted client ran the driver's exact
launch: `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool=stdio`, plus the extra flags noted below. It ran in a throwaway git
repository (`/work` after scrubbing). Most turns ran on `haiku` (Haiku 5.5).

The files are in `crates/pu-core/tests/fixtures/conversation/live/` and use the same line format and
scrubbing as the rest of that folder (see its README). `{"call": …}` lines name what the client did, with
the request's arguments. Line numbers below refer to those files.

Where a behaviour comes from the binary, the evidence is the bundled Zod schema or the handler code. The
two were read with `strings` on `~/.local/share/claude/versions/2.1.335`, and the Agent SDK TypeScript
reference (code.claude.com/docs/en/agent-sdk/typescript and …/sessions) agrees with both.

## Findings that change the design

1. **Read the current effort from `get_settings.applied.effort`.** `effective.effortLevel` is the
   settings value and lags behind it:
   - After `--effort high` at launch, `effective.effortLevel` still says `medium`.
   - After `apply_flag_settings {effortLevel:"max"}`, `effective.effortLevel` stays `medium`, because
     `max` is session-only.
   - After a model change, `applied.effort` is clamped while `effective` keeps the asked-for level.
   - `system/init` carries `effort` only on Remote Control bridge inits, so it is absent here.
2. **Claude clamps effort itself when the model changes.** With `xhigh` set:
   - `set_model claude-opus-4-6` gives `applied.effort: "high"`, because Opus 4.6 has no `xhigh`.
   - A model without effort (Haiku 4.5) gives `applied.effort: null`.
   - Going back to `haiku` restores `xhigh`.

   So EFF-D for Claude means re-reading `get_settings` after `set_model` and showing what Claude
   applied. Clamping on the client would be wrong.
3. **Rewind has two halves, and both work over stream-json:**
   - `rewind_files` restores files. It needs `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=1` in the
     environment. 2.1.335 has **no** `--enable-file-checkpointing` flag.
   - `rewind_conversation` cuts the conversation back to a user message. It is handled in local print
     mode and is not in the public SDK docs.
   - `fork_conversation` is **unsupported** locally. It needs a Remote Control `--sdk-url` session.
   - So a fork is a relaunch: `--resume <id> --fork-session`, plus `--resume-session-at <message uuid>`
     to fork at a message.
4. **Session listing is on disk.** No control request lists local sessions; `list_cloud_sessions` is
   cloud-only. The SDK's `listSessions` reads `~/.claude/projects/<cwd with every non-alphanumeric
   character replaced by ->/*.jsonl` (`$CLAUDE_CONFIG_DIR` replaces `~/.claude`; names longer than 200
   characters get a hash suffix).
5. **Hook output needs a launch flag.** Without `--include-hook-events`, only `SessionStart` hooks are
   reported. With it, `PreToolUse`, `PostToolUse` and `Stop` arrive too, with `stdout`, `stderr` and
   `exit_code`.
6. **Fast mode needs an opt-in.**
   - In SDK sessions `fast_mode_disabled_reason` is `sdk_opt_in_required` until the host sends
     `apply_flag_settings {fastMode:true}`.
   - After that, `fast_mode_state` and `fast_mode_disabled_reason` on `result`/`initialize` report
     whether fast mode can serve. On this account it said `extra_usage_disabled`, and turns stayed at
     `speed: "standard"`.

## 1. Effort (EFF-B, EFF-C, EFF-D)

`claude-effort.ndjson`, launched with `--model haiku`.

Effort levels the models list (`initialize.models[]`, line 10):

| Models | `supportsEffort` | `supportedEffortLevels` |
|---|---|---|
| `default`, `opus`, `fable`, `sonnet`, `haiku`, Fable 5.1, Sonnet 5, Opus 5, Fable 5, Opus 4.8, Opus 4.7 | true | low, medium, high, xhigh, max |
| Opus 4.6, Sonnet 4.6 | true | low, medium, high, max |
| Haiku 4.5 | absent | absent |

Per-model fields: `supportsFastMode` is true only for `default`, `opus`, `fable`, Opus 5 and Opus 4.8.
`supportsAutoMode` and `supportsAdaptiveThinking` are true on every model that supports effort.

The sequence:

| Lines | What happened |
|---|---|
| 12 | `get_settings` at start: `applied.effort: "medium"` (from user settings) |
| 13–17 | `apply_flag_settings {effortLevel:"low"}` succeeds; `applied.effort: "low"` |
| 18–30 | Bat-and-ball turn at low: no thinking block and 6 output tokens |
| 31–35 | `apply_flag_settings {effortLevel:"max"}` succeeds; `applied.effort: "max"`, but `effective.effortLevel` stays `medium` |
| 36–58 | The same question at max: a `thinking` content block, three `system/thinking_tokens` frames (50 → 300 → 492 tokens) and 447 output tokens |
| 59–63 | `{effortLevel:null}` resets to the settings default: `applied.effort: "medium"` |
| 64–68 | `xhigh` set: `applied.effort: "xhigh"` |
| 69–74 | `set_model claude-opus-4-6`: `applied.effort: "high"` (clamped) |
| 75–81 | `set_model claude-haiku-4-5-20251001`: `applied.effort: null` (no effort) |
| 82–87 | `set_model haiku`: `applied.effort: "xhigh"` (restored) |

**Proof that the second turn ran at the new effort (EFF-C).** The session's own transcript
(`~/.claude/projects/…/<session>.jsonl`) records each API request's parameters. It was not committed
because it holds the whole system prompt. The two turns sent:

```
{"model":"claude-haiku-5-5","thinking":{"type":"adaptive","display":"updates"},"output_config":{"effort":"low"}}
{"model":"claude-haiku-5-5","thinking":{"type":"adaptive","display":"updates"},"output_config":{"effort":"max"}}
```

Other effort facts:
- `system/init.per_turn_effort_active: true` (line 20). An effort change does not invalidate the prompt
  cache.
- `system/per_turn_effort_changed` (always `per_turn_effort_active: false`) is sent only when the server
  refuses per-turn effort. It did not occur. Its schema is in the binary: `{type:"system",
  subtype:"per_turn_effort_changed", per_turn_effort_active:false, uuid, session_id}`.
- `claude-effort-launch.ndjson` (line 13): with `--effort high` at launch, `applied.effort` is `"high"`
  while `effective.effortLevel` is `"medium"`.

## 2. Shift+Tab (KEY-A)

The TUI's cycle is function `ASt` in the binary, next to `canCycleToAuto`:

```
default → acceptEdits → plan → bypassPermissions (only if bypass is available) → auto (only if auto mode is available) → default
bypassPermissions → auto (if available) → default;   dontAsk → default;   auto → default
```

- **Bypass is available** only when the session was launched with `--dangerously-skip-permissions`,
  `--allow-dangerously-skip-permissions` or `--permission-mode bypassPermissions`. PurePoint's Auto
  permission launches `--permission-mode bypassPermissions`.
- **Auto is available** when the account's auto-mode gate is on and the model `supportsAutoMode`. This
  account's settings default to `auto` (`initialize.current_permission_mode: "auto"`).

So the driver's `mode_cycle` is:
1. `default`, `acceptEdits`, `plan`.
2. Then `bypassPermissions`, if the driver launched with it.
3. Then `auto`, if Claude reported `auto` as the current mode or the current model `supportsAutoMode`.

**LIVE, Claude Code 2.1.337's own TUI** (`claude-tui-shift-tab.ndjson`, `claude-capture-scripts/tui_shift_tab.py`):
the interactive `claude` ran in a pty, and the footer's mode was read after each Shift+Tab. No message was
sent.

| Launch | Footer after each press |
|---|---|
| plain (this account defaults to auto) | auto → default → acceptEdits → plan → auto → default |
| `--permission-mode default` | default → acceptEdits → plan → auto → default |
| `--allow-dangerously-skip-permissions` | auto → default → acceptEdits → plan → bypassPermissions → auto → default |

Auto is in the cycle without the session ever having been in auto: the models say `supportsAutoMode`.
The driver now matches that (kit d6ed09c). Through the daemon the cycle is `[default, acceptEdits, plan,
auto]` (`claude-live-verify.md`). Over stream-json, `set_permission_mode auto` succeeds.

## 3. Rewind and checkpoints (SES-C, SES-F)

`claude-rewind.ndjson` was launched with `--permission-mode acceptEdits`, `--session-id` and
`CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=1`. Each user message carries the client's `uuid`. That uuid is
the id `rewind_files` takes.

| Lines | What happened |
|---|---|
| 11–50 | Turn 1 writes `notes.txt` ("one") |
| 51–156 | Turn 2 (uuid `48b4…`) rewrites `notes.txt` and edits `src/app.py` |
| 157–160 | `rewind_files {user_message_id, dry_run:true}` → `{canRewind:true, filesChanged:[…notes.txt, …src/app.py], insertions:0, deletions:3}`. Nothing changed on disk. |
| 161–163 | `rewind_files {user_message_id}` → `{canRewind:true, skippedLinks:0}`. Both files are back to how they were before turn 2 (verified on disk). |
| 164–166 | Unknown message → `error: "No file checkpoint found for this message."` |
| 167–169 | `rewind_conversation {target_message_uuid}` → `{rewound:true, targetMessageUuid, prefillText:<the removed message's text>, precedingAssistantUuid, removedUserMessageUuids, firstRemovedUuids, lastKeptUuids}` |
| 170–195 | The next turn quotes turn 1 as "the last message I sent": turn 2 is gone from the model's context |
| 196–199 | `fork_conversation` → `{forked:false, error:"unsupported"}` |

Other rewind facts:
- **Without the env var** (`claude-rewind-off.ndjson:53–56`), `rewind_files` answers
  `{canRewind:false, error:"File rewinding is not enabled."}`. So the driver must launch with the env
  var.
- **Not the SDK path.** The binary's `CLAUDE_CODE_DISABLE_FILE_CHECKPOINTING` and the
  `fileCheckpointingEnabled` setting apply to the TUI, not to SDK sessions.
- **The rest of the `rewind_conversation` request schema**, from the handler, is optional:
  `last_seen_user_message_uuid`, `interrupt_if_running`, `allow_summarized_target`,
  `allow_assistant_target`, `allow_target_behind_compaction`, `held_user_message_uuids`,
  `refuse_if_usage_limited` and `expires_at`. Refusals answer `{rewound:false, …}` with a reason.
- **`rewind_files` and `rewind_conversation` are independent.**
  - "Restore files" alone puts the files back and keeps the chat.
  - "Rewind conversation" alone drops the messages from that user message on (the model forgets them)
    and leaves the files.
  - Doing both is the TUI's "restore code and conversation".
  - Accurate descriptions for SES-F:
    - **Restore files to before this message:** restores files Claude edited with its own edit tools.
      Changes made by Bash commands and files outside the project are not tracked.
    - **Rewind the conversation to before this message:** Claude forgets this message and everything
      after it. Files on disk are not changed.

## 4. Sessions (SES-A, SES-B, VIS-F)

**Listing (SES-A).** Each line of `~/.claude/projects/<sanitized cwd>/<session-id>.jsonl` is one JSON
record. The fields the SDK's `SDKSessionInfo` derives from:

| Record | Meaning |
|---|---|
| `{"type":"custom-title","customTitle":…}` | Set by `-n`, `/rename`, `rename_session` or the SDK's `renameSession` |
| `{"type":"ai-title","aiTitle":…}` | AI-generated title |
| `{"type":"last-prompt","lastPrompt":…}` | Most recent prompt |
| first `{"type":"user",…}` with text | First prompt |
| `timestamp`, `gitBranch`, `cwd` | On user and assistant records |

The SDK's listing rules:
- Title precedence: custom title, then AI title, then last prompt, then first prompt.
- Sorted by last modified, newest first.
- The file's mtime and size give `lastModified` and `fileSize`.
- The latest `custom-title` wins.

**Fork (SES-B).**
- `claude-fork.ndjson`: relaunch with `--resume <id> --fork-session`. `system/init` (line 5) carries a
  new `session_id` (`268c…`, not `b632…`), and the turn remembers the source session's first message
  (line 20).
- `claude-fork-at.ndjson`: adding `--resume-session-at <message uuid>` truncates the fork at that
  message. The uuid used was the assistant message that ended turn 1, which is `rewind_conversation`'s
  `precedingAssistantUuid`. The fork's turn quotes turn 1 as the latest message.
- The SDK docs add that a fork does not carry the source's file checkpoints.

**Titles (VIS-F).** `claude-sessions.ndjson`, launched with `-n "Demo session"`:
- The `system/session_title_changed {title}` frame arrives at startup, **before** the `initialize` reply
  (line 10).
- `rename_session {title, source:"host"}` → `session_title_changed` again (32), then `success` (33).
- `generate_session_title {description:"", persist:false}` → `{title:null}` for a two-word chat (26).
  With `persist:true` it returns the current name (29).
- `session_title_changed` is sent for names, not AI titles. An AI title reaches the session file as
  `ai-title`. The host can ask for one with `generate_session_title`.

## 5. Status (VIS-A, VIS-C, VIS-D, VIS-E)

**`claude-errors` is a MOCK PROVIDER capture:** every stream-json frame is Claude's own, but the
Messages API it called was scripted.

- **Retry (VIS-C).** `claude-errors.ndjson` ran against a local fake API (`ANTHROPIC_BASE_URL`, 529
  Overloaded, `CLAUDE_CODE_MAX_RETRIES=2`).
  - Lines 15–16 are `system/api_retry {attempt, max_retries, retry_delay_ms, error_status:529,
    error:"overloaded"}`.
  - The schema adds an optional `no_response {waited_ms, retry_wait_ms}` for a first-byte timeout.
    `error_status` is `null` for connection errors.
- **Errors (VIS-E).**
  - After the retries, an `assistant` frame with `model:"<synthetic>"`, `error:"server_error"` and
    `api_error_status:529` is followed by `result {subtype:"success", is_error:true,
    terminal_reason:"api_error", result:"API Error: 529 Overloaded. …"}` (line 18).
  - A 400 gives `error:"unknown"`, `api_error_status:400` and `result:"API Error: 400 <message>"`
    (lines 19–24).
  - The schema's error results (`error_during_execution`, `error_max_turns`, `error_max_budget_usd`,
    `error_max_structured_output_retries`) carry `errors:[string]`.
- **Compaction (VIS-D).** `claude-controls.ndjson` already holds `system/status {status:"compacting"}`
  (line 205) before `compact_boundary`, and `{status:null, compact_result:"success"}` after it (line 214). The schema adds `compact_result: success|failed`, `compact_error` and the
  internal `compact_output_chars`.
- **Rate limit (VIS-A).** The existing captures hold `rate_limit_event.rate_limit_info`
  (`claude-startup:31`):
  - Fields: `status: allowed|allowed_warning|rejected`, `resetsAt` (epoch seconds), `rateLimitType`,
    `utilization` (0–1), `surpassedThreshold`, `overageStatus`, `isUsingOverage`, and `unifiedWindows`
    per window (each with `utilization`, `resetsAt`, `status`).
  - `rateLimitType` takes one of `five_hour`, `seven_day`, `seven_day_opus`, `seven_day_sonnet`,
    `seven_day_overage_included` or `overage`.
  - `allowed_warning` is the warning before Claude blocks.

## 6. Claude-only items (CL-A … CL-J)

`claude-background.ndjson` was launched with `--permission-mode default`, `--include-hook-events` and
`--disallowedTools "Bash(touch:*)"`.

### Background tasks (CL-A)

| Lines | What happened |
|---|---|
| 30 | A Bash `run_in_background` call produces `system/background_tasks_changed {tasks:[{task_id, run_id, task_type:"local_bash", description}]}`. It is a level signal: replace the whole set with each payload. |
| 31 | `system/task_started {task_id, tool_use_id, description, is_backgrounded:true, task_type:"local_bash"}` |
| 44–46 | `get_task_output {task_id}` → `{output, total_bytes, truncated}` |
| 47–52 | `stop_task {task_id}` → `task_updated {patch:{status:"killed"}}`, `task_notification {status:"stopped", summary, output_file}`, an empty `background_tasks_changed`, then `success {}` |
| 53–55 | An unknown id also answers `success {}`. Success alone proves nothing; the task list changing does. |

### Context (CL-B)

`get_context_usage {detail:"summary"}` (lines 56–58) returns:
- `categories[{name, tokens, color, isDeferred?}]`
- `totalTokens`, `maxTokens`, `percentage`
- `memoryFiles`, `mcpTools`, `agents`, `skills`, `slashCommands`
- `messageBreakdown`, `autoCompactThreshold`, `isAutoCompactEnabled`

`detail:"summary"` makes no token-count API calls.

### Subagents (CL-C)

`claude-tools.ndjson` already holds `system/task_progress {task_id, tool_use_id, description,
subagent_type, usage:{total_tokens, tool_uses, duration_ms}, last_tool_name, summary?}`.

### Hooks (CL-D)

`claude-hooks.ndjson` used a project hook on Bash. Each hook sends:
- `hook_started {hook_id, hook_name:"PreToolUse:Bash", hook_event}` (lines 25, 31, 42)
- `hook_response {hook_id, …, stdout, stderr, output, exit_code, outcome}` (lines 30, 32, 43)

The same session without `--include-hook-events` reported only the `SessionStart` hooks. The schema
also has `hook_progress {hook_id, stdout, stderr, output}`.

### Denials (CL-E)

- A `can_use_tool` that PurePoint denied (lines 96–97) and a call that a `--disallowedTools` rule
  refused both end up in `result.permission_denials[{tool_name, tool_use_id, tool_input}]` (line 137).
- Only the rule refusal also sends `system/permission_denied {tool_name, tool_use_id,
  decision_reason_type:"subcommandResults", message}` (line 99). The schema adds `agent_id`,
  `decision_reason_code` and `decision_reason`.

### Output style (CL-F)

- `initialize` lists `output_style: "default"` and `available_output_styles: [default, Proactive,
  Concise, Explanatory, Learning]`.
- `apply_flag_settings {outputStyle:"Concise"}` succeeds (138–140). After it, `get_settings.effective
  .outputStyle` is `"Concise"`, a second `initialize` reports `output_style:"Concise"` (144), and
  `system/init.output_style` follows on the next turn (157).

### Fast mode (CL-G)

- `initialize`, `result` and `system/init` carry `fast_mode_state: off|cooldown|on` and
  `fast_mode_disabled_reason`.
- `apply_flag_settings {fastMode:true}` (146–148) turns on the SDK opt-in
  (`get_settings.effective.fastMode: true`).
- The next turn on Opus reported `fast_mode_disabled_reason:"extra_usage_disabled"` (168). That is this
  account's state.
- `{fastMode:false}` returns `sdk_opt_in_required` (185).
- Fast mode is offered only on models with `supportsFastMode`.

### MCP (CL-H, CL-I, CL-J)

`claude-mcp.ndjson` was launched with `--mcp-config` pointing at three servers:
- `demo`: a stdio server, `/tmp/scrubbed/mcp/stdio_server.py`, whose one tool asks an elicitation.
- `broken`: a missing command.
- `secure`: a local HTTP server that requires OAuth.

The session also used `--strict-mcp-config` and `--permission-mode bypassPermissions`.

| Lines | What happened |
|---|---|
| 11–13 | `mcp_status`: `demo` connected, `broken` failed (with `error`), `secure` pending |
| 43 | **Elicitation (CL-J):** `control_request {subtype:"elicitation", mcp_server_name, message, mode:"form", requested_schema, property_order}` |
| 44–45 | Answered with `control_response success {action:"accept", content:{name:"Ada", formal:true}}`. The tool returned "Good day, Ada" (55). |
| 67–69 | `{action:"decline"}` reaches the server as a decline (79). `cancel` is the third action. |
| 80–88 | **Reconnect (CL-H):** `mcp_reconnect {serverName}`. On `broken` it fails with the spawn error; on `demo` it succeeds; on an unknown name it fails with `Server not found: nope`. |
| 89–97 | `mcp_toggle {serverName, enabled:false}` → status `disabled`; `enabled:true` → connected again (106) |
| 98–100 | **Sign-in (CL-I):** `mcp_authenticate {serverName:"secure"}` → `{authUrl, requiresUserAction:true, callbackExpected:true, redirectScheme:"localhost", state, callbackPort}`. Claude listens on `localhost:<callbackPort>` for the browser's redirect. |
| 101–103 | `mcp_authenticate` on a stdio server fails: `Server type "stdio" does not support OAuth authentication` |
| 94 | A server needing sign-in shows status `needs-auth` |

More MCP schema facts:
- **URL-mode elicitation.** `mode:"url"` comes with `url` and `elicitation_id`, and finishes with
  `system/elicitation_complete {mcp_server_name, elicitation_id}`.
- **Remote callbacks.** For a client on another device, `mcp_oauth_callback_url {serverName,
  callbackUrl}` hands Claude the redirected URL.

**LIVE through the daemon, Claude Code 2.1.337** (`claude-daemon-parity.ndjson`, `claude-live-verify.md`).
`.mcp.json` held a real stdio server (`mcp_demo.py`):
- **Tool approval first.** An MCP tool call first raises a `can_use_tool` tool approval. Its elicitation
  follows only after that is answered.
- **Form mode.** It became a question with one field per schema property. The answer with no option and
  `answers` keyed by field id reached the server as `{action:"accept", content:{notes:"live check",
  target:"staging"}}`.
- **URL mode.** `mode:"url"` became a question with the URL and Done / Decline / Cancel. Done reached
  the server as `accept`, and the server's `notifications/elicitation/complete` came back as
  `system/elicitation_complete`. Claude advertised `elicitation: {form:{}, url:{}}` to the server.
- **Sign-in under a temp HOME.** `mcp_authenticate` returns the auth URL, but the sign-in cannot finish.
  Claude stores the OAuth client it registered in the macOS Keychain and cannot read it back under a
  temp HOME:
  - The callback page says "Authentication successful", but `/token` is never called.
  - `mcp_oauth_callback_url` answers "Existing OAuth client information is required when exchanging an
    authorization code".
