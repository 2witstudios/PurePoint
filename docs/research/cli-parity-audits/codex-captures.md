# Codex 0.173.0 live captures (CLI-parity PR, Phase 1)

Evidence for the Codex rows of [`checklist.md`](checklist.md): EFF-D, KEY-A, VIS-A–G, SES-A/B/D/F and
CX-A–I. It settles every payload the [audit](codex.md) left unverified. Fixtures are in
byo-agent-kit, under `tests/fixtures/conversation/live/` (the format and scrubbing are in that folder's
`README.md`). They were recorded on 2026-12-06 and the kit's Codex driver tests replay them. `file:N` means line N of a fixture.

## How they were made

- **Binary.** `codex-cli 0.173.0` (`@openai/codex`, vendored `aarch64-apple-darwin` build), started
  as `codex app-server` with the request sequence the driver uses: `initialize` with `capabilities.experimentalApi:
  true`, `initialized`, `thread/start {cwd}`, then turns. Each session ran in a throwaway git repo
  under `/tmp` (scrubbed to `/work`).
- **Schema.** `codex app-server generate-json-schema --out` (and `--experimental`): 110 client requests
  (189 with experimental), 87 notifications, 10 server requests. `collaborationMode` on `turn/start`
  is **experimental-only**, as are `thread/fork.beforeTurnId` and `thread/settings/update`.
- **Source.** github.com/openai/codex at tag `rust-v0.173.0` for the TUI behaviour (slash commands,
  Shift+Tab, plan sign-off, backtrack). Key strings were checked against the installed binary.
  At this tag the app-server README is only change notes; semantics come from the protocol doc comments
  in `app-server-protocol/src/protocol/v2/*`.
- **The account is out of quota.** The ChatGPT account on this machine is at 100% of its weekly
  window until 2026-12-10 (`codex-usage-limit:8`). Every real model turn fails with
  `usageLimitExceeded`. So:
  - `codex-usage-limit` and `codex-image` are **real** OpenAI-backed captures (the image comes from a
    real past session, read back through `thread/items/list`).
  - Every other fixture runs the **real codex 0.173 app-server** against a **scripted
    Responses-API provider** (`model_providers.mock_provider`, `wire_api = "responses"`, an isolated
    `CODEX_HOME`). Codex's own app-server test suite works the same way
    (`app-server/tests/common/config.rs`, `core/tests/common/responses.rs`). Every app-server frame
    in those files was produced by codex itself. Only the model's output (SSE events, rate-limit
    headers, HTTP errors and `/alpha/search` results) is scripted. The client also checked what
    codex sent to the model; those request bodies are quoted below.
  - Still to re-check once the quota resets: which real models return reasoning-summary **text**,
    and whether this account accepts `serviceTier: "flex"`.

