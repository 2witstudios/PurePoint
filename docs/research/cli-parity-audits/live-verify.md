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
| Actions | IPC `conversation_action`: `implement_plan`, `review` (base branch), `rewind`, `fork` |
| Compaction | IPC `conversation_compact` |
| Slash commands | `pu send /fast`, `pu send /rename Live check` |

Settings, mode and actions have no CLI command. The script sends them to the daemon socket as the
apps do: one NDJSON request per connection, the protocol in `crates/pu-core/src/protocol/mod.rs`.

For each step it checks three things: the daemon's answer, the conversation snapshot
(`conversation_get`), and the request body the model received. The model-side fields are
`service_tier`, `reasoning`, the last user text and the Plan-mode instructions.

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
`codex-capture-scripts/live-verify-evidence.ndjson`: a header line, then one line per step, with
temp paths replaced by `$TMP` and `$CODEX_HOME`. A full run takes about 40 s.

## Results (2026-12-07)

Build: `pu/cli-codex` 842dd24b, pinned to kit `cli-parity` 7ff31c2 (both driver fixes below). 10/10 pass.
Codex: `codex-cli 0.173.0`. Evidence: `live-verify-evidence.ndjson`.

| Step | Rows | Result | What was observed |
|---|---|---|---|
| Spawn a chat and run its first turn | – | PASS | Reply "ok". Settings offered: `sandbox`, `service_tier`, `reasoning_summary`. `mode_cycle` = `[accept_edits, plan]` |
| Usage windows | VIS-A, VIS-B | PASS | Two windows from the response headers: "5-hour limit" at 0.85 is `warning`, "Weekly limit" at 0.41 is `ok` |
| Settings and effort | CX-A, CX-E, CX-F, EFF | PASS | The next model request carried `service_tier: "priority"`, `reasoning.summary: "detailed"` and `reasoning.effort: "high"`. Sandbox reads `workspace-write` |
| `/fast` and `/rename` | CX-I | PASS | `/fast` toggled the tier off with a notice. `/rename` set the title "Live check". No slash text reached the model |
| Plan mode and implement | CX-C, CX-B, KEY-A | PASS | Plan-mode instructions were in the model input. A `plan_proposal` item appeared. `implement_plan` → `ok`; the mode went back to `accept_edits`; "Implement the plan." ran `apply_patch`. A `turn_diff` lists `tests/test_app.py` |
| Review against `main` | CX-D | PASS | Review action → `ok`. The model got Codex's base-branch review prompt (merge base and `git diff`). The chat shows a "Code review started" banner, a "Code review finished" banner and the review as the reply |
| Compact | VIS-D | PASS | `conversation_compact` → a `compaction` item, and the turn completed |
| Rewind | SES-D, SES-F | PASS | Rewound to "Implement the plan.": the item was removed and `tests/test_app.py` stayed on disk. The next turn's model input no longer held the rewound turns. The option says files are not restored |
| Fork | SES-B | PASS | The fork action → `spawned` a new chat on a real Codex fork (its rollout records `forked_from_id`). The new chat shows the source's history up to the rewind: "Say hi", "settings turn", the plan, "after the rewind". It has no daemon-side notes (`/fast`, `/rename`), which Codex does not store. See finding 3 |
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

## Not covered yet

- **UI (round 2):** this script checks the daemon and its clients' protocol, not the app views.
  When the round-2 UI lands, re-run it with `--keep` and open the kept chat in the app (or point
  the app at `<tmp>/d.sock`) to check each view against the same snapshot.
- **Driver features the mock can produce but this script does not drive yet:** the retrying
  activity (VIS-C: a dropped stream), web search (CX-G), generated images (CX-H), MCP tool
  progress, and approvals beyond `pu approve`. The replay tests and captures cover these;
  [checklist.md](checklist.md) cites them.
- **Hooks:** no live hook run (usage limit); the mapping is schema-only.
