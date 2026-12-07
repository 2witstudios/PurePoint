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

`replay.rs` (`LIVE_DAEMON`) checks all five for scrubbing and shape, and folds the four daemon captures through the Claude driver.