| Fixture | Source | Covers |
|---|---|---|
| `codex-usage-limit` | real | `account/rateLimits/read` at 100% / reached (8); a real turn: `error {willRetry:true}` "Reconnecting... n/5" with `responseStreamDisconnected` (32–36); `warning` fallback to HTTPS; `account/rateLimits/updated` for another limit (`premium`) with null windows (38); `error {willRetry:false, usageLimitExceeded}` (40); failed `turn/completed` (42) |
| `codex-status` | mock model | `configWarning` (5); `account/rateLimits/updated` with primary **and** secondary windows (20); sparse all-null updates (34, 48…); stream drop → `error {willRetry:true}` "Reconnecting... 1/2" (49); HTTP 429 → both windows at 100% + `rateLimitReachedType` (65) then `usageLimitExceeded` (67, 69); `thread/compact/start` → `contextCompaction` item (70–82) |
| `codex-summary` | mock model | `summary: "detailed"` → `item/reasoning/summaryPartAdded` / `summaryTextDelta` (19–22) and a `reasoning` item with two summary parts (23); `summary: "none"` (32); second session: no `summary`, then `auto`, `concise`, then none again (62–112) |
| `codex-sessions` | mock model | three turns, turn 2 writes `note.txt` (8–40); `thread/name/set` → `thread/name/updated` (54–57); `thread/list` (58); `thread/fork` with full history → `deprecationNotice` (61–63); `thread/fork {lastTurnId, excludeTurns}` (67); `thread/revert {beforeTurnId: turn 2}` → `thread/reverted` (71–76); `thread/read` after revert (77–79); a turn after revert; `thread/list` showing the reverted thread twice (95) |
| `codex-plan` | mock model | session 1: `collaborationMode {mode: plan}` turn; `item/tool/requestUserInput` (17) answered, `serverRequest/resolved` (19); `plan` item with `item/plan/delta` (25–28). Session 2: plan turn (35), then "Implement the plan." with `collaborationMode {mode: default}` (43); multi-file `turn/diff/updated` (67, 74) |
| `codex-review` | mock model | `review/start {baseBranch: main}` (8–24); `review/start {commit, sha, title}` (25–41); `enteredReviewMode` / `exitedReviewMode` items; `delivery: "detached"` rejected (44) |
| `codex-web` | mock model | standalone `web.run` search → `webSearch` item **with `results`** (15–16); hosted `web_search_call` `openPage`, `findInPage`, `search {queries}` (33–38) |
| `codex-settings` | mock model | `serviceTier` `priority`, `fast`, `flex`, `default`, `bogus`, and `serviceTierForTurn` (54–128, see `thread/settings/updated`); per-turn `sandboxPolicy` `readOnly` / `workspaceWrite` / `dangerFullAccess` with an `exec_command` that touches a file (142–200); then four processes: `thread/start {sandbox}` for each `SandboxMode` and a bogus one (rejected, 230) |
| `codex-elicit` | mock model + a real stdio MCP server | MCP tool approval as `mcpServer/elicitation/request` with `_meta.codex_approval_kind: "mcp_tool_call"` (12); the server's own form elicitation (21) accepted with content (22); session-persisted approval (40, 50); declined (55); approval remembered, so no prompt, then cancelled (77–78) |
| `codex-slash` | mock model | `configWarning` (an untrusted project `.codex/config.toml`) and `deprecationNotice` (`[features].collab`) at startup; `turn/start` with the literal texts `/fast`, `/compact`, `/plan sketch it`: the model receives each unchanged, with no tier, compaction or Plan mode. App-server does not interpret TUI slash commands (`codex-capture-scripts/m11_slash.py`) |
| `codex-image` | real (past session) | `thread/items/list` → `imageGeneration` items with `savedPath`, `revisedPrompt`, inline `result`, `inputImages`, `generationId` |

## Findings

### 1. Reasoning summaries (CX-A)

- `turn/start.summary` takes `auto | concise | detailed | none`. It is sticky: "for this turn and
  subsequent turns". `thread/settings/updated.threadSettings.summary` echoes it.
- What codex sent to the model:
  - with no `summary`: `reasoning: {effort}` and **no `summary` key**;
  - `detailed`: `reasoning.summary: "detailed"`;
  - `auto` / `concise`: the same value;
  - `none`: the key is omitted.

  With no `summary`, the model is never asked for a summary, which explains the empty "Thought"
  rows in the audit.
- Stream shape: `item/started {type: reasoning}`, then for each part `item/reasoning/summaryPartAdded
  {summaryIndex}` and `item/reasoning/summaryTextDelta {delta, summaryIndex}`, then `item/completed`
  with `summary: [part, …]` and `content: []` (`codex-summary:18–23`).
- Driver: send `summary` from a setting. The default is `auto`: Codex's own model catalog default
  (`default_reasoning_summary: Auto`), and the TUI's. Join the parts with a blank line, as `lines()`
  already does.
- Which real models return text: not verifiable until the quota resets. `model/list` does not
  advertise summary support. Every listed model (`gpt-6.2-sol` … `gpt-5.6-luna`) accepts reasoning
  efforts, so the control applies to all of them.

### 2. Whole-turn diff (CX-B)

`turn/diff/updated {threadId, turnId, diff}` holds the turn's whole aggregated unified diff. Each
update replaces the last. It is git-style (`diff --git`, `new file mode`, `index`) and covers every
file the turn touched: a modify plus an add in `codex-plan:67,74`, a single new file in the earlier
real `codex-patch:48`. It fires for `apply_patch` run through `exec_command`, even when no
`fileChange` item is emitted. Driver: keep the latest diff per turn as one TurnDiff item, split per
file on `diff --git`, and parse the hunks with `parse_hunks`.

### 3. Plan mode (CX-C)

