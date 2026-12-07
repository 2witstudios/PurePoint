# LIVE verification: Codex through the real daemon and CLI

Claude's run through the daemon is in `claude-live-verify.md`.

`codex-capture-scripts/live_verify.py` checks each Codex parity feature end to end. It runs the real
`codex app-server` (0.173.0) under the real `pu-engine` daemon and `pu` CLI, with the byo-agent-kit
Codex driver in between. Only the model is scripted.

**MOCK PROVIDER.** The account has no quota, so `codex` talks to a scripted Responses API
(`codex-capture-scripts/mock.py`, its `respond` hook) through an isolated `CODEX_HOME`. Everything
from the HTTP request onwards is the shipping code.

## What it drives

| Path | How |
|---|---|
| Messages | `pu spawn --agent codex --chat --root`, `pu send`, `pu wait`, `pu approve`, `pu chat` |
| Settings | IPC `conversation_set_setting` (`service_tier`, `reasoning_summary`, `sandbox`), `conversation_set_effort` |
| Mode | IPC `conversation_set_mode plan` |
| Actions | IPC `conversation_action`: `implement_plan`, `review` (base branch, uncommitted, custom), `rewind`, `fork` |
| Questions | IPC `conversation_respond` with the answers |
| Compaction | IPC `conversation_compact` |
| Slash commands | `pu send /fast`, `pu send /rename Live check`, `pu send /plan sketch it`, and `pu send --json /<name>` for each terminal-only command |

Settings, mode and actions have no CLI command. The script sends them to the daemon socket as the
apps do: one NDJSON request per connection, the protocol in `crates/pu-core/src/protocol/mod.rs`.

For each step it checks three things: the daemon's answer, the conversation snapshot
(`conversation_get`), and the request body the model received. The model-side fields are
`service_tier`, `reasoning`, the last user text and the Plan-mode instructions.

