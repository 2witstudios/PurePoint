# LIVE verification: Claude through the real daemon and CLI

This is the Claude counterpart of `live-verify.md`, which covers Codex. Every row below was driven through a
real `pu-engine` daemon and the `pu` CLI against Claude Code 2.1.337 on real models (Haiku 5.5, and
Opus 5.5 for fast mode). Nothing was scripted on the model side. The run was not a driver-level
replay.

The scripts are in `claude-capture-scripts/`. The evidence is one line per step, with the result and
what was observed, in `live-verify-evidence.ndjson` (the full run) and `live-verify-open-evidence.ndjson`
(a rerun of the effort chat after the `open_session` and kit fixes). The fixtures are
`crates/pu-core/tests/fixtures/conversation/live/claude-daemon-*.ndjson`.

## What it drives

`live_verify.py` starts its own daemon (`pu-engine --socket <tmp>/d.sock`, `HOME=<tmp>/home`) and does
two things:

1. It spawns two chat agents with `pu spawn --agent claude --chat --root`, each in a scratch git repo.
   - **effort** (`<tmp>/e/work`) is on haiku.
   - **parity** (`<tmp>/p/work`) has `.mcp.json` with three servers:
     - `demo`: `mcp_demo.py`, whose tools ask a form and a URL elicitation.
     - `broken`: a missing command.
     - `secure`: the OAuth test server `opencode-server/mcp-oauth-server.py`.

     It also has `.claude/settings.json`, with `enableAllProjectMcpServers` and a PreToolUse Bash hook
     (`policy_hook.py`, which exits 2 on "forbidden").
2. It drives each row with `pu send` / `pu wait` / `pu chat` and the daemon's own IPC requests:
   `conversation_get`, `conversation_set_effort`, `conversation_set_setting`, `conversation_set_model`,
   `conversation_action` and `conversation_respond`. These are what the apps send.

The agent command is `tee_claude.py`. It execs the real `claude`, unchanged, and records every
stream-json frame each way. All of Claude's API traffic goes through `proxy.py` (`ANTHROPIC_BASE_URL`), a
pass-through to `api.anthropic.com`. The proxy records each `/v1/messages` request's model, `thinking`,
`output_config`, `speed` and last user text, plus the reply's content blocks and usage. It never
records headers. Frames, calls and API requests are merged by time and scrubbed (`scrub.py`) into the
fixtures.

## Isolation

- A temp HOME, socket and repos under `/tmp/pucl-*`. Nothing touches the user's `~/.pu` or `~/.claude`.
- `PU_*`, `CLAUDE*` and `ANTHROPIC_*` are removed from the environment.
- The signed-in account's OAuth access token is read from the Keychain. It is passed only as
  `CLAUDE_CODE_OAUTH_TOKEN` in the daemon's environment, and never written to disk or logged.
- The daemon and CLI are this worktree's `target/debug` builds.

## Running it

```
# From the PurePoint worktree. Lean flags; never override CARGO_TARGET_DIR.
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build -p pu-engine -p pu-cli
python3 docs/research/cli-parity-audits/claude-capture-scripts/live_verify.py --build "<commit>"
# Rerun one chat only: --only effort   (the parity chat runs when --only is empty)
python3 docs/research/cli-parity-audits/claude-capture-scripts/tui_shift_tab.py [-- <claude flags>]
# Modes and launch flags (Claude with this account's own login, for Remote Control):
python3 docs/research/cli-parity-audits/claude-capture-scripts/live_modes.py --real-login [--kit <kit checkout>]
# Claude Code Artifacts in a chat (two short Haiku turns per case, nothing published):
python3 docs/research/cli-parity-audits/claude-capture-scripts/live_artifacts.py
```

## Results (2026-12-07, Claude Code 2.1.337)

