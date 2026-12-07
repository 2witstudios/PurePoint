# Live captures (CHAT-1.1)

Real sessions with signed-in agents on macOS, 2026-12-01, recorded to prove which data the chat redesign can rely on. Findings, per design element: `docs/research/chat-parity-findings.md`.

Same line format as the fixtures one level up: `{"dir":"in","frame":…}` is what the agent sent, `{"dir":"out","frame":…}` is what the client sent, `{"call":…}` is what the person did (send, respond, a control) just before the frames it caused.

## How they were made

A scripted client (not the drivers) ran each agent with exactly the launch the drivers use, in a scratch git repository (`/work`: `README.md`, `src/app.py`, `red.png`, a `shout` skill in `.claude/skills` and `.agents/skills`, a `/hello` command in `.claude/commands`, and for OpenCode an `opencode.json` that sets `edit` and `bash` to `ask`):

| Agent | Version | Launch | Model |
|---|---|---|---|
| Claude Code | 2.1.333 | `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool=stdio --model haiku` (plus `--permission-mode default` in `claude-permissions`, which is what the driver sends for Ask; this machine's own default is `auto`) | claude-haiku-5-5; one turn on sonnet |
| Codex | codex-cli 0.171.0, ChatGPT login | `codex app-server` | gpt-6.1-sol (low effort); one turn on gpt-5.6-luna |
| OpenCode | 2.1.3 | `opencode acp` | opencode-go/beam-contributor; turns on glm-5.3-flash and claude-haiku-5-5 |

The client sends requests the drivers do not send yet (`set_model`, `turn/steer`, `session/set_config_option`, …), so these files are not replayed frame for frame. `replay.rs` checks that every line is a frame or a call with nothing scrubbed left in it, and that today's drivers fold each file to a reply. The drivers that add those requests (CHAT-2.2 to 2.4) replay these captures against their own output.

## Scrubbing

- The scratch repository is `/work`; other temporary paths are `/tmp/scrubbed`; the home directory is `/home/user`; the host is `host.local`.
- Emails are `user@example.com`; organisation names `Example Org`; account, user and installation IDs are zeroed or `user-REDACTED`; the time zone in `/cost` output is `UTC`; thinking signatures are `REDACTED`.
- Streamed deltas were scrubbed as whole blocks (a path can be split across them) and re-split into the same number of frames, so concatenating them gives valid JSON and the same text.
- Lists that came from this machine's own plugins and skills were shortened, keeping the first few entries and every entry the session used: Claude's `initialize.commands` / `agents`, `system/init` `tools` / `slash_commands` / `skills` / `plugins` / `mcp_servers`, `mcp_status`, `get_context_usage.gridRows`; Codex `skills/list` and `mcpServerStatus/list`; OpenCode's model `configOptions`. No other frame was changed or dropped.

## What each file covers

| File | Covers |
|---|---|
| `claude-startup` | `control_request initialize` → reply with `commands` (name, description, `argumentHint`), `agents`, `models`, `account` (line 10); `list_models` (13); `mcp_status` (16); `file_suggestions` (19); `system/init` with `skills`, `slash_commands`, `mcp_servers`, `permissionMode`, `capabilities` (22); per-message usage (`message_start`, `message_delta`); `rate_limit_event` with `resetsAt` (31); `result` with `usage`, `total_cost_usd`, `modelUsage.contextWindow` (32); `get_context_usage` (35); `get_session_cost` (38) |
| `claude-commands` | custom command `/hello Ada` (11–23); skill as a command `/shout` (24–45); built-in `/context` (46–50) and `/cost` (51–55) answered locally; a skill asked for in words (56–76); an `@README.md` mention expanded with no tool call (77–88); an image content block (89–108) |
| `claude-tools` | Write with `tool_use_result.structuredPatch: []` for a new file (48); Read, then Edit with `structuredPatch` hunks (122); Bash (156); a subagent through the Agent tool: `task_started` (226), frames with `parent_tool_use_id` (227–234), `task_progress`, `task_updated`, `task_notification`, the Agent tool result (237) |
| `claude-permissions` | `can_use_tool` for Write approved (44–46) and for Bash denied (98–102), with `permission_suggestions` |
| `claude-controls` | `set_model` → local-command echo and reply (24–27, 41–44); a turn on the new model (28–40); `set_permission_mode` acceptEdits / plan / default (45–47, 96–102); a message sent mid-turn with a `uuid`: `command_lifecycle` queued → started → completed, run as the next turn (111–171); a queued message cancelled with `cancel_async_message` (177–184); `/compact` → `compact_boundary` with `pre_tokens`/`post_tokens` (203–219); `get_context_usage` after compaction (242) |
| `claude-steer` | a message sent mid-turn with `priority: "now"`: the running tool call is cut short, the turn ends, and the message runs at once as the next turn (26–111) |
| `claude-effort` | CLI-parity captures, 2026-12-06, Claude Code 2.1.335 (findings: `docs/research/cli-parity-audits/claude-captures.md`). `apply_flag_settings {effortLevel}` low → turn → max → turn, `null`, `xhigh`, then `set_model` to models with fewer or no levels, each followed by `get_settings` (`applied.effort`) |
| `claude-effort-launch` | `--effort high`: `get_settings.applied.effort` (no turn) |
| `claude-rewind` | `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING=1`: two editing turns; `rewind_files` dry run, real and unknown id; `rewind_conversation`; a turn after it; `fork_conversation` refused |
| `claude-rewind-off` | `rewind_files` without the checkpointing env var |
| `claude-rewind-settings` | file checkpointing turned on through `--settings {"env":{"CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING":"1"}}`, as the driver launches it |
| `claude-sessions` | `-n` name: `session_title_changed`; `generate_session_title`; `rename_session` |
| `claude-fork`, `claude-fork-at` | `--resume --fork-session`, and with `--resume-session-at` |
| `claude-errors` | **MOCK PROVIDER** (a scripted Messages API; every stream-json frame is Claude's own): `api_retry` on 529, then error results for 529 and 400 |
| `claude-background` | a background Bash task, `get_task_output`, `stop_task`; `get_context_usage` summary; a denied `can_use_tool` and a `--disallowedTools` refusal (`permission_denied`, `result.permission_denials`); `apply_flag_settings` `outputStyle` and `fastMode` |
| `claude-hooks` | `--include-hook-events`: `hook_started`/`hook_response` for PreToolUse, PostToolUse and Stop |
| `claude-mcp` | `mcp_status`; `elicitation` accepted and declined; `mcp_reconnect`, `mcp_toggle`, `mcp_authenticate` (OAuth and stdio) |
| `claude-daemon-effort` | **REAL MODEL through the pu daemon** (Claude Code 2.1.337, `claude-live-verify.md`). Frames from `tee_claude.py`, merged with `{"call":…}` lines for each daemon request and `{"call":"api_request"}` lines for each `/v1/messages` request (its `thinking`, `output_config` and reply blocks). A turn on haiku (1–23); `conversation_set_effort low` → `apply_flag_settings` (24–25); the question → request at effort `low`, reply `[text]` (26–58); `max` (59–62) → the same question, a thinking block and `thinking_tokens` (63–92); `list_sessions` and `open_session` (93–94; this first attempt showed the sender context as a message, fixed in 620afe33; the passing run is `claude-daemon-open`) |
| `claude-daemon-parity` | **REAL MODEL through the pu daemon**, same format. `context_breakdown` (24–25); a background shell and `stop_task` (27–77); a passing and an exit-2 PreToolUse hook (78–131, `hook_response` exit 2 at 112); `output_style` Explanatory (132–164); a Write, then rewind files and conversation (165–218); `mcp_reconnect` (219–221); an MCP tool approval, then a form elicitation and its answer (222–316); a URL elicitation, Done and `elicitation_complete` (317–403); `mcp_authenticate` (404–408); `list_sessions`, fork (409–410); `set_model opus`, `fast_mode` (411–442) |
| `claude-daemon-fork` | **REAL MODEL through the pu daemon**: the chat made by `fork {at_item_id}` starting Claude on `--resume --fork-session` (first full run) |
| `claude-daemon-open` | **REAL MODEL through the pu daemon**, same format; `open_session` passing. `list_sessions` (1) and its result (`{"call":"listed"}`, 2); `open_session` on that session (3); the user messages the opened chat showed (`{"call":"opened"}`, 4); a message to the opened chat (5); Claude launched by the daemon with `--resume <that id>` (`{"call":"launch"}`, 6); the turn, in which Claude recalls the bat-and-ball question (7–32, API request and reply at 24) |
| `claude-daemon-open-transcript.jsonl` | Claude's own session file (`~/.claude/projects/-work/<id>.jsonl`) that `open_session` read, scrubbed: the effort chat's three exchanges, including the daemon's sender-context blocks |
| `claude-daemon-modes` | **REAL MODEL through the pu daemon**, same format, from `live_modes.py --real-login`. The temp HOME's `~/.pu/agent-settings.yaml` has `launchArgs.claude: --dangerously-skip-permissions --chrome --rc`, and the project config sets no launchArgs. Claude runs with the account's own login, which Remote Control needs. The daemon launches it with `--permission-mode bypassPermissions` and no `--chrome` or `--rc` (`{"call":"launch"}`). The driver sends `remote_control {enabled: true}`, which is answered with the session link (connect link REDACTED), and `bridge_state` goes ready → connected. `echo plain-ok` runs with no ask. `rm -rf $(cat stale.txt)` asks anyway (`decision_reason_type: safetyCheck`) and is denied. Then `conversation_set_mode plan`, a plan, and its approval: Claude reports `bypassPermissions` on `system/status` by itself. The kit's `claude-modes` is the same capture |
| `claude-tui-shift-tab` | **Claude Code 2.1.337's interactive TUI** in a pty (`tui_shift_tab.py`), no message sent: `{"call":"launch"\|"key"\|"screen"}` with the footer's mode after each Shift+Tab, for a plain launch (1–12), `--permission-mode default` (13–22) and `--allow-dangerously-skip-permissions` (23–36) |
| `codex-startup` | `initialize` (1–3); `thread/start` (4–7); `model/list` (15); `skills/list` (17); `account/read` (19); `account/rateLimits/read` with `resetsAt` (23); `mcpServerStatus/list` (27); a turn with `thread/tokenUsage/updated` carrying `modelContextWindow` (39) and `account/rateLimits/updated` |
| `codex-inputs` | a `skill` input item (7–36); a `mention` input item (37–56); a `localImage` input item (57–70) |
| `codex-tools` | `untrusted` approval policy: `item/commandExecution/requestApproval` accepted (40–42), declined (74–76) and accepted (120–122); a sub-agent: `subAgentActivity` started (164), the child thread's own `turn/started` with the parent's `rootTurnId` (170), `collabAgentToolCall` wait (175), the child's approval (178) and reply (190), `subAgentActivity` completed (197) |
| `codex-patch` | `apply_patch` as `fileChange` items with a unified `diff` per change (40, 80); `item/fileChange/requestApproval` accepted (42–44) and declined (82–84); `turn/diff/updated` (48) |
| `codex-controls` | per-turn `model` + `effort` (36); per-turn `approvalPolicy` + `sandboxPolicy` (50); `turn/steer` mid-turn (80–82), taken into the same turn as a new `userMessage` item (324) with one `turn/completed` (575); `thread/compact/start` → a turn holding a `contextCompaction` item (577–586) |
| `opencode-startup` | `initialize` with `promptCapabilities.image` (2); `session/new` with `configOptions` model / effort / mode (4); `available_commands_update` (7); `usage_update {used, size, cost}` (10); `PromptResponse.usage` (11) |
| `opencode-inputs` | a `resource_link` prompt part (5–16); an image part on a model that cannot read images (17–28); `/shout` sent as text (29–37) |
| `opencode-controls` | `session/request_permission` for an edit with a `diff` (old/new text) approved (12–14) and a shell command rejected (25–27); `session/set_mode` (31–33); `session/set_config_option` for mode and model with `config_option_update` (34–41); a model whose provider is not signed in (42–44); a second prompt while one runs, refused (52–54); `/compact` → `session_info_update` with `_meta["opencode/compaction"]` (59–63) |
| `opencode-model` | a model switch that works (5–14); `session/set_mode` plan and a turn in it (15–23) |
| `opencode-image` | an image part read by a vision model (5–13) |

## OpenCode 2.1.3 parity captures (2026-12-07)

Made by the same kind of scripted client for the CLI-parity work, in scratch repos (`/work`). These clients declare
`elicitation.form`, `session.compaction` and `_meta["opencode/child-session-updates"]`, except where noted. Models:
`opencode-go/claude-haiku-5-5` and `opencode-go/glm-5.3-flash`. The retry and error files use a local fake
OpenAI-compatible provider (`fakeprov/m1`), declared in the scratch repo's `opencode.json`. Findings:
`docs/research/cli-parity-audits/opencode-acp-captures.md`. Most of them open with a cold-service `session/new`
failure (`errorName: ServiceUnavailableError`) followed by a retry that works.

| File | Covers |
|---|---|
| `opencode-question` | `question` tool (13–14); `elicitation/create` with JSON-RPC id 0, a single-choice `oneOf` and a multi-choice `items.anyOf`, each with a `q{i}_custom` field (15); the answer (16–17); the tool result `metadata.answers` (18) and the reply that uses it (19) |
| `opencode-subagent` | a `subagent` tool (13–14, 16, 23); `opencode/session/child_update` status `created`/`running`/`completed` (15, 17, 22) and child `update`s with prefixed tool ids (18–21) |
| `opencode-subagent-no-opt-in` | the same without the opt-in: child updates as `session/update` on the parent with `_meta["opencode/child-session"]` (14–17) |
| `opencode-edit-no-lsp` | an edit in a TypeScript project: `rawOutput.metadata.files`, no diagnostics on 2.1.3 (15) |
| `opencode-lsp-configured-edit` / `-write` | the same project with an explicit `lsp.typescript` server in `opencode.json`: still no diagnostics, and no server process started; `write` metadata is `{truncated:false}` (15) |
| `opencode-retry` | **MOCK PROVIDER** (`fakeprov/m1`). `session_info_update._meta["opencode/retry"]` set (13, 15) and cleared with `null` (14, 16); a provider 401 → `-32000 Authentication required` (22) |
| `opencode-errors` | **MOCK PROVIDER** (`fakeprov/m1`). a context-length 400: automatic compaction `in_progress` → `compaction_summary_chunk` → `failed` with `error` (10–13), then `-32603` with `data.errorName: "provider.invalid-request"` (14) |
| `opencode-retry-cancel` | **MOCK PROVIDER** (`fakeprov/m1`). `session/cancel` during a retry wait → `stopReason: cancelled` with `_meta["opencode/retry"]` (13–16) |
| `opencode-quota` | **MOCK PROVIDER** (`fakeprov/m1`). A turn that replies (9–13); a provider `insufficient_quota` 429 → `-32603` `errorName: provider.quota` (16); a `FreeUsageLimitError` body → `provider.free-limit` with OpenCode's own message (19) |
| `opencode-subagent-nested` | **MOCK PROVIDER** (`fakeprov/m1`). A subagent that runs a subagent. Nesting needs `agent.general.permission.subagent: "allow"` and `experimental.subagent_depth: 2`; by default subagents get no `subagent` tool and the depth limit is 1. Child updates come at `depth` 1 (13, 15–17, 19, 23–25), and the grandchild's at `depth` 2 with the child as `parentSessionId` (18, 20–22). |
| `opencode-1196-lsp-diagnostics` | **OpenCode 1.19.6**, the last LSP-capable release, with `typescript-language-server`; **MOCK PROVIDER** scripting two `edit` calls. `"lsp": true` in a TypeScript project. The first edit makes a type error, and its `rawOutput.metadata.diagnostics` carries it (`{path: [{range, severity, message, code, source}]}`, 0-based) (15). The second edits another file, and its map still holds the first file's error next to its own empty list (19). The file path must be the project's real path (`/private/tmp/…` on macOS), or the file counts as outside the project and no server is started. |
| `opencode-sessions` | effort set (11–13); `PromptResponse.usage.thoughtTokens` (19); `/compact` with `compaction_update` and `compaction_summary_chunk` (20–31); model switches that reset or drop the effort option (32–46); an invalid effort (47–49); `session/list` with titles (50–52, 69–71); `session/fork` (53–61); `session/close` (62–64); `session/resume` (65–68) |
| `opencode-title` | `session/list` before the first turn (6–8), right after it ends, still the `New session - <time>` placeholder (18–19), and 3 s later with the generated title (21–22) |
| `opencode-title-id` | `session/list` with the string JSON-RPC id `"title-1"`, answered with the same id (4–5) |
| `opencode-fork` | a turn (9–13); `session/fork` (14–15); `session/load` of the copy replaying its history (16–20); a turn in the copy that remembers the first (22–26) |
| `opencode-skills` | a repo with a project skill and a custom command: `available_commands_update` lists the command and no skill (5) |

## Codex 0.173.0 parity captures (2026-12-06/07)

**MOCK PROVIDER** unless the table says **real**. The `.ndjson` files ran the real `codex app-server` (`codex-cli 0.173.0`) against a scripted Responses-API provider (`model_providers.mock_provider`, an isolated `CODEX_HOME`, `/home/user/.codex` here), because the ChatGPT account had no quota. Every app-server frame is Codex's own; only the model's output, rate-limit headers, HTTP errors and `/alpha/search` results are scripted. The client is the scripted app-server client in `docs/research/cli-parity-audits/codex-capture-scripts/` (`cap.py`, `mock.py`), not the driver. Call lines carry a `note`, and `{"call":"restart"}` separates app-server processes in one file. These are copies of the byo-agent-kit fixtures of the same name, which the kit's Codex replay tests play frame by frame. Findings and line pointers: `docs/research/cli-parity-audits/codex-captures.md`. The same features driven end to end through the daemon and CLI: `docs/research/cli-parity-audits/live-verify.md`.

| File | Model | Covers |
|---|---|---|
| `codex-slash` | MOCK PROVIDER | `/fast`, `/compact` and `/plan sketch it` sent as literal `turn/start` text: the app-server runs no command and the model gets the text, so the driver handles each one itself (CX-I) |
| `codex-sessions` | MOCK PROVIDER | `thread/name/set`, `thread/list`, `thread/fork`, `thread/revert` (files not restored), `deprecationNotice` (SES-A/B/D, VIS-F) |
| `codex-status` | MOCK PROVIDER | both rate-limit windows, sparse null updates, a stream-drop retry, a 429 usage limit, compaction, `configWarning` (VIS-A to VIS-E) |
| `codex-review` | MOCK PROVIDER | `review/start` baseBranch and commit, the review-mode items, detached delivery rejected (CX-D) |
| `codex-review-targets` | MOCK PROVIDER | `review/start` uncommittedChanges ("current changes") and custom instructions, each run inline to `turn/completed` (CX-D) |
| `codex-plan` | MOCK PROVIDER | Plan `collaborationMode`; the `item/tool/requestUserInput` round trip (17–19, VIS-G); the `plan` item; "Implement the plan." in Default (57–58, CX-B/C) |
| `codex-usage-limit` | **real** (OpenAI account) | rate limits at 100% / reached (8), `willRetry` reconnects (32–36), a sparse update for another limit id (38), `usageLimitExceeded` (40), the failed `turn/completed` (42) (VIS-A, VIS-C, VIS-E) |
| `codex-image` | **real** (OpenAI; a past session's history read, no turn run) | `thread/items/list` → `imageGeneration` items with `savedPath`, `revisedPrompt`, inline `result` (CX-H) |
| `codex-summary` | MOCK PROVIDER | `reasoning.summary` detailed / none / auto / concise and the summary part and text deltas (CX-A) |
| `codex-settings` | MOCK PROVIDER | `serviceTier` values, per-turn `sandboxPolicy` effects, `thread/start.sandbox` values (CX-E, CX-F) |
| `codex-web` | MOCK PROVIDER | `webSearch` with `results` (a scripted `/alpha/search`) and the hosted action kinds (CX-G) |
| `codex-elicit` | MOCK PROVIDER, real stdio MCP server | MCP tool approval and form elicitation: accepted with content, declined, cancelled; approval kept for the session (VIS-G) |
| `codex-config` | MOCK PROVIDER, no model turn | `config/read {cwd}` with `plan_mode_reasoning_effort = "high"`, then unset after `restart` → `null` (KEY-A, CX-C) |
| `codex-daemon-live-verify` | MOCK PROVIDER, through a real daemon | `live_verify.py` steps, not frames: a header line (build, kit, codex version), then one line per step with the request, the daemon's answer, snapshot fields and `model_saw` (what the mock model received). 18 steps: typed `/model` `/goal` `/compact` `/review`, the 61 refused inventory commands, fork and rewind, usage limit and more (CX-I, CX-A…G, SES-B, SES-D, VIS-A…G). Pinned by `replay.rs` `given_the_codex_daemon_run_should_hold_every_step_passing_with_what_the_model_saw` |
| `codex-tui-shift-tab.txt` | MOCK PROVIDER home, no model turn | KEY-A: Codex's own TUI in a pseudo-terminal. Shift+Tab steps Default → Plan → Default → Plan ("Plan mode (⇧tab to cycle)" in the footer), so the cycle is the two modes. Entering Plan also says "Model changed to gpt-6.2-sol medium for Plan mode": Codex's Plan preset sets medium effort. Text the TUI drew after each key, control sequences removed; made by `codex-capture-scripts/m13_tui_shift_tab.py` |