- `turn/start.collaborationMode {mode: "plan" | "default", settings: {model, reasoning_effort,
  developer_instructions: null}}` is **experimental**, so `initialize.capabilities.experimentalApi`
  must be `true` for every session, not only Plan-permission ones. `null` developer instructions
  mean "built-in instructions for the mode". The mode is sticky. Codex injects
  `<collaboration_mode># Collaboration Mode: Default …` when it changes back.
- Plan turn output: the model's `<proposed_plan>…</proposed_plan>` becomes a separate
  `plan` item (`item/started {type: plan, text: ""}`, `item/plan/delta`, `item/completed {text}`),
  with the tags stripped. Any prose around it stays an `agentMessage` (`codex-plan:25–28`).
- The TUI's sign-off (source `tui/src/chatwidget/plan_implementation.rs`, `turn_runtime.rs:248-273`):
  after a Plan turn that produced a `plan` item, it asks **"Implement this plan?"**:
  1. "Yes, implement this plan": switch to Default and send the literal user message
     **`Implement the plan.`** as a normal `turn/start` with `collaborationMode {mode: default}`.
     Captured in `codex-plan:43`.
  2. "Yes, clear context and implement": a new `thread/start`, then the experimental
     `thread/prepareApprovedPlan {threadId, markdown, attachmentPath}`, whose returned prompt
     ("Read the approved plan at {path} and implement it.") is sent.
  3. "No, stay in Plan mode": nothing is sent.
- Driver: offer Plan as a mode at all times (sent as `collaborationMode` plan; no longer forcing a
  read-only sandbox, since Codex's plan mode carries its own instructions). Render the `plan` item
  as a plan proposal. Add an `implement_plan` action that sends `Implement the plan.` with
  `collaborationMode: default` and makes Default the current mode.

### 4. Review (CX-D)

- `review/start {threadId, target, delivery?}` targets:
  - `uncommittedChanges`
  - `baseBranch {branch}`
  - `commit {sha, title?}`
  - `custom {instructions}`

  `delivery` accepts only `"inline"`; `"detached"` is rejected with `-32600 unknown variant`
  (`codex-review:44`). The response is `{turn, reviewThreadId}`, where `reviewThreadId` is the same
  thread, and `turn.items[0]` is a synthetic `userMessage` holding the target hint.
- The prompt codex sends to the model, for baseBranch: "Review the code changes against the base
  branch 'main'. The merge base commit for this comparison is {sha}. Run `git diff {sha}` …". For
  commit: "Review the code changes introduced by commit {sha} ("{title}")…".
- Items:
  - `enteredReviewMode {review: "changes against 'main'"}` or `"commit fb71e83: Change add"`;
  - `exitedReviewMode {review}`, holding the rendered findings:
    `{overall_explanation}\n\nReview comment:\n\n- [P1] {title} — {path}:{start}-{end}\n  {body}`.

  The TUI shows "<< Code review finished >>". Core also records the findings as an assistant
  message in history (source `core/src/tasks/review.rs:211-277`).
- Driver: `/review` arguments. `/review` alone reviews uncommitted changes; `--base <branch>` or
  `base <branch>` reviews against a branch; `--commit <sha>` / `commit <sha>` reviews a commit;
  any other text is custom instructions. Show `enteredReviewMode` as a review-started notice and
  `exitedReviewMode` as the review result, with findings parsed from the `- [Pn] title — path:a-b`
  lines.

### 5. Sandbox and service tier (CX-E/F)

- `thread/start.sandbox` / `thread/fork.sandbox`: `read-only | workspace-write |
  danger-full-access`. Anything else is rejected `-32600 unknown variant` (`codex-settings:230`).
  The response's `sandbox` is the full policy, e.g. `{type: workspaceWrite, writableRoots: [],
  networkAccess: false, excludeTmpdirEnvVar: false, excludeSlashTmp: false}`.
- `turn/start.sandboxPolicy` (sticky): `{type: readOnly, networkAccess?}`, `{type: workspaceWrite,
  writableRoots?, networkAccess?, …}`, `{type: dangerFullAccess}`, `{type: externalSandbox,
  networkAccess}`. Effect, with `approvalPolicy: never` and an `exec_command` `touch`:
  - `readOnly`: the file is **not** created;
  - `workspaceWrite`: created;
  - `dangerFullAccess`: created.

  An untrusted directory with no config defaults to `readOnly` + `on-request`
  (`codex-usage-limit`, `thread/settings/updated`).
- `serviceTier` / `serviceTierForTurn` are free strings on the wire. Results, from the request
  body codex sent and from `thread/settings/updated.serviceTier`:

  | Sent | Result |
  |---|---|
  | `priority` | `service_tier: "priority"` |
  | `fast` | normalised to `"priority"` |
  | `flex` | `"flex"` |
  | `default` | no tier ("standard speed") |
  | an unknown value (`bogus`) | **silently dropped** (no error, no tier) |

  `serviceTierForTurn: "priority"` applies to that turn only.
- The model catalog says what each model offers. `model/list[].serviceTiers: [{id: "priority",
  name: "Fast", description: "2x speed, increased usage"}]` (1.5x on some models), plus
  `additionalSpeedTiers: ["fast"]` and `defaultServiceTier: null`. The TUI's `/fast` toggles that
  tier's `id` against `"default"`. `flex` is always allowed by the client (source
  `protocol/src/openai_models.rs:1138`). Whether this account's backend accepts it can't be checked
  until the quota resets.
- Driver: a Sandbox setting (Read only / Workspace write / Full access), sent as `sandboxPolicy`
  on the next turn. A Speed setting built from the selected model's `serviceTiers` plus Standard,
  sent as `serviceTier` (`"default"` for Standard). Re-derive the options when the model changes.

### 6. Web search and image generation (CX-G/H)

- `webSearch` item: `{id, query, action, results}`.
  - `action` is `search {query, queries}`, `openPage {url}`, `findInPage {url, pattern}` or `other`.
    Codex derives `query` from the action (for example `'JSON-RPC' in https://…` for findInPage).
  - `results` is `null` for the hosted `web_search_call` tool. It is filled only by the
    **standalone** search tool (`web.run`, posted to `{base_url}/alpha/search`): an array of opaque
    objects such as `{type: "text_result", ref_id, url, title?, …}` (`codex-web:15–16`; shape from
    `codex-api/src/endpoint/search.rs` tests).
  - Driver: map `results[]` with a `url` to `WebResult {title: title or url, url}`, and keep
    `action.url` when there are no results.
