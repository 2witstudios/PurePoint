# OpenCode ACP: live captures for the CLI-parity items

**Captured: 2026-12-07**, OpenCode **2.1.3** (`opencode acp`), driven by a scripted client that speaks the same
ACP the driver does, in throwaway git repos under the session temp dir. Models: `opencode-go/claude-haiku-5-5`
(questions, subagents, edit), `opencode-go/glm-5.3-flash` (effort, compaction, sessions), and a local fake
OpenAI-compatible provider declared in the scratch repo's `opencode.json` for retries and provider errors, which
used no real tokens and never touched the user's config. The adapter source quoted below was read from the bundled
`/$bunfs` chunk in the 2.1.3 binary (`strings`).

Fixtures are in `crates/pu-core/tests/fixtures/conversation/live/`, scrubbed the same way as the others
(`/work`; model lists shortened). `replay.rs` checks them for shape (`LIVE_PARITY`).

Every capture declared all three opt-ins, which is what the driver will send:

```json
"clientCapabilities": {"fs": {...}, "terminal": false,
  "elicitation": {"form": {}},
  "session": {"compaction": {}},
  "_meta": {"opencode/child-session-updates": true}}
```

The adapter reads them in one place (`li(e)`): `childSessionUpdates: _meta["opencode/child-session-updates"] === true`,
`formElicitation: elicitation.form != null`, `compaction: session.compaction != null`.

## 0. Cold service: the first `session/new` can fail (new finding)

In 2.1.3, `opencode acp` talks to a shared background server (`opencode serve --stdio`). When that server's
location plugins are still loading, `session/new` fails:

```json
{"id":2,"error":{"code":-32603,"message":"Internal error: Internal service failure","data":{"errorName":"ServiceUnavailableError"}}}
```

The OpenCode log says `ServiceUnavailableError: Location plugins did not finish activating`. A second
`session/new` about 10 s later works (line 4→6 of most fixtures). A first try that runs while the server is
restarting gets `-32603 "OpenCode server is unavailable"` with `errorName: "ServerUnavailable"` instead. Today the
driver treats both as fatal (`open_failed`). **Driver work:** retry `session/new` and `session/load` with a backoff
when `errorName` is `ServiceUnavailableError` or `ServerUnavailable`.

**Retry timing:** the adapter waits 5 seconds for plugins to activate (`Ki = …timeout {duration: "5 seconds", orElse: ServiceUnavailableError("Location plugins did not finish activating")}`),
so retrying straight away gives the plugins another 5 s each time. A bounded immediate retry needs no timer in the driver.
The failure does not reproduce on demand: a warm service (and a fresh isolated XDG service) opened sessions on the
first try in 0.4–0.7 s.

**Canonical cwd** (cli-ocserver, live): pass the canonical cwd (`/private/tmp/…`, not the `/tmp` symlink). With
the symlinked path, OpenCode stores a different location and records no file snapshots, so revert restores nothing.

## 1. Questions (VIS-G): `opencode-question.ndjson`

OpenCode sends questions only when `elicitation.form` is declared (the adapter's `Zh()` returns nothing without it,
and the question is cancelled with the text "The question couldn't be shown to the user in this client…"). With the
capability declared, the round trip works end to end:

- `tool_call` `name: "question"`, `kind: "other"` (13), then `tool_call_update` `in_progress` with
  `rawInput.questions[] {question, header, options[{label, description}], multiple?}` (14).
- `elicitation/create` **with JSON-RPC `id: 0`** (15). The driver must not treat id 0 as missing.
  `params: {mode: "form", sessionId, toolCallId, message: "Questions", requestedSchema}`.
- Schema per question `i`: `q{i}` is the choice and `q{i}_custom` is the free-text "other", always present, never required:
  - single choice: `{"type":"string","title":header,"description":question,"oneOf":[{"const","title","description"}]}`
  - multi choice: `{"type":"array","title","description","items":{"anyOf":[{"const","title","description"}]}}`
  - custom: `{"type":"string","title":"<header> (other)","description":"Type your own answer"}` ("Add your own answer" for multi).
  - `"required": []`.
