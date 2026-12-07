# Porting the Codex work onto byo-agent-kit

Main moved the conversation model and the drivers into the external crate `byo-agent-kit`
(`v0.1.0-alpha.2`). This note compares the kit's `src/conversation/codex.rs` with the parent branch's
in-tree `crates/pu-core/src/conversation/codex.rs` at 6dd5765d. The diff between them is 675 lines.
It says how this branch's Codex commits map onto the kit.

## What the kit already has (no port needed, but check against the captures)

- `list_sessions` → `thread/list {cwd, limit: 100}`. Sub-agent (`parentThreadId`/`agentRole`) and ephemeral
  threads are filtered out, and each result is labelled `name`, else `preview` (`Effect::NativeSessions`).
  **Gap (SES-A):** the kit does not de-duplicate by `id`. After `thread/revert`, Codex lists the
  same id twice: the new rollout and the stale one (`codex-sessions:95`). Keep the entry with the
  latest `updatedAt`.
- `thread/name/set`, but only to persist a fresh thread ("New session"). There is no rename action
  (SES/VIS-F still to do).
- Native history read with `thread/turns/list`, and goals (`thread/goal/*`, `/goal`).
- `slash_command`, `session_commands` and `ClientInfo` live in `driver.rs`.

## What the kit lacks that the parent branch had

- **All reasoning-effort work (EFF-2…EFF-5).** The kit's `Settings` has no `effort`, and there is no
  `EffortOption`, `set_effort`, `effort_options` or `supportedReasoningEfforts` parsing. Everything in
  this branch that touches effort (EFF-D) depends on that work being ported first.
- `experimentalApi` is still sent only for Plan permission. Every session needs it, because
  `collaborationMode` is experimental.

## This branch's commits and how they port

| Commit | Change | Port |
|---|---|---|
| f9fd4988 | Fixtures `live/codex-{usage-limit,status,summary,sessions,plan,review,web,settings,elicit,image}.ndjson`; docs | Copy the fixtures to the kit's `tests/fixtures/conversation/live/`; the docs stay in purepoint |
| 3b20acf3 | `start()`: always `capabilities.experimentalApi` | Same 3-line change in the kit's `start()`. Update the kit's recorded `initialize` out-frames, as done here for `codex-unauthenticated-turn.ndjson` |
| 3b20acf3 | `Limits` / `LimitWindow` + `merge_limits` replacing `rate_limit()` | Self-contained. Replace the kit's `rate_limit()` and its two call sites, and add the `limits`/`limits_reported` fields |
| 3b20acf3 | `webSearch` `results` → `WebResult`s | Self-contained hunk in `item()` |
| 3b20acf3 | `elicitation()` + `hold_request()`, and `Pending.form` via `acp_form::Form` | The kit has the same `acp_form` module (`mod acp_form;`) and the same elicitation arm (`codex.rs:2143`, respond `:2523`). Same hunks |
| 3b20acf3 | `review_target()` for `/review base|commit|…` + `delivery: "inline"` | Self-contained |
| 3b20acf3 | EFF-D: drop a staged effort the new model does not take, in `select_model` | Needs the effort port first |
| 3b20acf3 | Tests: 8 new `given_…` tests in `codex_tests.rs` | They use the `Replay` helper, which the kit's `codex_tests.rs` also has. Move them with the fixtures |
