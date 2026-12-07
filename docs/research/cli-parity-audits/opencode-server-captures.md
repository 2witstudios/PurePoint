# OpenCode server API (`opencode serve`) alongside ACP: captures and topology

OC-F investigation for the CLI-parity PR. Every claim below comes from opencode 2.1.3 on this machine,
either from a live run or from the code bundled in the binary (`strings ~/.opencode/bin/opencode`).
The fixtures are in `crates/pu-core/tests/fixtures/conversation/live/opencode-server/`.

## Summary

- **Both processes work on the same sessions.** `opencode acp` in 2.1.3 already runs as a client of a
  private `opencode serve --stdio` that it spawns itself, and every server writes to the one SQLite store
  (`~/.local/share/opencode/opencode.db`, WAL mode, with a durable event log). A second
  `opencode serve --stdio`, owned by PurePoint, sees and changes the ACP session by ID straight away.
  Rename, revert, saved-permission changes and title changes go both ways.
- **Topology decision: a sidecar.** Run one PurePoint-owned `opencode serve --stdio --port 0` per
  worktree next to the existing `opencode acp` process. The single source of truth is OpenCode's own
  database. ACP stays the transport for turns. The sidecar handles the operations ACP can't reach.
  `opencode acp` can't be pointed at our server (see "Why not attach ACP to our server" below).
- **Share is gone in 2.1.3.** The binary's keymap says `"session.share": "Deprecated: session sharing was
  removed"` (the same text for `session.unshare`). There is no share operation among the 146 OpenAPI
  operations, and the only `share` left is the legacy config key. OC-H can't be built against the
  installed CLI.
- **Undo/redo restores files and history**, but only when the session's directory is the canonical path
  (see "Pitfall").

## The server

| Item | Finding | Evidence |
|---|---|---|
| Launch | `opencode serve --stdio --port 0`, cwd = worktree, env `OPENCODE_PASSWORD=<32 random bytes, base64url>` | `serve` source: mode `stdio`; the same launch that `opencode api --standalone` and `opencode acp` use (`cli.standalone.endpoint`) |
| Readiness | Prints one JSON line on stdout: `{"url":"http://127.0.0.1:<port>"}` | live |
| Bind | Hostname defaults to `127.0.0.1`. `--port 0` picks a random free port. Verified with `lsof`: `TCP 127.0.0.1:<port> (LISTEN)` | live |
| Auth | HTTP Basic, user `opencode`, password from `OPENCODE_PASSWORD` (or `OPENCODE_SERVER_PASSWORD`). Without it every route returns 401, including `/openapi.json` | live (`401` then `200`) |
| Secret hygiene | In stdio mode the server deletes `OPENCODE_PASSWORD`/`OPENCODE_SERVER_PASSWORD` from its own env before it spawns tools, so agent shell commands can't read it | `serve` source: `if(e.mode==="stdio")delete process.env.OPENCODE_PASSWORD…` |
| Lifetime | Exits when its stdin closes. A SIGKILLed parent leaves no server behind (tested: no `opencode serve --stdio` process remained), so a daemon crash can't leak it | live; `Ne()` waits on stdin `end`/`close` |
| Spec | `GET /openapi.json` (authenticated), 146 operations | `openapi.json` fixture |
| Health | `GET /api/info` → `{version, pid, urls, paths, capabilities}` | `same-session-symlinked-cwd.ndjson` |
| Locations | One server serves many directories. Location-scoped routes take `?location[directory]=<abs path>` (deepObject), and session routes resolve the location from the session | spec; `saved-permissions-and-mcp.ndjson` |
| Cold start | A location's first request can take 30–60 s while plugins activate. Before that, requests fail with `503 ServiceUnavailableError: Location plugins did not finish activating`, and ACP `session/new` fails the same way (`-32603`, `errorName: ServiceUnavailableError`). A retry succeeds | live (this machine has ~5 agents building); `acp0.err` log line |
| Background service | `opencode service …` is the user's own long-lived server (password in `~/.config/opencode/service.json`). We must **not** use it: its lifecycle and password are the user's | `opencode service --help`, `service.json` |

## Same sessions over ACP and the server

Captured in `same-session-symlinked-cwd.ndjson` (scenario 1) and `revert-undo-redo.ndjson` (scenario 3).