The mock model answers by what each request asks: "Ask me first" calls `request_user_input`,
"Search the web" calls the standalone `web.run` search (answered from the mock's `/alpha/search`),
"Retry me" drops the stream once and answers the reconnect after 4 s, and "Hit the limit" gets a
429 `usage_limit_reached`.

## Isolation

- **Daemon:** a second `pu-engine` with `--socket <tmp>/d.sock` and `HOME=<tmp>/home`. It shares
  no state, socket or binaries with the daemon you use, and no `PU_*` variables leak in.
- **Binaries:** built into this worktree's `target/` and run from there. Nothing is installed.
  There is no `xcodebuild` or app build.
- **Repo:** a throwaway git repo in `<tmp>`, on branch `feature` off `main`, so the review has
  something to review.

## Running it

```sh
# From the PurePoint worktree. Lean flags; never override CARGO_TARGET_DIR.
CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0 cargo build -p pu-engine -p pu-cli
# To try an unpublished kit branch, add a temporary patch and restore the lock afterwards:
#   --config 'patch."https://github.com/2witstudios/byo-agent-kit".byo-agent-kit.path="<kit checkout>"'
#   git checkout -- Cargo.lock
python3 docs/research/cli-parity-audits/codex-capture-scripts/live_verify.py \
  --build "<what you built>" [--keep] [--out <file>]
```

The script prints PASS/FAIL per step and exits with the number of failures. Evidence goes to
`crates/pu-core/tests/fixtures/conversation/live/codex-daemon-live-verify.ndjson`, pinned by pu-core's
`given_the_codex_daemon_run_should_hold_every_step_passing_with_what_the_model_saw`: a header line, then one line per step, with
temp paths replaced by `$TMP` and `$CODEX_HOME`. A full run takes about a minute.

## Results (2026-12-07)

Build: `pu/cli-codex` b42b8fc3 with kit `cli/codex` c89193f (b6fa382 + the inventory refusals),
through a temporary patch. 18/18 pass. Codex: `codex-cli 0.173.0`. Evidence:
`live/codex-daemon-live-verify.ndjson` (MOCK PROVIDER).

| Step | Rows | Result | What was observed |
|---|---|---|---|
| Spawn a chat and run its first turn | – | PASS | Reply "ok". Settings offered: `sandbox`, `service_tier`, `reasoning_summary`. `mode_cycle` = `[accept_edits, plan]` |
| Usage windows | VIS-A, VIS-B | PASS | Two windows from the response headers: "5-hour limit" at 0.85 is `warning`, "Weekly limit" at 0.41 is `ok` |
| Settings and effort | CX-A, CX-E, CX-F, EFF | PASS | The next model request carried `service_tier: "priority"`, `reasoning.summary: "detailed"` and `reasoning.effort: "high"`. Sandbox reads `workspace-write` |
| `/fast` and `/rename` | CX-I, VIS-F | PASS | `/fast` toggled the tier off with a notice. `/rename` set the title "Live check". No slash text reached the model |
| `/model`, `/goal`, `/compact`, `/review` typed | CX-I | PASS | Sent as text with `pu send`. `/model gpt-6.2-sol`: notice "gpt-6.2-sol runs from the next turn.". `/goal Ship the add() test`: the session goal is active, with the notice "Goal active: …"; `/goal clear` then clears it, because an active goal makes Codex keep working. `/compact`: a `compaction` item, and the model got Codex's compaction prompt. `/review Check the error handling`: the review banners, and the model got only "Check the error handling". No model request started with "/" |
| Plan mode and implement | CX-C, CX-B, KEY-A | PASS | Plan-mode instructions were in the model input. A `plan_proposal` item appeared. `implement_plan` → `ok`; the mode went back to `accept_edits`; "Implement the plan." ran `apply_patch`. A `turn_diff` lists `tests/test_app.py` |
| Review against `main` | CX-D | PASS | Review action → `ok`. The model got Codex's base-branch review prompt (merge base and `git diff`). The chat shows a "Code review started" banner, a "Code review finished" banner and the review as the reply |
| Compact | VIS-D | PASS | `conversation_compact` → a `compaction` item, and the turn completed |
| Rewind | SES-D, SES-F | PASS | Rewound to "Implement the plan.": the item was removed and `tests/test_app.py` stayed on disk. The next turn's model input no longer held the rewound turns. The option says files are not restored |
| Fork | SES-B | PASS | The fork action → `spawned` a new chat on a real Codex fork (its rollout records `forked_from_id`). The new chat shows the source's history up to the rewind: "Say hi", "settings turn", "Check the error handling" (the typed `/review`), the plan, "after the rewind". It has no daemon-side notes (`/fast`, `/rename`), which Codex does not store. See finding 3 |
| Terminal-only commands | CX-I | PASS | All 61 inventory commands that reach the driver and that it does not run (`/clear` is the host's `/new`). For the 24 with a PurePoint equivalent, the receipt is `state: failed` with "/x is a Codex terminal command. <equivalent>". The other 37 (kit `NOT_IN_PUREPOINT`, e.g. `/ps`, `/stop`, `/hooks`, `/logout`) get "/x is a Codex terminal command, not available in PurePoint: <reason>". The chat keeps one warning "Not sent: “/x”. …" each, and the model got no request |
| `/plan <request>` | CX-I, CX-C | PASS | The chat entered Plan, and the one model request held only "sketch it" (plus PurePoint's sender context) with the Plan instructions |
| Codex question | VIS-G | PASS | `request_user_input` showed one question card ("Language", two options, `allow_custom`). `conversation_respond` sent the answer; the model got `{"answers":{"lang":{"answers":["pytest (Recommended)"]}}}`; the card closed and the transcript keeps "answered · pytest (Recommended)" |
| Web search | CX-G | PASS | A `web_search` item with the query "codex app-server docs" and both results (title and URL) |
| Uncommitted and custom reviews | CX-D | PASS | "Code review started: current changes" and "Code review started: Check the error handling", each followed by "Code review finished" and a completed turn |
| Dropped stream | VIS-C | PASS | While Codex reconnected, the activity was `retrying` "Reconnecting... 1/2" (attempt 1 of 2); then the reply "after reconnect", and no activity |
| Usage limit | VIS-E, VIS-A | PASS | The 429 failed the turn with `failure: usage_limit` and `retry_at_ms`, and Codex's own message showed as an error notice |
| `pu chat` | – | PASS | The CLI renders the whole conversation, including the plan, the review and the notices |

## Findings

1. **Fixed in kit 190c05c (CX-D): a review turn never ended.** Codex runs a review as an inner
   turn whose `rootTurnId` is the review turn, and `turn/completed` then names the root. The driver
   had switched to the inner turn's ID and ignored that `turn/completed`. The review therefore ran
   forever, and every later message, `/compact` and rewind waited behind it. The replay test never
   played the recorded review to its end; `given_a_recorded_review_should_end_its_turn_and_leave_nothing_running`
   now does. The same commit makes review mode match the TUI: the two banners and the review as
   the reply, without the reviewer's raw findings JSON.
2. **Fixed in kit 795b207 (SES-D): rewind was offered on a review.** Codex keeps no start boundary
   for a review turn, so `thread/revert` always refused it: "does not have a persisted start
   boundary" (Codex `thread-store/src/local/paginated_fork.rs`, whose own test uses a review turn).
   The review's message now offers no rewind
   (`given_a_review_turn_should_not_offer_a_rewind_codex_cannot_do`).
3. **Fixed in PurePoint 392ba3f1 (SES-B): a forked chat started without its history.** The Codex
   driver opens the copy (`thread/fork`), reads its history with `thread/turns/list` and emits
   `Effect::NativeHistory`. But the daemon's run loop applied `NativeHistory` only for a session
   switch and dropped it otherwise, so the fork held the conversation on Codex's side and showed
   nothing. `run_with` now applies it while a fork's transcript is still empty. That covers every
   driver that sends history on a fork: Codex and ACP (OpenCode). Claude sends none: it resumes
   with `--fork-session` and replays nothing over stream-json. So for a Claude fork the daemon
   reads the source transcript from `CLAUDE_CONFIG_DIR/projects/…/<id>.jsonl` through the fork
   point (`chat_sessions.rs` `claude_fork_history`) and applies it the same way. Tests:
   `given_a_fork_should_show_the_copied_history_the_driver_reads` (Codex and ACP),
   `given_a_claude_fork_should_show_the_source_history_claude_does_not_replay`,
   `given_a_claude_fork_should_copy_its_source_history_through_the_fork_point`. Only the Codex
   fork was driven live here; the Claude and OpenCode paths are covered by those tests.

4. **Codex's own Shift+Tab (KEY-A), seen live.** `m13_tui_shift_tab.py` runs the Codex 0.173 TUI in a
   pseudo-terminal (mock-provider home, no model turn) and records `codex-tui-shift-tab.txt` in the
   PurePoint live fixtures. Shift+Tab steps Default → Plan → Default → Plan, so the cycle is the two
   modes, as the driver's `mode_cycle` is. Entering Plan, the TUI also says "Model changed to
   gpt-6.2-sol medium for Plan mode": Plan runs at Codex's plan-mode effort
   (`plan_mode_reasoning_effort`, medium by default). **Decided and done** (kit `cli/codex` ee218d5,
   `given_plan_mode_should_run_at_codexs_plan_effort_and_restore_the_chats_on_leaving`): Plan turns
   send Plan's effort, the effort chip shows it while in Plan, and leaving Plan brings back the chat's
   chosen effort (`high` in this run). The user's own `plan_mode_reasoning_effort` counts too (kit
   b6fa382): the driver asks `config/read {cwd}` once the thread is open, and Plan's effort is one
   chosen in Plan, else the configured one, else medium (`m14_config_plan_effort.py`, kit fixture
   `codex-config`). Codex 0.173 rejects a config-file `profile = …`, so the top-level key is the one.
5. **`/clear` is the host's.** Codex's TUI clears and starts a new chat. PurePoint runs `/clear` as
   `/new` before the driver sees it (`chat_sessions.rs`), so the kit's refusal for `/clear` ("Use /new")
   never reaches a PurePoint chat. The script checks the other 18.
6. **`pu send` exits 0 for a refused command.** That follows REQ-CLI-008 (`docs/product/cli.md`): a
   send that gets a receipt exits 0, and the receipt's `state` (`failed`) is the outcome. Scripts read
   `--json`'s `state`.

## Not covered yet

- **UI (round 2):** this script checks the daemon and its clients' protocol, not the app views.
  When the round-2 UI lands, re-run it with `--keep` and open the kept chat in the app (or point
  the app at `<tmp>/d.sock`) to check each view against the same snapshot.
- **Real backend:** a real model's reasoning-summary text (CX-A), the backend accepting `priority`
  (CX-F) and a streamed `imageGeneration` item (CX-H). The account is at 100% until 2026-12-10
  01:38 (`account/rateLimits/read`, 2026-12-07). The mock cannot stand in for the image: Codex 0.173
  dropped a scripted `image_generation_call` from it.
- **Not driven yet:** MCP tool progress and MCP elicitation through the daemon, and approvals
  beyond `pu approve`. The replay tests and captures cover them; [checklist.md](checklist.md)
  cites them.
- **Hooks:** no live hook run (usage limit); the mapping is schema-only.