- Answer `{"action":"accept","content":{"q0":"Blue","q1":["Large"]}}` (17). The tool completes with
  `rawOutput.metadata.answers: [["Blue"],["Large"]]` (18), and the agent's reply uses it: "Colour: Blue. Sizes: Large." (19).
- **A non-empty `q{i}_custom` wins over `q{i}`.** In a first run (not committed) the client sent
  `{"q0":"Blue","q0_custom":"blue"}` and the tool recorded `answers: [["blue"]]`.

**Driver work:** declare `elicitation.form` for every ACP chat (not only Point Guard) and route `elicitation/create`
to the form handler. In `acp_form.rs`, fold `q{i}_custom` into question `q{i}` as its "Other" text (today it becomes a
separate question and every field has to be answered). Write typed text to `q{i}_custom` and leave `q{i}` out, and accept
an empty answer for optional fields. Link the request to the `question` tool item through `toolCallId`.

## 2. Subagents (OC-D): `opencode-subagent.ndjson`

- The parent sees the task tool as `tool_call` `name: "subagent"`, `kind: "think"`. Its `rawInput` is
  `{agent: "general", description, prompt}` (14).
- Child activity arrives as a **JSON-RPC notification `opencode/session/child_update`**, not as `session/update`
  (the adapter's `Li` constant, sent with `connection.extNotification`). It is only sent when the opt-in is declared.
  Params:
  - status: `{rootSessionId, childSessionId, parentSessionId, depth, title, type: "status", status}` where status
    is `created` (15), `running` (17), then `completed` (22). From the adapter source, `failed`/`cancelled` are also possible.
  - update: `{…same ids, type: "update", update: <a normal session/update payload>}` (18–21): `tool_call`,
    `tool_call_update`, `agent_message_chunk`, `agent_thought_chunk`. Every one has
    `_meta["opencode/child-session"] = {id, parentID, depth, title}`, tool ids are prefixed `"<childSessionId>:<id>"`,
    and tool titles are prefixed `"<title>: "`.
- **Without the opt-in** (`opencode-subagent-no-opt-in.ndjson`, matching opencode.ai/docs/acp), the same child
  updates arrive as plain `session/update` **on the parent session** (14–17), with the same
  `_meta["opencode/child-session"]` and the same prefixed tool ids. Only the `status` frames are missing. Today's driver
  takes these for the parent's own output: the child's `agent_message_chunk` ("# Demo") is merged into the parent's
  reply. So the audit's "child updates only with the opt-in" was wrong, and today's chats already show this bug. The
  driver must handle both paths. It will opt in, for the status lifecycle, and still route any `session/update` that
  has `_meta["opencode/child-session"]` to the child.
- **Linking to the parent tool call:** the child frames don't carry the parent `toolCallId`. They carry
  `parentSessionId`. For a direct child that is the root session, and the child's `title` equals the parent subagent
  tool's `rawInput.description` ("Read README first line"). When the subagent finishes, the parent tool's
  `rawOutput.metadata.sessionID` is the child session id (23), and its text is
  `<subagent sessionID="…" state="completed">…</subagent>`. **Driver work:** on `status: created`, bind the child
  to the open `subagent` tool call in `parentSessionId` whose `rawInput.description == title`. Fall back to the latest
  unbound running one. Confirm the binding with `metadata.sessionID` at completion. Then give child items
  `parent_item_id` = that tool item, and map the status stream to subagent progress. Nested children (`depth > 1`)
  bind the same way, inside their parent child session.

## 3. Diagnostics (OC-C): `opencode-edit-no-lsp.ndjson`

**OpenCode 2.1.3 has no LSP client.** The 2.1.3 binary contains no `textDocument/publishDiagnostics`, no
`initializationOptions`, no LSP server table and no `lsp` tool. The edit tool's final `rawOutput.metadata` is
`{files: [{file, patch, status, additions, deletions}], truncated}`, with no `diagnostics` key (line 15), even in
a TypeScript project with `typescript` installed. So no post-edit diagnostics can reach a 2.1.3 chat.

**An explicitly configured server changes nothing** (`opencode-lsp-configured-edit.ndjson`, `-write.ndjson`).
The project `opencode.json` set `"lsp": {"typescript": {"command": [".../typescript-language-server", "--stdio"], "extensions": [".ts", ".tsx"]}}`.
`opencode debug config` shows the entry, but no language server was started for an `edit` or a `write` that put a
type error into a `.ts` file. The `write` result is `rawOutput.metadata: {truncated:false}`. In the binary the `lsp`
key has a schema (`Config.LSP.Server`) and a normalizer (`W7`), and nothing reads it afterwards. The 2.1.3 server
API has no LSP or diagnostics endpoint either (cli-ocserver, `opencode-server-captures.md`). The bundled TUI still
renders `metadata.diagnostics` under the write tool, which is left over from 1.x. **Conclusion: on 2.1.3, no transport
can deliver post-edit diagnostics.**

On OpenCode **1.19.6** (the version the driver's pin still names), LSP is off by default (`"all LSPs are disabled"`)
and is turned on with `"lsp": true` in `opencode.json`. Its `edit`/`write` tools then return
`metadata.diagnostics` as a **map from absolute file path to LSP `Diagnostic[]`**, covering every file the
servers have reported. The output text also gets `LSP errors detected in this file, please fix:` with a
pretty-printed report. Source in the 1.19.6 binary:
`return{metadata:{diagnostics:w,diff:p,filediff:k},…,output:b}` with `w = yield* lsp.diagnostics()`. The committed
1.19.6 fixture `acp-opencode-tools.ndjson` shows the key (empty map). An earlier isolated 1.19.6 run returned `{}`
because the edit named the file by `/tmp/…`, while the project root was its real path `/private/tmp/…`. The file then
counts as outside the project (an `external_directory` permission), and no LSP client matches it.

**Live 1.19.6 capture: `opencode-1196-lsp-diagnostics.ndjson`.** Setup: real OpenCode 1.19.6 and
`typescript-language-server`, a mock model scripting two `edit` calls, and `"lsp": true` in a TypeScript project
(lockfile and `typescript` installed). Every path is the project's real path.
- The first edit makes a type error, and its result carries it (line 15):
  `{"/work/src/math.ts": [{"range": {"start": {"line": 4, "character": 36}, …}, "severity": 1, "code": 2345, "source": "typescript", "message": …}]}`.
- The second edit changes another file, and its map holds both files: `math.ts`'s error and `other.ts: []` (line 19).
- So the map is every file the servers have reported, not just the edited one, and the driver must keep only the edited path's entries. **Driver work:** parse
`rawOutput.metadata.diagnostics` (`{path: [{range:{start:{line,character},end}, severity:1-4, message, source?, code?}]}`)
onto the `FileChange` for the edited path, keeping only that path's entries. When the key is absent (2.x), carry
nothing. **Done** (kit 8551b22, `lsp_diagnostics`): tested on the 1.19.6 shape with positions made 1-based and
severity 1–4 mapped to error/warning/info/hint. Proved on the live 1.19.6 frames by kit `cli/ocacp` d2ee26e
(`given_opencode_1_19_6_with_lsp_on_should_show_the_type_error_its_edit_made`), and on the 2.1.3 captures, which carry
no key (`given_opencode_2_1_3_edits_should_carry_no_diagnostics`). The 2.1.3 limitation stands: its binary has no
`publishDiagnostics`, `touchFile` or `waitForDiagnostics`, so OC-C cannot be seen on 2.1.3 at all.

## 4. Retry, provider errors, cancel (OC-A, OC-B, VIS-C, VIS-E)

`opencode-retry.ndjson` (fake provider returns 503, then 529, then ok, then 401):

- Each scheduled retry is a `session_info_update` whose `_meta["opencode/retry"]` is set (13, 15):
  `{"attempt":2,"nextRetryAt":"2026-12-07T04:41:44.546Z","error":{"type":"provider.internal","message":"The server is overloaded. Please try again later.","status":503,"response":{"body":"…"},"retryAfterMs":2000}}`.
  `attempt` is the number of the next attempt.
- When the next step starts, it is cleared with `_meta["opencode/retry"]: null` (14, 16).
- A 401 ends the prompt with `{"code":-32000,"message":"Authentication required: provider authentication required","data":{}}` (22).

`opencode-errors.ndjson` (fake provider returns a 400 context-length error):

- A context-overflow error first triggers **automatic compaction**: `compaction_update` `in_progress`, then
  `compaction_summary_chunk`s, then `compaction_update` `{status:"failed", summary:null, error:"Compaction summary did not match the required template"}` (10–13).
- The prompt then fails with `{"code":-32603,"message":"Internal error: This model's maximum context length is 100 tokens.","data":{"service":"session","errorName":"provider.invalid-request"}}` (14).
  The adapter builds this from the session's error (`safeMessage: error.message`, `errorName: error.type`). Errors of
  type `aborted` and `provider.content-filter` instead end the turn with `stopReason: cancelled` / `refusal`.

`opencode-retry-cancel.ndjson`: cancelling during a retry wait ends the prompt with
`{"stopReason":"cancelled","_meta":{"opencode/retry":{…the pending retry…}}}` (16). `PromptResponse._meta` holds
the retry only when the turn ends while one is pending. Otherwise it is `{}`.

**Driver work:** set the turn's retry time and attempt from `_meta["opencode/retry"]`, clear it on `null`, and treat
the retry error as the activity's reason (activity "retrying"). End the prompt by surfacing the JSON-RPC error message
as the turn's error, using `data.errorName` for the kind (`provider.*`), and adding an error notice. A `-32000`
"Authentication required" response means the agent isn't signed in.

## 5. Compaction (VIS-D): `opencode-sessions.ndjson` 20–31

With `session.compaction` declared, `/compact` (sent as prompt text) streams:
`compaction_update {compactionId, status:"in_progress"}` (22), then 7 × `compaction_summary_chunk {compactionId, content:{type:"text",text}}`
(23–29), then `compaction_update {compactionId, status:"completed", summary:[{type:"text",text}]}` (30), with the
whole summary in markdown ("## Objective …"). After that comes `PromptResponse {stopReason:"end_turn", _meta:{}}`
with no `usage`. Other statuses from the adapter source: `cancelled`, and `failed` (with `error`, see §4).
Without the capability, the old `session_info_update._meta["opencode/compaction"]` divider is sent instead
(`opencode-controls`). **Driver work:** declare the capability, show "compacting" activity from `in_progress` until the
end status, and put the summary on the compaction item.

## 6. Usage (OC-E)

Every turn ends with `usage_update {used, size, cost:{amount, currency:"USD"}}` followed by
`PromptResponse.usage {inputTokens, outputTokens, totalTokens, thoughtTokens?, cachedReadTokens?, cachedWriteTokens?}`.
The optional fields are sent only when non-zero (adapter `Ah()`). `thoughtTokens: 12` on glm-5.3-flash at effort `high`
(`opencode-sessions` 19). `PromptResponse.usage` covers the **whole turn**: the adapter sums every step's tokens
(`Ki()`). `usage_update.used` is the **last step's** context size, and `cost` is the session's running total cost.
`totalTokens` = input + output + reasoning + cache read + cache write. **Session totals:** the driver accumulates
each `PromptResponse.usage` into `usage.total` and keeps the turn's as `usage.last`. It takes session cost from
`usage_update.cost` (already cumulative, so don't add it up again). Compaction turns carry no usage.

## 7. Sessions and titles (SES-A, SES-B, VIS-F): `opencode-sessions.ndjson` 50–71

- `session/list {cwd}` returns `{sessions:[{sessionId, cwd, title, updatedAt, additionalDirectories?}], nextCursor}`, newest first
  (limit 100). `nextCursor` comes back even when there are no more pages. Titles are generated by OpenCode
  after the first turn ("Single-word reply request"). **No session update ever carries the title**, so titles are only
  available from `session/list`. **Driver work:** after each turn's `PromptResponse`, while the title is unknown, call
  `session/list {cwd}` and take this session's title. This also serves the session picker.
- `session/fork {sessionId, cwd, mcpServers}` returns `{sessionId, configOptions}` for a new session (55). It does not
  replay history, but the fork has it: asked "What single word did you reply with earlier?", it answered "one" (59).
  The fork is listed with the title `"<title> (fork #1)"` (71).
- `session/close {sessionId}` returns `{}`. `session/resume {sessionId, cwd, mcpServers}` returns `{configOptions}`
  and **does not replay history** (unlike `session/load`). It is the cheap re-attach for a session already on screen.
- `session/delete` returns `{}`.

**Title timing** (`opencode-title.ndjson`): right after the first turn ends, `session/list` still gives the
placeholder `"New session - <ISO time>"` (19). About 3 s later it gives the generated title, "Pong response request"
(22). OpenCode answers a `session/list` with a **string JSON-RPC id** (`opencode-title-id.ndjson`, id `"title-1"`).
**Done** (kit 4f5205a): the driver looks the title up after each turn, as the next message goes out and on
reopening, with ids `title-N` outside its numbered calls, one at a time, until it is not the placeholder.

**Fork, then load the copy** (`opencode-fork.ndjson`): `session/fork` after a turn returns the copy's id and
`configOptions` (14–15). `session/load` of the copy replays its history, the user message and the reply (16–20). A
turn in the copy remembers the first one ("walnut", 22–26). `session/fork` takes no cut point (the adapter calls
`session.fork({sessionID})` and leaves the server's `before` unset). **Done** (kit 35059c5): `fork` answers
`spawn(fork)`, and the new chat's driver forks, then loads the copy. A fork from a message is refused.

## 8. Shift+Tab (KEY-A)

opencode.ai/docs/keybinds lists `agent.cycle` = `shift+tab` ("Next agent"), `agent.cycle.reverse` = `none`, and
`variant.cycle` = `ctrl+t` ("Cycle model variants"). The binary matches. In the 2.1.3 TUI keybind table, `agent.cycle` is bound to `shift+tab` ("Next agent"). `agent.cycle.reverse` is
unbound, and `variant.cycle` (model effort variants) is on `ctrl+t`. `agent.cycle` runs `agent.move(1)`:
`index = list.findIndex(current) + 1`, wrapping from the last agent to the first. The list is
`location.agent.list().filter(a => a.mode !== "subagent" && !a.hidden)`. The ACP `mode` option is built by the same
filter over the same `agent.list` call, in the same order (adapter: `modes: d.data.filter(j => j.mode!=="subagent"&&!j.hidden)`).
So for OpenCode, **`mode_cycle` = select the next value of the ACP `mode` option in its listed order, wrapping**
(build → plan → build for the default agents).

## 9. Effort on model change (EFF-D): `opencode-sessions.ndjson` 8–49

- The effort option (`id:"effort"`, `category:"thought_level"`) is **re-sent in the `session/set_config_option`
  response's `configOptions`** on every model switch. No `config_option_update` notification is sent for a
  change the client asked for.
- Switching model **resets effort to `default`** and replaces the option list with the new model's variants:
  glm-5.3-flash `[low, high, max, default]` → haiku `[none, low, medium, high, xhigh, max, default]` (34).
  The old value is **not** kept, even when it is valid for the new model (glm `max` → haiku shows `default`, 46).
- A model without variants (`minimax-cn/MiniMax-M4`) has **no effort option at all** (37).
- Setting an effort the model doesn't offer fails: `-32602 "Invalid params: effort not found: bogus"` (49).

**Driver work:** treat each `configOptions` set as authoritative. When there is no `thought_level` option, clear the
effort list and current value, and drop the `set_effort` capability. Otherwise replace both from the option.

## 10. Skills (`opencode-skills.ndjson`)

The scratch repo held a project skill (`.opencode/skills/greet-friend/SKILL.md`) and a custom command
(`.opencode/command/tz.md`). On 2.1.3, `available_commands_update` lists `init`, `review`, `tz` and `compact` and
**no skills** (5), not even the global skills installed on the capture machine. The adapter builds the list from
the server's `command.list` (`bi(e) = e.commands.map(...)`). Skills live in a separate `skill.list` that ACP never
reads. OpenCode 1.19.6 did list skills, but as plain commands with only `name` and `description`, so they could not
be told apart (not committed: the list named the machine's personal skills). **So there is nothing to put in the
Skills group for OpenCode over ACP.** The model still loads skills itself through its `skill` tool. Pinned by
`given_opencode_2_1_3_with_a_project_skill_should_list_only_its_commands`.

## Other notes

- `PromptResponse` of a `/compact` turn and of cancelled turns carries no `usage`.
- `available_commands_update` arrives again after `session/fork` and `session/resume`.
- Agent-to-client requests other than permission and elicitation were not seen.