1. ACP `session/new` → `ses_…`. The sidecar's `GET /api/session/{id}` returns it at once, with the
   model chosen over ACP.
2. Two ACP turns write `b.txt`. The sidecar's `GET /api/session/{id}/message` lists every message,
   newest first, typed `user` / `assistant` / `idle` / `model-switched`.
3. Sidecar `PATCH /api/session/{id} {"title":"Renamed by server"}` → 204. ACP `session/list` then returns
   `"title":"Renamed by server"`.
4. Sidecar `POST …/revert/stage` at the first user message, then an ACP `session/prompt`: the ACP
   process **committed** the staged revert on the next turn. The reverted messages were deleted, and the
   model answered "No" when asked whether it remembered writing "two". A revert staged by the sidecar is
   honoured by the ACP process.
5. A saved "always" rule made over ACP (scenario 4, `optionId: "always"` for `echo hi > c.txt`) appears
   in the sidecar's `GET /api/permission/saved` as `{"action":"shell","resource":"echo *"}`. A second
   `echo` didn't ask. After the sidecar `DELETE /api/permission/saved/{id}`, the next ACP turn asked
   again.

### Concurrency

- **Storage:** one SQLite DB in WAL mode. Each session has an event log with a per-session `seq`
  (SSE `durable: {aggregateID, seq, version}`). Neither process corrupted the other's writes in any run.
- **Events don't cross processes.** The sidecar's `/api/event` stream carries only what the sidecar did
  itself (`session.renamed`, `session.revert.*`) plus location-level `*.updated` and
  `mcp.status.changed`. It carried **nothing** from the ACP turns: no step/text events, and no
  `session.renamed` for the title ACP generated itself ("Create c.txt and b.txt"). No saved-permission
  event exists at all. So the engine must **re-read** `GET /api/session/{id}` (title, revert, tokens,
  cost) after every ACP turn ends and after each sidecar action. It must not rely on SSE for
  ACP-originated changes.
- **Busy state doesn't cross processes.** In the middle of an ACP turn (`busy-turn.ndjson`), the
  sidecar's `GET /api/session/{id}` still showed the previous turn's `outcome: succeeded`, and
  `GET /api/session/active` returned `{}`. A mid-turn `PATCH` title worked straight away (204). A
  mid-turn `revert/stage` didn't fail. It **blocked about 30 s** and applied only after the ACP turn
  ended. So the engine has to gate undo/redo on its own turn state (allowed only when the ACP turn is
  idle) and must never send them mid-turn.
- **A clear can wake the sidecar's loop.** `DELETE …/revert` made the sidecar emit
  `session.execution.started` → `succeeded` 0.3 s later with no new messages (a no-op resume). That's
  harmless while ACP is idle, which the gate above guarantees.

### Pitfall: canonical paths (found live)

With the repo at `/tmp/ocx/repo` (on macOS `/tmp` is a symlink to `/private/tmp`), ACP stored the session
with `location.directory = /tmp/ocx/repo` and `subpath: "../../../../tmp/ocx/repo"`. No step recorded a
file snapshot, so `revert/stage {files:true}` returned `files: []` and **restored nothing**. The messages
were still reverted. The same flow with the canonical `/private/tmp/ocx/repo3` recorded
`snapshot.start/end/files` on every assistant step and restored files exactly. `opencode run` also
records snapshots. **The engine must canonicalise (`std::fs::canonicalize`) the cwd it gives ACP
`session/new`/`session/load` and the `location[directory]` it gives the sidecar.**

## Operations (request → response), all against the sidecar

### Undo / redo: `session.revert.*` (`revert-undo-redo.ndjson`)

The model is a movable **staged revert boundary** at a user message. Messages at and after the boundary
are hidden, and their file changes are undone on disk when `files: true`.

| Step | Request | Response | `b.txt`, `c.txt` after |
|---|---|---|---|
| after 2 turns | | | `two`, `hi` |
| undo last turn | `POST /api/session/{id}/revert/stage {"messageID":<turn-2 user msg>,"files":true}` | `200 {"data":{"messageID","snapshot","files":[{file:"b.txt",patch,additions:1,deletions:1,status:"modified"}]}}` | `one`, `hi` |
| undo one more | `… stage {"messageID":<turn-1 user msg>,"files":true}` | `files: [b.txt deleted, c.txt deleted]` | (both gone) |
| redo one | `… stage {"messageID":<turn-2 user msg>,"files":true}` | `files: [b.txt modified]` | `one`, `hi` |
| redo all | `DELETE /api/session/{id}/revert` | `204` | `two`, `hi` |
| stage, history only | `… stage {…,"files":false}` | `files: []` | unchanged |
| make permanent | `POST /api/session/{id}/revert/commit` | `204`; messages after the boundary deleted | unchanged |