Full run on `pu/cli-claude` e252adba with `byo-agent-kit` 4a0d945: 17 steps, 16 PASS. The one FAIL was
`open_session`, fixed in 620afe33 (see the findings below). Effort chat rerun on 620afe33 with
`byo-agent-kit` d6ed09c: 3 of 3 PASS, `open_session` and the KEY-A cycle included. A last effort-chat run on b42b8fc3 (driver-gaps merged, kit 78df088) wrote `claude-daemon-open` (`--write open`, `live-verify-open-evidence.ndjson`): 3 of 3 PASS. Its open step also sends a message to the opened chat, and Claude answers from the resumed session.

| Step | Rows | Result | What the daemon showed |
|---|---|---|---|
| spawn on haiku | — | PASS | efforts `default, low, medium, high, xhigh, max`, current `medium` |
| Shift+Tab cycle | KEY-A | PASS (rerun) | `mode_cycle` `[default, acceptEdits, plan, auto]`, as Claude's own TUI steps (`claude-tui-shift-tab`) |
| same question at low, then max | EFF-C | PASS | `conversation_set_effort low` → the API request has `output_config.effort: "low"`; reply blocks `[text]`, 69 output tokens. `max` → `effort: "max"`; blocks `[thinking, text]`, 351 output tokens, `thinking_tokens` frames, a `reasoning` item in the snapshot. Both answer $0.05. |
| open a listed session | SES-A | PASS (rerun) | `list_sessions` → the effort session; `open_session` spawns a chat that shows its three user messages (and not the sender context); Claude is launched with `--resume <that id>`, and asked what came before it answers "The bat-and-ball cost puzzle" (`claude-daemon-open`) |
| spawn with hooks and MCP | — | PASS | output styles `default, Proactive, Concise, Explanatory, Learning`; MCP `demo` connected, `broken` failed, `secure` pending; weekly rate-limit window |
| context breakdown | CL-B | PASS | categories (System prompt, System tools, deferred tools, Skills, Messages, Autocompact buffer, Free space), total, 1M window |
| background shell, then `stop_task` | CL-A | PASS | the shell task listed as running with its command, then gone after `stop_task` |
| passing and blocking hooks | CL-D | PASS | PreToolUse:Bash completed "policy check passed"; the exit-2 one Failed / Error with "Blocked by the project policy: …" |
| output style | CL-F | PASS | `conversation_set_setting output_style Explanatory` → current Explanatory; the next API request carries the style ("Explanatory", "Insight") |
| rewind files and conversation | SES-C | PASS | options files / conversation / files_and_conversation; the written file is gone and the cut items removed |
| MCP status and reconnect | CL-H | PASS | `demo` connected, `broken` failed, `secure` needs_auth; `mcp_reconnect demo` ok |
| MCP form question | CL-J | PASS | the tool approval first (kind `tool`), then a question with fields `notes` (free text) and `target` (staging/production); the answer reaches the server as `{action: accept, content: {notes: "live check", target: "staging"}}` |
| MCP page to open (URL mode) | CL-J | PASS | a question with the URL and Done / Decline / Cancel; Done → the server gets `accept`, then `elicitation_complete`; Claude advertises `elicitation: {form, url}` |
| MCP sign-in | CL-I | PASS (start only) | `mcp_authenticate secure` → `auth_url` with PKCE and a localhost redirect. Completing it is not possible under a temp HOME (below). |
| list sessions | SES-A | PASS | the parity session with Claude's own title |
| fork at a message | SES-B | PASS | `fork {at_item_id: <second message>}` → a chat holding only the first message |
| fast mode on Opus | CL-G | PASS | `set_model opus` offers `fast_mode`; set to true, Claude reports "Fast mode is turned off by a policy." (this account's extra usage is off), so no request carries `speed` |
| `pu chat` | — | PASS | renders the conversation, including the MCP turns |

## Permission modes and launch flags (2026-12-07, Claude Code 2.1.337)

`live_modes.py --real-login` launches a chat agent as the user's `~/.pu/agent-settings.yaml` launches theirs: `launchArgs.claude: --dangerously-skip-permissions --chrome --rc`, with no project launchArgs. The run uses a temp HOME for the daemon. Claude runs with the account's own login, because Remote Control refuses a token-only login. The run was on `pu/cli-claude` with kit `fix/claude-modes` 1bb9fce, and passed 4 of 4 (`live-modes-evidence.ndjson`, fixture `claude-daemon-modes`; the kit's `claude-modes` is the same capture).

| Step | Result | What the daemon showed |
|---|---|---|
| spawn | PASS | Claude was launched with `--permission-mode bypassPermissions` and with no `--chrome`, `--rc` or `--dangerously-skip-permissions`. The current mode is `bypassPermissions`, and the picker shows Manual / Accept edits / Plan / Bypass Permissions / Auto. The chat shows the `--chrome` warning and "Remote Control is on: https://claude.ai/code/session_…" |
| plain command | PASS | `echo plain-ok` ran with no approval |
| safety check | PASS | `rm -rf $(cat stale.txt)` asked in bypass (`decision_reason_type: safetyCheck`, "Dangerous rm operation on statically-unresolvable target: command substitution output"). The chat's warning line and the card title both say so. It was denied, and `build-cache` is still there |
| plan and back | PASS | `conversation_set_mode plan`, then a plan, approved. Claude reported `bypassPermissions` on `system/status` without any request of ours, and the header followed it |

Findings:

- **The prompts on bypass-launched chat agents are Claude's safety checks, not mode drift.** Every recorded frame of the 22 chat agents running in this repo was checked:
  - All 524 `system/init` frames say `bypassPermissions`.
  - The only `set_permission_mode` requests were the daemon restoring `bypassPermissions` on restart.
  - Of the 11 approval requests, 4 are `AskUserQuestion` and 7 are safety checks Claude makes even in bypass: an `rm` on a command-substitution target, an `rm` on the working directory or above, and commands Claude cannot be sure it parsed.

  These now say why, on the card and in the chat. Claude Code's own escape hatch is `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS`, which lets such `rm` commands run unasked in bypass; PurePoint does not set it.
- **Two different modes were both labelled "Auto" (fixed).** The picker's "Auto" on a non-bypass agent was Claude's classifier mode. That mode still asks, and a choice in the picker is replayed on every restart. Modes now carry Claude Code's own titles.
- **Mode changes Claude makes by itself reached the header only at the next turn (fixed).** An approved plan, or Remote Control, is reported on `system/status.permissionMode`, which the driver now reads.
- **`--chrome` and `--rc` were forwarded but ignored.** Current source put them on Claude's command line, where `-p` stream-json mode does nothing with them:
  - `--rc` starts no bridge.
  - `--chrome` gives the same tools and MCP servers as without it.

  `--rc` / `--remote-control [name]` now go through Claude's `remote_control` request, and `--chrome` is dropped from the command line with a warning in the chat. With a token-only login (`CLAUDE_CODE_OAUTH_TOKEN`), Claude fails the bridge (`failure_kind: auth`) and refuses the request (`remote_control_auth`, error "/login"). The chat shows that once, as "Remote Control didn't start: sign in to Claude Code again (/login)."
- **This repo's own `.pu/config.yaml` sets claude launchArgs** (`--dangerously-skip-permissions --model opus --remote-control`). These replace the machine's `~/.pu/agent-settings.yaml` launchArgs entirely, so agents here never got `--chrome`.

## Findings

- **`open_session` showed an empty chat (fixed, e252adba).** The host kept a driver's history only for
  forks, and read Claude's transcript only for forks. An opened session is now treated like a fork's
  copy for Claude, Codex and ACP. Tests:
  - `given_an_opened_claude_session_should_show_its_history_claude_does_not_replay`
  - `given_a_fork_or_an_opened_session_should_show_the_history_the_driver_reads`
- **Claude history showed the sender context as a message (fixed, 620afe33).** The daemon sends each
  message's sender context as a separate text block. Reading the transcript back (open, fork, `/resume`)
  turned that block into an extra user message. Test:
  `given_a_claude_fork_should_copy_its_source_history_through_the_fork_point`.
- **Auto was missing from the Shift+Tab cycle (fixed, kit d6ed09c).** The driver added `auto` only after
  Claude had been in it. Claude's own TUI offers it whenever the model `supportsAutoMode`.
- **MCP OAuth cannot complete under a temp HOME.** Claude keeps the OAuth client it registered in the
  macOS Keychain. Under a temp HOME it cannot read that client back, so it never exchanges the code:
  - The callback page says "Authentication successful", but `/token` is never called, and the server
    stays `needs_auth`.
  - `mcp_oauth_callback_url` answers "Existing OAuth client information is required when exchanging an
    authorization code".

  This is a limit of the isolated run, not of the daemon.
- **Output style is in the messages, not the system prompt.** Claude sends the chosen style's
  instructions as a reminder in the request's messages. The proxy checks both.
- **Max effort thinks, low does not, on the same question.** Haiku 5.5 with adaptive thinking
  (`display: "updates"`) returned a thinking block only at max. Its text is not sent (signature only), so
  the observable difference is the block, the `thinking_tokens` frames and the output tokens (69 vs 351).

## Fixtures and tests

| Fixture | Test (`crates/pu-core/src/conversation/claude_live_tests.rs`) |
|---|---|
| `claude-daemon-effort` | `given_the_daemon_effort_capture_should_ask_the_same_question_at_low_then_max_and_think_only_at_max` |
| `claude-daemon-parity` | `given_a_live_blocking_hook_should_show_it_failed_with_what_it_said_next_to_a_passing_one`, `given_an_output_style_chosen_through_the_daemon_should_reach_claude_and_the_next_request`, `given_live_mcp_questions_should_offer_a_form_and_a_page_and_answer_each_as_recorded` |
| `claude-daemon-open`, `claude-daemon-open-transcript.jsonl` | pu-engine `chat_sessions.rs` `given_the_live_open_session_capture_should_read_back_what_the_opened_chat_showed`: the listed id is the one opened and resumed, the history read from the session file is exactly what the opened chat showed (no sender context), and Claude recalled the earlier question |
| `claude-daemon-fork` | the forked chat's Claude starting on `--resume --fork-session`, from the first full run (the second run's fork showed its history before its Claude had started); scrub, shape and the fold (`replay.rs` `LIVE_DAEMON`) |
| `claude-tui-shift-tab` | kit `given_auto_mode_on_for_the_model_should_step_through_auto_as_claudes_tui_does_from_launch` |
| `claude-daemon-modes` | `claude_live_tests.rs` `given_launch_args_with_chrome_and_rc_should_launch_claude_in_bypass_and_ask_it_for_remote_control`; kit `claude-modes`: `given_the_live_bypass_launch_should_show_the_real_mode_why_claude_asked_and_the_remote_control_link` |

`replay.rs` (`LIVE_DAEMON`) checks all six for scrubbing and shape, and folds the five daemon captures through the Claude driver.

## Claude Code Artifacts in a chat (2026-12-07, Claude Code 2.1.337)

`live_artifacts.py` spawns a Claude chat agent through the daemon with a temp HOME and runs two one-word Haiku turns. It passed 2 of 2 (`live-artifacts-evidence.ndjson`). Nothing was published.

| Case | Result | What Claude was given and reported |
|---|---|---|
| default | PASS | Launched with `CLAUDE_CODE_ARTIFACT=1`. The first turn's `system/init` lists `claude-artifacts` as `pending` (source `dynamic`). The second lists it as `connected` with 41 `mcp__claude-artifacts__*` tools |
| the person's `CLAUDE_CODE_ARTIFACT=0` in the daemon's login environment | PASS | Launched with `0`. Neither init lists the server, and no artifact tools load |

A direct `claude -p` run with `CLAUDE_CODE_ARTIFACT=1` in the environment and `--settings '{"env":{"CLAUDE_CODE_ARTIFACT":"0"}}'` also lists no `claude-artifacts` server. Claude applies its settings `env` over the process environment, so a `settings.json` value wins too.

## The bypass removal waiver in chat mode (2026-12-07, Claude Code 2.1.337)

`CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` was checked in the binary (`~/.local/share/claude/versions/2.1.337`, fixed-string greps) and live. PurePoint does not set it.

What the binary shows:
- Every ask that a safety check raises names a circuit breaker. In bypass mode the waiver lifts only one breaker, `dangerousRemoval`, the only one marked `waivableInBypass`. That breaker covers:
  - "Dangerous rm operation on …": a command-substitution target, the working directory or a parent, or `*`.
  - "Claude Code can't be sure it read this command the way the shell will" (`unparsed_line`).
  - A `sh -c` script that runs `rm` and could not be checked.
- These breakers are bypass-immune and keep asking even with the waiver: `removalCheckedWhenRun` (a removal Claude converts to "checked when run"), `unfinishedCheck` ("The permission check for this command did not finish, so its safety checks did not run."), `outsideReadsBlocked`, `restrictedMode`, `connectorFileSend`, `claudeChatsRead` and `memoryAfterChatsRead`.
- The waiver has no effect when any of these hold:
  - deny or ask rules on the Bash or edit tools, or `blockReadsOutsideWorkingDirectories`;
  - PermissionRequest hooks, or hooks and organisation approvals still loading;
  - managed settings that cannot be read;
  - `CLAUDE_CODE_CHILD_SESSION`.
- Claude removes the variable from its tools' subprocess environment.

| Case | Result |
|---|---|
| Daemon, bypass chat (`--dangerously-skip-permissions`), the variable set (`waiver_env: 1` in Claude's environment, mode `bypassPermissions`), Haiku: `rm -rf "$(dirname <tmp>/victim/x)"` | Still asked: "Claude's safety check asks even in Bypass Permissions: Dangerous rm operation on statically-unresolvable target: command substitution output", with the warning notice. The folder was kept |
| Same chat: `cd build-cache && rm -rf *` | Did not ask |
| Plain `claude -p --dangerously-skip-permissions --output-format stream-json`, clean temp HOME, no stdio permission route, the same `rm`, without the variable | `system/permission_denied` (`decision_reason_type: safetyCheck`), and the folder was kept |
| The same with `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS=1` | The same denial. In `-p` mode Claude prints none of its startup messages for the variable |

So in chat (`-p` stream-json) mode, 2.1.337 ignores the waiver, and a bypass-launched chat still stops on these safety checks. The chat shows each one with its reason.

## Safety checks allowed in a bypass chat (2026-12-07, Claude Code 2.1.337)

Since Claude ignores its waiver in `-p` mode (above), the daemon opens a Claude chat launched in bypass permissions with the kit's `OpenOptions::allow_safety_checks` (kit `fix/cr4-claude`). `live_safety_allow.py` spawns one through the daemon with a temp HOME and `launchArgs.claude: --dangerously-skip-permissions`, and runs Haiku. It passed 2 of 2 (`live-safety-allow-evidence.ndjson`).

| Step | Result | What happened |
|---|---|---|
| bypass: `rm -rf "$(dirname <tmp>/victim/x)"` | PASS | No card, and the folder was removed. The chat shows the warning "Allowed in Bypass Permissions: Dangerous rm operation on statically-unresolvable target: command substitution output", then the command. `CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` was not in Claude's environment |
| Plan, then the same kind of command | PASS | Plan mode did not run it: Claude presented a plan, which was denied. Nothing was allowed, and the folder was kept |