- `imageGeneration` item (real, `codex-image`): `{id, status, revisedPrompt, result (inline base64
  PNG) | fileId, savedPath, transparentBackground, failure, inputImages[{path, sha256}],
  generationId}`.
  - `savedPath` is `$CODEX_HOME/generated_images/{threadId}/{itemId}.png`.
  - `failure` is `{type: usageLimitExceeded, limitId, resetsAt}`.
  - In 0.173 image generation is an extension tool (`ext/image-generation`); the model's SSE
    `image_generation_call` is no longer turned into an item (captured: no item, `codex-settings`
    turns 2–3). So it can't be triggered on this account (no quota, and it needs the ChatGPT image
    backend). The fixture is a real past generation read back through the real app-server.
  - Driver: GeneratedImage from `savedPath`, after checking that the path is absolute, exists and
    is a readable PNG/JPEG/WebP, and that it is under `$CODEX_HOME/generated_images` or the
    workspace. Fall back to decoding the inline `result` into the attachment store when
    `savedPath` is missing.

### 7. Rate limits (VIS-A/B)

- `account/rateLimits/read` → `{rateLimits, rateLimitsByLimitId, ordinaryUsageAllowed,
  rateLimitResetCredits, rateLimitUpsell, accountId}`. Each snapshot is `{limitId, limitName,
  primary, secondary, credits, planType, rateLimitReachedType, …}`, and each window is
  `{usedPercent (int), windowDurationMins, resetsAt (unix s)}`.
- The real account has only a **weekly** primary window (`windowDurationMins: 10080`, `secondary:
  null`). The header-driven mock shows the usual pair: primary 300 min (5 h) and secondary 10080 min
  (weekly) (`codex-status:20`).