- SSE (the sidecar's own actions): `session.revert.staged {sessionID, revert:{messageID, snapshot, files:[{file,status,…}]}}`,
  `session.revert.cleared {sessionID}`, `session.revert.committed {sessionID, to}`.
- `GET /api/session/{id}` carries `revert: {messageID, snapshot?, files?}` while a boundary is staged,
  and `null`/absent otherwise.
- The next prompt **commits** a staged boundary, whichever process runs it (see "Same sessions", step
  4). After that, redo is impossible.
- Errors: 404 `MessageNotFound` / `SessionNotFound`, 409 `SessionBusyError`.
- **What it restores (for `rewind_options`):** with `files: true`, the conversation (messages at and
  after the boundary) and the worktree files the agent's steps changed (tracked from OpenCode's git
  snapshots at each step's start/end). It does not restore files changed outside an agent step, and it
  doesn't restore anything if snapshots weren't recorded (the non-canonical path case, or
  `"snapshots": false` in config). Redo is available until the next prompt or a commit.

### Rename: `session.update` (`same-session-symlinked-cwd.ndjson`, `busy-turn.ndjson`)

`PATCH /api/session/{id} {"title":"…"}` → `204`. SSE `session.renamed {sessionID, title}`. ACP
`session/list` reflects it. The same route takes `archived: bool`, `metadata` and `permissions`.

### Stats: `experimental.session.stats` (`revert-undo-redo.ndjson`)

`GET /api/experimental/session/stats?tools=summary[&project=<projectID>][&from=&to=&timezone=]` →
`{"data":{range:{from,to}, sessions, subagents, prompts, steps, tokens:{input,output,reasoning,cache:{read,write}}, cost, tools:{mode:"summary",totals:{calls,succeeded,failed,unfinished}}, activeDays, streak, activity:[{date,steps}], models:[…]}}`.
Without `project` it covers **every** local session and took **60 s** here, so the engine should scope it
with `project=<session.projectID>` and run it off the request path. `opencode stats --json` is the CLI
front for the same op. Per-session numbers (`cost`, `tokens`) are on `GET /api/session/{id}`.

### MCP status, sign-in and reconnect (`saved-permissions-and-mcp.ndjson`)

- `GET /api/mcp?location[directory]=<wt>` →
  `{"data":[{"name":"linear-test","status":{"status":"needs_auth","error":"…requires a login…"},"integrationID":"mcp_233313f27f316cca"}]}`.
  The status is one of `connected | pending | disabled | failed | needs_auth`.
- `GET /api/integration` lists each MCP server as an integration with an `oauth` method
  (`{"id":"mcp_…","type":"oauth","label":"linear-test"}`) and `connections: []`.
- Sign-in: `POST /api/integration/{integrationID}/connect/oauth?location[directory]=… {"methodID":"mcp_…"}` →
  `{"data":{"attemptID":"con_…","url":"https://mcp.linear.app/authorize?…&redirect_uri=http%3A%2F%2F127.0.0.1%3A<port>%2Fcallback…","instructions":"Authorize linear-test in your browser. This window will close automatically.","mode":"auto","time":{"created","expires"}}}`.
  In `auto` mode the OAuth callback listener is **inside the sidecar** on 127.0.0.1, so the sidecar must
  stay up until the attempt finishes, and the browser has to run on the Mac running the daemon (a phone
  can't complete a loopback redirect). In `code` mode the user pastes a code:
  `POST …/connect/oauth/{attemptID}/complete {"code":"…"}` → 204.
- Poll: `GET …/connect/oauth/{attemptID}` → `{"data":{"status":"pending"|"complete"|"failed",message?,time}}`.
  Cancel: `DELETE …/connect/oauth/{attemptID}` → 204. This is the same flow `opencode mcp auth` uses
  (`cli.mcp.auth.run` → `L$`).
- Reconnect: `POST /api/experimental/mcp/{server}/connect?location[directory]=…` → 204, then SSE
  `mcp.status.changed {server}` (re-read `GET /api/mcp`). Disconnect: `…/disconnect`.
- **Open point for Phase 2:** MCP connections live in each server process. A credential stored through
  the sidecar is in the shared store, but the ACP process's own MCP client has to reconnect to use it.
  The sidecar saw `integration.updated` / `mcp.status.changed` with no action of its own, which suggests
  each server watches the credential and config store. Completing a real OAuth sign-in end to end needs
  a test OAuth MCP server, which Phase 2's LIVE check will cover.

### Saved permissions (`saved-permissions-and-mcp.ndjson`)

- List: `GET /api/permission/saved[?projectID=…]` →
  `{"data":[{"id":"psv_…","projectID":"…","action":"shell","resource":"echo *","time":{created,updated}}]}`.
- Revoke: `DELETE /api/permission/saved/{id}` → 204. The next ACP turn asks again (verified).
- Edit: `PATCH /api/permission/saved/{id} {"action"?,"resource"?}` → 200, or 409 on a duplicate.
- Rules are stored **per project**, not per session. "Always" in ACP saves the command's prefix pattern
  (`echo *`). There is no SSE event for saved-permission changes, so re-read after each turn and after
  each revoke. The config key for rules is `"permissions": [{"action":"shell","resource":"*","effect":"ask"}]`.
  The tool is `shell` in 2.x, and a `bash` rule is silently ignored (scenario 2 never asked).

### SSE: `GET /api/event`

`text/event-stream`. Each `data:` holds JSON `{id, created, type, location?, data, durable?}`. Heartbeat
frames come as `data: heartbeat` with no type. The first frame is `server.connected`. Per the spec,
delivery is volatile: "a slow consumer overflows and fails the stream, and events during disconnection
are missed". So the engine reconnects and re-reads state after a reconnect. Types seen live:
`server.connected, project.updated, session.renamed, session.revert.staged, session.revert.cleared,
session.revert.committed, session.execution.started, session.execution.succeeded, mcp.status.changed,
integration.updated, provider.updated, model.updated, vcs.branch.updated, agent.updated,
command.updated, skill.updated, websearch.updated, reference.updated, plugin.updated`.

## Why not attach ACP to our server (alternatives considered)

1. **`opencode acp` connecting to an existing server:** not possible in 2.1.3. Its source is
   `process.env.OPENCODE_CLIENT="acp"; let o=yield*vZ()…`, where `vZ()` always spawns
   `[execPath,"serve","--stdio","--port","0"]` with a fresh random password. `acp` has no `--server` or
   `--standalone` flag (`opencode acp --help` lists only `--login`), and no env var overrides it.
2. **An ACP endpoint on the server:** none of the 146 operations is ACP (see the spec fixture).
3. **Dropping ACP and running OpenCode chats over the server API** (`session.prompt` + SSE): this gives
   one process, but it means rewriting the OpenCode driver and its replay fixtures, and losing ACP
   features the chat UI already uses. The sidecar keeps one source of truth (OpenCode's DB) with no
   rewrite, and the concurrency rules above are small and testable.
4. **The user's background service** (`opencode service`): rejected, because its lifecycle and
   password belong to the user.

## Engine design that follows (Phase 2)

- One sidecar per worktree. It starts lazily in the background when an OpenCode chat starts in that
  worktree (cold start is slow), with cwd = the canonical worktree path. Health check:
  `GET /api/info`. On a crash, restart with backoff and re-subscribe to `/api/event`. Shut down when the
  worktree's last OpenCode chat closes, by closing its stdin (the server exits on its own) with a kill
  fallback.
- Address: loopback only. Auth: a random password per sidecar, kept in daemon memory only and never
  logged.
- Undo/redo is allowed only while the ACP turn is idle. Map undo to `revert/stage` at the previous user
  message, redo to stage at the next one or `DELETE …/revert` when back at the end. The next prompt
  commits. After each sidecar action and each ACP turn end, re-read `GET /api/session/{id}` into
  SessionInfo (title, revert boundary, tokens/cost).
- HTTP: the workspace already has `reqwest 0.13` (json) in pu-engine. SSE can be read with
  `Response::chunk()`, so no new dependency is needed.

## Share and diagnostics (OC-H, OC-C)

- **Share (OC-H) is unavailable in the installed 2.1.3: it was removed upstream.** The binary's keymap
  says `"session.share": c("none","Deprecated: session sharing was removed")`, and the same for
  `session.unshare`. None of the 146 operations shares a session. The legacy `share` config key
  (`manual | auto | disabled`) is still in the config schema, but nothing reads it. The only CLI text
  mentioning share is `opencode stats` ("Show shareable usage statistics"). `opencode --help`,
  `opencode session --help` and `opencode session export --help` have no share command. PurePoint shows
  no share control for OpenCode.
- **Diagnostics (OC-C) have no server endpoint.** The only LSP item among the 146 operations is the
  `Config.LSP.ServerEncoded` config schema, and `fs.find` is a file-name search. Diagnostics exist only
  in the write/edit tool's state metadata. The bundled TUI renders `o.metadata.diagnostics` (with
  `filePath: o.input.path`) under the write tool. That's the same object ACP sends as
  `tool_call_update.rawOutput.metadata`, and the server returns it as
  `Session.Message.ToolState.*.metadata` (a free-form object). The sidecar adds nothing beyond ACP
  here, so OC-C belongs to the ACP driver.

## Not verified

- Whether the ACP process's own MCP client picks a new credential up without a restart. The sign-in
  itself completes end to end (see the two sections below). The reconnect after it was observed
  from the sidecar, not from `opencode acp`.
- `share`, because it doesn't exist in 2.1.3.

## How the captures were made

A scripted client (`exp.py`, not the drivers) launched `opencode acp` exactly as `acp.rs` does
(`initialize` with `fs` false and `terminal` false, then `session/new {cwd, mcpServers: []}`), with
`session/set_config_option model=opencode-go/claude-haiku-5-5`. Next to it, it ran a PurePoint-style
sidecar `opencode serve --stdio --port 0` with a random `OPENCODE_PASSWORD`, in a throwaway git repo
under `/private/tmp/ocx/` with a scratch `opencode.json`. It logged every ACP frame, every HTTP
request/response and every SSE event.

Fixture line format:
- `{"dir":"out"|"in","frame":…}` is an ACP frame, as in the other live fixtures.
- `{"dir":"out","http":{method,path,body?}}` is a sidecar request, and the following
  `{"dir":"in","http":{status,body?}}` is its response.
- `{"dir":"in","sse":{data|comment}}` is an SSE frame.
- `{"call":{"step":…}}` marks a scripted step.
- `{"note":{…}}` is an observation, such as the worktree's files after a step.

Scrubbing: the repo is `/work`, the home directory is `/home/user`, temp paths are `/tmp/scrubbed`, and
OAuth `state`/`code_challenge` and thinking signatures are `REDACTED`. The model list is cut to three
entries plus the current model, and the integration list to the MCP entry plus two. The stats
`activity` and `models` arrays are cut to the last three entries and the first two. Nothing else was
changed or dropped.

| File | Covers |
|---|---|
| `openapi.json` | the full 2.1.3 server spec from `GET /openapi.json` |
| `same-session-symlinked-cwd.ndjson` | ACP session visible to the sidecar; rename → ACP `session/list`; revert staged by the sidecar and committed by the next ACP turn; the symlinked-cwd pitfall (`files: []`) |
| `revert-undo-redo.ndjson` | undo, undo again, redo one, redo all, history-only stage, commit, with the worktree's files after each step; stats; MCP list |
| `saved-permissions-and-mcp.ndjson` | ACP "always" → saved rule; no ask on the second command; revoke → ask again; MCP `needs_auth`, OAuth start/poll/cancel, reconnect |
| `busy-turn.ndjson` | sidecar reads, rename and revert during a running ACP turn (the revert blocks until the turn ends) |

## MCP sign-in, live through the daemon (OC-K)

`tests/fixtures/conversation/live/opencode-server/mcp-oauth-sign-in.ndjson` is a daemon-level capture (`{"dir","ipc"}` lines are IPC requests and replies). It was taken with OpenCode 2.1.3 under a private `pu-engine --socket`, with OpenCode's XDG config, data and state dirs isolated, so no credential reached the real store. The MCP server and its authorization server were `mcp-oauth-server.py`, which sits beside the fixture: one stdlib-Python process on 127.0.0.1 that answers 401 with RFC 9728 `resource_metadata` and approves every authorisation at once.

The sequence:
1. The re-read shows `needs_auth`.
2. `mcp_authenticate` answers with the authorisation URL. OpenCode has already done discovery and dynamic registration, and the redirect URI is the sidecar's own `http://127.0.0.1:<port>/callback`.
3. curl stands in for the browser: it opens the URL and follows the 302 to the callback.
4. The sidecar exchanges the code (PKCE S256) and connects.
5. The route's attempt poll reports `complete` and reconnects. The re-read shows `connected`.
6. The notices "Signing in to oauthdemo: …" and "Signed in to oauthdemo." appear.
7. `agent_health` lists the sidecar on loopback with a recent re-read.

The browser must run on the daemon host, because the callback listens on that machine's loopback.

## Live verify through the daemon (all server rows)

`docs/research/cli-parity-audits/opencode-server-scripts/live_verify.py` is a repeatable end-to-end
check, in the style of the Codex `live_verify.py`. Run it from the repo root after
`cargo build -p pu-engine -p pu-cli`:

    python3 docs/research/cli-parity-audits/opencode-server-scripts/live_verify.py \
      --out crates/pu-core/tests/fixtures/conversation/live/opencode-server/daemon-live-verify.ndjson

**MOCK PROVIDER.** The model is `mock_model.py`, a scripted OpenAI-compatible chat-completions
server and OpenCode's only provider. Everything else is real:

- `opencode acp` and the PurePoint-owned `opencode serve --stdio` sidecar (2.1.3);
- the byo-agent-kit driver;
- a private `pu-engine` on a temp socket, with HOME and XDG dirs in a temp dir so nothing is shared
  with the daemon you use;
- the `pu` CLI;
- `oauth_mcp.py`, a local OAuth-protected MCP server.

Messages go through `pu spawn --chat`, `pu send` and `pu wait`. Actions, approvals and health go to
the socket as the apps send them. Each step writes one evidence line. Ports and the temp root are
scrubbed, and the sidecar password never leaves the daemon.

Run on 2026-12-07 against 316610e6: 17/17 PASS (`daemon-live-verify.ndjson`, pinned by
`given_the_daemon_live_run_should_have_passed_every_server_action_through_pu`).

| Step | Shown |
|---|---|
| spawn, two turns | `b.txt` = `one`, then `two`. The re-read sets OpenCode's title and usage and offers `undo` |
| undo (OC-G/SES-E) | `rewind {option_id: "undo"}` on the second prompt: `b.txt` back to `one`, that turn's items gone, notice names `b.txt` |
| redo | `b.txt` = `two`, every item back |
| rename (OC-I/VIS-F) | the title is in the snapshot after the re-read |
| stats (OC-J) | project-scoped, per-tool (`write` ×2) |
| saved permissions (OC-L) | "Always allow" on `echo hi > c.txt` saves `echo *`. It is listed, the next `echo` runs without asking, `revoke_permission` removes it, and the next `echo` asks again |
| MCP (OC-K) | `oauthdemo` `needs_auth`, then `mcp_authenticate`, the browser leg with curl, then `connected` and "Signed in to oauthdemo." `mcp_reconnect` makes the server see a fresh authorised `initialize` |
| health (OC-F) | `agent_health.companions` shows the row running on loopback with its last re-read and no error. `pu doctor` prints it |
| kill | no sidecar left in the repo, and no companion rows |
| raw stats frame | `stats?tools=detail&project=…` read from our own `opencode serve` on the same store: `tools.mode = "detail"` with `usage[]` per tool. The route maps it, and the route tests serve it |

The route tests in `crates/pu-engine/src/opencode_route_live_tests.rs` answer the stub sidecar with
these live bodies, and with those of `revert-undo-redo` and `saved-permissions-and-mcp`:

- the session with and without a staged revert, the message list and the stage answer;
- the saved rule, the MCP list and the OAuth attempt;
- the detail stats frame.

So undo/redo, rename, stats, saved permissions and revoke, MCP sign-in and reconnect all run today's
route against OpenCode's real shapes.

A note from the first run: "Always allow" saves one `<word> *` rule for each command that
OpenCode's shell parser finds in the command line. A first draft of the mock copied the prompt's
second line, PurePoint's sender context, into the command. That one approval saved `echo *`,
`PurePoint *`, `informational *` and `"source":"cli"} *`. The mock now uses the first line only.