- `account/rateLimits/updated` is a **sparse** update ("merge available values into the most recent
  read; nullable metadata does not clear a previously observed value"). Real updates arrive with
  `primary: null, secondary: null` after every response that lacks headers (`codex-status:34, 48…`),
  and for **other limit ids** (`limitId: "premium"`, `codex-usage-limit:38`).
  - Driver: keep a per-window state for `limitId` `codex` (or a null id), and merge only the
    non-null windows.
  - Today's `rate_limit()` would wrongly drop the snapshot, or with `rateLimitReachedType` set,
    mark it limited from a foreign bucket.
- Limit reached: a 429 sets both windows to 100 and `rateLimitReachedType: "rate_limit_reached"`
  (`codex-status:65`), then `error {willRetry: false, codexErrorInfo: "usageLimitExceeded"}` and a
  failed `turn/completed` with the message "You've hit your usage limit … try again at 10:46 PM."
- Driver: report both windows (used fraction, window length, reset time), and warn at ≥ 90% of
  either window.

### 8. Status: retry, stream errors, compaction, warnings (VIS-C/D/E)

- Retry: `error {error: {message: "Reconnecting... n/N", codexErrorInfo:
  {responseStreamDisconnected: {httpStatusCode}}, additionalDetails: "stream disconnected before
  completion: …"}, willRetry: true, threadId, turnId}`. The real capture has 5 attempts
  (`codex-usage-limit:32–36`).
  - HTTP 500/503 request retries (`request_max_retries`) happen **silently**, with no
    notification (`codex-status`, turn 2).
  - Driver: show a retrying activity with the attempt text and details, clear it on the next
    output or at turn end. A `willRetry: false` error is the turn's error.
- Compaction:
  - `thread/compact/start` → `turn/started` → `item/started {type: contextCompaction}` →
    `item/completed` → `turn/completed` (`codex-status:70–82`). There is no
    `thread/compacted` notification in 0.173 (it is in the schema list but was not emitted).
  - Driver: compacting activity from `contextCompaction` started until completed.
- Warnings:
  - `configWarning {summary, details, path?, range?}` arrives before `thread/start` returns
    (`codex-status:5`). The same text is repeated as a thread `warning`.
  - `deprecationNotice {summary, details}` arrives for `thread/fork` without `excludeTurns`, and for
    `thread/read {includeTurns: true}` (`codex-sessions:63, 79`).
  - `warning {threadId?, message}` covers transport fallbacks.
  - Driver: notices, de-duplicating the `warning` that repeats a `configWarning`.

### 9. Sessions: list, fork, revert, rename, titles (SES-A/B/D/F, VIS-F)

- `thread/list {limit, cursor, cwd, searchTerm, sortKey, …}` → `{data: [Thread], nextCursor,
  backwardsCursor}`. A `Thread` holds `id, name, preview, createdAt, updatedAt, status, source,
  cwd, model, …`. `forkedFromId` is **null in list results** even for forks; it is set in the
  fork response.
- After a `thread/revert` the same `id` is listed **twice**: the revert writes a new rollout file and
  the old one is still indexed (`codex-sessions:95`). Driver: de-duplicate by id, keeping the
  latest `updatedAt`.
- `thread/fork {threadId, lastTurnId?, excludeTurns: true}` → the new `thread` (a new id,
  `forkedFromId`, and the source's `name`) plus model, sandbox and approval. Without `excludeTurns`
  it returns the full history and a `deprecationNotice`. `beforeTurnId` (fork excluding a turn) is
  experimental. Forking from a person's message keeps only what came before it: the driver sends
  the previous turn as `lastTurnId` and refuses the first message (kit 78df088, the rule decided for
  every harness). Codex cuts only between turns. A message steered into a running turn
  (`turn/steer`) belongs to that turn, so forking from it keeps only the turns before that one:
  the message that started the turn and any reply before the steer are not in the fork either.
  Accepted as is (Point Guard, 2026-12-07): Codex has no cut inside a turn.
- Rewind:
  - `thread/revert {threadId, beforeTurnId}` → `{thread (turns empty), …}` and the `thread/reverted
    {threadId}` notification. `thread/rollback` was **removed** (README `:600-609`; not in the
    binary).
  - **Files are not restored.** `note.txt`, written by the reverted turn 2, is still on disk after
    the revert, and `thread/read` shows only turn 1 (`codex-sessions:71–79`). Protocol doc: "This
    only changes persisted conversation history. It does not revert local file changes."
  - The TUI's Esc-Esc backtrack uses it and puts the reverted prompt back in the composer.
  - Driver: a rewind action labelled "Rewind conversation (files are not restored)". After the
    revert, drop the reverted turns from the conversation.
- Rename and titles: `thread/name/set {threadId, name}` → `{}` and `thread/name/updated {threadId,
  threadName}`. Titles show as `Thread.name` in list, read, fork and resume.

### 10. Slash commands (CX-I)

The source of truth is the TUI enum `tui/src/slash_command.rs:12-91` (66 variants) plus
catalog-driven service-tier commands (`/fast`), inserted after `/model`
(`bottom_pane/slash_commands.rs:96-105`). Dispatch is in `chatwidget/slash_dispatch.rs`.

| Command | App-server equivalent | PurePoint |
|---|---|---|
| `/model` | `turn/start.model` + `effort` | model + effort settings |
| `/fast` (catalog tiers) | `serviceTier` | Speed setting |
| `/permissions` | `approvalPolicy` + `sandboxPolicy` | mode + Sandbox setting |
| `/plan [text]` | `collaborationMode {mode: plan}` (+ turn) | Plan mode; `/plan text` sends in Plan |
| `/review [target]` | `review/start` | command |
| `/compact` | `thread/compact/start` | command |
| `/rename <name>` | `thread/name/set` | rename action + command |
| `/new`, `/clear` | `thread/start` | new session (PurePoint's own new-chat) |
| `/resume` | `thread/list` + `thread/resume` | session listing |
| `/fork` | `thread/fork` | fork action + command |
| `/side`, `/btw` | ephemeral `thread/fork` | fork |
| `/init` | `turn/start` with the canned AGENTS.md prompt | command |
| `/status` | `account/rateLimits/read` | usage panel (refresh) |
| `/usage` | `account/usage/read` | usage panel |
| `/mcp`, `/mcp login` | `mcpServerStatus/list`, `mcpServer/oauth/login` | MCP status; sign-in |
| `/skills` | `skills/list` | skills as commands |
| `/archive`, `/delete` | `thread/archive`, `thread/delete` | session actions |
| `/goal` | `thread/goal/*` | command |
| `/ps`, `/stop` | `thread/backgroundTerminals/list` / `clean` (experimental) | commands |
| `/hooks` | `hooks/list` | command (info) |
| `/approve` | `thread/approveGuardianDeniedAction` | n/a without guardian |
| `/memories` | `thread/memoryMode/set` | setting |
| `/logout`, `/feedback`, `/import`, `/experimental`, `/apps`, `/plugins`, `/config`, `/voice`, `/rc`, `/daybreak`, `/recap`, `/presets`, `/worktree` | account, config or app-management requests | TUI- or account-management; PurePoint owns sign-in, config and worktrees |
| `/diff`, `/mention`, `/copy`, `/export`, `/raw`, `/vim`, `/keymap`, `/theme`, `/tui`, `/pets`, `/title`, `/statusline`, `/quit`, `/exit`, `/debug-config`, `/warnings`, `/agents`, `/subagents`, `/ide`, `/app`, `/daemon`, `/cd`, `/pwd`, `/rollout`, `/test-approval`, `/debug-m-*`, `/setup-default-sandbox` | none (local terminal UI, debug-only or platform-only) | TUI-only, by design |

**What the driver does (kit `cli/codex` 4347483).** Because app-server passes slash text through
(`codex-slash`), the driver runs these itself and never sends them as text: `/compact`,
`/review [base <branch> | commit <sha> | instructions]`, `/goal`, `/plan [request]` (Plan mode,
then the request as a Plan turn), `/rename <name>` (`thread/name/set`), `/model <model> [effort]`,
and one command per catalog service tier, named like the TUI's (`/fast` for `priority`), which
toggles the Speed setting. Speed offers only the tiers `model/list` lists (round-2 decision 1,
kit bff57ca): `flex` appears only if the catalog lists it, even though Codex would accept it. `/new` and `/resume` are the host's. `NATIVE_EQUIVALENTS` refuses 19
other TUI commands and names the equivalent: `/fork`, `/side` and `/btw` → Fork; `/permissions` →
mode picker + Sandbox; `/diff` → the turn diff; `/status`, `/usage` → session details; `/clear` →
`/new`; and so on. Of the 87 notifications in the 0.173 schema, 31 are handled. That now includes
`configWarning`, `deprecationNotice` and `guardianWarning`, shown as warnings, and (72b1275) hook
runs as `Hook` items (schema-only: no live hook run, usage limit), `skills/changed`, reasoning-summary
part breaks and, in 7515616, `item/mcpToolCall/progress` as interim tool output. The other 56 are
listed in `IGNORED_NOTIFICATIONS`, each with a reason. A test holds both lists to
the schema (`tests/fixtures/conversation/codex-0.173-notifications.txt`).

The full per-command table (descriptions, gating, availability while a turn runs, dispatch lines) is
in [codex-slash-commands.md](codex-slash-commands.md). At 0.173 there is **no**
`/undo`, `/rollback` or `/approvals`, `/fast` is not an enum variant, and `/title` is the
terminal-title configurator.

### 11. Shift+Tab (KEY-A)

Binding `fixed.cycle_collaboration_mode` = Shift+Tab (`tui/src/keymap.rs:2969-2972`). The handler
(`chatwidget/interaction.rs:352-366`) runs only when **no task is running** and no popup is open. It
cycles the visible collaboration modes from `collaborationMode/list`: only **Default ↔ Plan**
(`collaboration_modes.rs:45-59`, `ModeKind` has just `plan` and `default`). The switch takes effect
at once (`thread/settings/update {collaborationMode}`) and the next `turn/start` carries
`collaborationMode`. There is no feature gate (`collaboration_modes_enabled()` is always true).
Driver: `mode_cycle` = Plan ↔ the current non-plan mode, refused while a turn runs.

### 12. Questions (VIS-G)

- `item/tool/requestUserInput {threadId, turnId, itemId, questions[{id, header, question, isOther,
  isSecret, options[{label, description}]}], isBlocking, …}`. The answer `{answers: {qid:
  {answers: [label]}}}` was delivered: the next model request carries
  `function_call_output {call_id, output: "{\"answers\":{\"lang\":{\"answers\":[\"pytest
  (Recommended)\"]}}}"}`. `serverRequest/resolved` follows (`codex-plan:17–19`).
- MCP elicitation, `mcpServer/elicitation/request {threadId, turnId, serverName, mode, message,
  requestedSchema, _meta}`, comes in two kinds:
  1. **Tool approval** (approval policy `on-request`): `mode: form`, an empty `requestedSchema`,
     `_meta {codex_approval_kind: "mcp_tool_call", persist: ["session", "always"], tool_name,
     tool_description, tool_params}`. The answer is `{action: accept|decline|cancel, content:
     null, _meta?: {persist: "session" | "always"}}`. With `persist: "session"` the second call to
     the same tool is not asked again (`codex-elicit:40, 68–77`).
  2. **The server's own form**: `requestedSchema {type: object, properties: {string (enum /
     enumNames), boolean, number…}, required}`. The answer `{action: "accept", content: {target:
     "staging", notes: "after lunch", confirm: true}}` was delivered to the MCP server
     (`elicitation result: {"action": "accept", "content": {…}}` in the tool result). `decline` and
     `cancel` were delivered too. There is also `mode: url {elicitationId, url}`.
  - Today's driver offers only Decline/Cancel, so a form can never be accepted. Driver: approvals
    → Allow once / Allow for session / Always allow / Deny. Forms → questions built from
    `requestedSchema`, answered as `accept` with typed `content`. URL mode → open the link, then
    accept.

### EFF-D (effort stays valid when the model changes)

Every model in this account's `model/list` lists `supportedReasoningEfforts` (`low`…`ultra`; `gpt-6-luna`
and `gpt-5.6-luna` stop at `max`) and a `defaultReasoningEffort`. Switching from a model that has
`ultra` to `gpt-6-luna` must clamp a staged `ultra` to the new model's list (its default, or the
highest it has).

### Other notifications seen

`thread/settings/updated` arrives after each turn whose settings changed. It holds the effective
`approvalPolicy`, `sandboxPolicy`, `model`, `serviceTier`, `effort`, `summary`,
`collaborationMode` and `personality`. The driver can treat it as the source of truth for
current settings.

`thread/status/changed`, `thread/readState/changed`, `remoteControl/status/changed`,
`thread/started` and `item/autoApprovalReview/*` carry no user-visible information for PurePoint.
Phase 2 lists them as deliberately ignored.
