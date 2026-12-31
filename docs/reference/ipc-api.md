# IPC API Reference

The PurePoint daemon communicates with clients (CLI, macOS app, Windows app) via NDJSON over a Unix domain socket on Unix, or a private named pipe on Windows. The protocol is identical on both.

## Transport

| Property | Value |
|---|---|
| Socket path | `~/.pu/daemon.sock` (Unix: mode 0600; the daemon keeps `~/.pu` at 0700) |
| Windows endpoint | `\\.\pipe\purepoint-<hash16>-daemon`, where `<hash16>` is the first 8 bytes of SHA-256 of the normalized socket path. The socket path is not created but still names the `.pid`, `.lock` and `.projects.json` siblings. Protected owner-only DACL, remote clients rejected ([windows-app.md](../product/windows-app.md) WINAPP-003/004) |
| Access | Only processes running as the daemon's user. Unix: every accepted connection's peer uid must equal the daemon's effective uid, or it is closed. Windows: the client token's user SID must equal the daemon's, and clients refuse a server whose SID differs or whose PID is not the live PID in `daemon.sock.pid` |
| Protocol version | 28 |
| Framing | Newline-delimited JSON (one JSON object per line) |
| Max message size | 1 MB (1,048,576 bytes); a longer line gets one `FRAME_TOO_LARGE` error and the connection is closed |
| First request | Must arrive within 30 seconds of connecting, or the connection is closed |
| Max connections | 1024 (semaphore-limited; further connections get one `BUSY` error line and are closed) |
| Client timeout | 30 seconds |
| Binary data | Hex-encoded within JSON |

## Request format

All requests are JSON objects with a `"type"` field (snake_case) identifying the operation:

```json
{"type": "health"}
{"type": "spawn", "project_root": "/path", "prompt": "fix the bug", "agent": "claude"}
```

## Response format

Responses use the same `"type"` field convention. Error responses have `"type": "error"`:

```json
{"type": "error", "code": "AGENT_NOT_FOUND", "message": "no agent with id ag-abc"}
```

### Long replies

From protocol 25, a reply that may be long comes as any number of batch lines of about 64 KiB each, then the closing reply they belong to. The daemon builds a batch only once the one before it was taken. A short reply is its closing line alone. A client keeps the batches and puts them into the closing reply:

| Batch | Before | Joined |
|---|---|---|
| `{"type": "conversation_items", "agent_id", "start", "items"}` | `conversation`, `conversation_subscribed` | `start` drops the items kept so far. An item sent again replaces its earlier copy. The closing reply's `first_item_id` names the snapshot's first item among the batches, and its own `items` bring them up to its exact `revision`. Without `first_item_id`, its `items` are all there is |
| `{"type": "inventory_rows", "projects", "agents", "worktrees"}` | `inventory` | the closing reply's own rows come last |
| `{"type": "data_chunk", "part", "data_base64"}`, `part` one of `data`, `stdout`, `stderr` | `fs_read_result`, `conversation_attachment_data`, `git_exec_result` | the pieces of a part join as base64 text, the closing reply's own last |
| `{"type": "read_records", "records"}` | `read_result` | the closing reply's own records come last |

An `error` may come in place of the closing reply; the batches before it are then dropped.

## Error codes

| Code | When |
|---|---|
| `PARSE_ERROR` | Malformed JSON request (the connection stays open) |
| `FRAME_TOO_LARGE` | Request line over 1 MB; the connection is closed right after |
| `REPLY_TOO_LARGE` | Over the mesh: the reply is more than the machine's memory budget lets one member have at once ([MACH-013](../product/machines.md#session-multiplexing-mach-013)); the message says what was too large and what to ask for instead |
| `REPLY_DROPPED` | Over the mesh: the request **was carried out**; only its long reply is missing, because this device hasn't read what it asked for before and there was no memory left, or because it is too long. An error is never dropped: its message is cut. Never send the request again by itself: look at what it did |
| `ANSWER_LOST` | Over the mesh: the connection to the other machine ended after the request, or part of it, went out and before its answer came. It **may have been carried out**: check before sending it again, and never send it again by itself unless a repeat can't do it twice. `PEER_UNREACHABLE` means it never ran. A stream that only follows something (a terminal, a chat, a project's status) ends without it: open it again |
| `OPENING_ENDED` | Over the mesh: a terminal or chat this device was opening lost its memory to another it opened, because the device had not read it for 2 s (or nothing of it had moved for 15 s) while its other unread replies used up its budget ([MACH-013](../product/machines.md)). The channel closes after it. Open it again. |
| `AGENT_NOT_FOUND` | Agent ID does not exist |
| `WORKTREE_NOT_FOUND` | Worktree ID does not exist |
| `WORKTREE_CHANGED` | More or other work would be lost than the removal was agreed to for |
| `NOT_FOUND` | Template, agent def, swarm def, trigger preset or trigger not found |
| `NOT_INITIALIZED` | Project not initialized (run `pu init`) |
| `ALREADY_INITIALIZED` | Project already initialized |
| `PROJECT_HAS_LIVE_AGENTS` | `remove_project` without `suspend_agents` while the project has live agents |
| `DAEMON_NOT_RUNNING` | Daemon is not running |
| `DAEMON_CONNECTION_FAILED` | Connection to daemon failed |
| `PROTOCOL_MISMATCH` | Client/daemon protocol version mismatch |
| `IO_ERROR` | File I/O failure |
| `JSON_ERROR` | JSON parse/serialization error |
| `YAML_ERROR` | YAML parse/serialization error |
| `INTERNAL_ERROR` | Unexpected internal error |
| `SPAWN_FAILED` | Agent spawn failed |
| `KILL_TARGET_REQUIRED` | Kill command requires --agent, --worktree, or --all |
| `INVALID_ARGUMENT` | Invalid argument provided |
| `CALLER_REFUSED` | The caller's credential proves nothing, the agent run it comes from has ended, or it can't be told who it is. The connection is closed right after |

## Core operations

### Global inventory and ownership

The query is one daemon operation, independent of client cwd:

```json
{"type":"inventory","kind":"summary"}
{"type":"inventory","kind":"projects"}
{"type":"inventory","kind":"agents","state":"running"}
{"type":"inventory","kind":"worktrees","project_root":"/project"}
{"type":"resolve_agent","agent_id":"ag-abc"}
```

Inventory returns `type: inventory`, observation time, optional project scope (null means global), `complete`, whole-scope `summary`, project summaries/availability/errors, and requested flat agent or worktree records. Running counts refer to daemon-owned live processes, with separate `running_ai_agents` and `running_terminals`; suspended, broken and unknown are separate. State filters apply to records, not summary counts. Unknown means persisted running state with no owned live session. Unreadable projects yield partial responses, while known live sessions remain visible. Standalone shells have null project ownership.

ResolveAgent returns `type: agent_resolved`, agent_id, project_root and worktree_id. Legacy Status (with agent_id), Kill (single agent), Suspend (single agent), Resume, and Rename accept an empty project_root for daemon ownership resolution. Explicit roots constrain ownership. Bulk requests require a root. Duplicate durable IDs return AMBIGUOUS_AGENT; a live session owned by another project returns AGENT_OWNERSHIP_CONFLICT; an incomplete durable inventory returns INVENTORY_INCOMPLETE when a known live owner cannot resolve the ID. Standalone shells support status/logs/input/attach/kill and reject resumable project operations with UNSUPPORTED_AGENT_OPERATION.

Production registry: `<socket>.projects.json`, loaded on startup and atomically updated by `init` (add) and `remove_project` (remove) — nothing else adds a project, so a removed project stays removed even while other clients still use it. A registered root whose folder still exists but has no `.pu/manifest.json` (removed by an older client) is dropped in the background when the daemon starts (inventory itself never changes the registry); a root whose folder is missing stays, reported unavailable, since it may be on an unmounted volume. `/`, `$HOME` and ancestors of `$HOME` are never registered, even when `~/.pu/manifest.json` makes `$HOME` look initialized; such entries left by older daemons are removed when the registry loads. Requests naming such a root fail with `project_root_not_allowed`, except `status`, `subscribe_status`, `read` and `kill`, which stay available so agents an older version recorded there can be seen and stopped. Roots are canonical, registration survives restart, and startup does not resume agents. Health returns registered roots and counts only session handles without observed exits.

The registry is ordered, and that order is the one every client shows for the machine. New projects are appended; `inventory` (projects) and Health list roots in registry order. Registries written by older daemons, which kept roots sorted by path, load in that order.

### Reorder projects

Set the order of the registered projects (protocol 14). A change is pushed to `subscribe_projects` streams.

**Request**: `{"type": "reorder_projects", "project_roots": ["/b", "/a"]}`

**Response**: `{"type": "project_order", "project_roots": ["/b", "/a", "/c"]}`

The listed roots move to the front in the given order. Registered roots not listed follow in their current order, and unknown roots are ignored, so a client with a stale list can reorder projects but never drop one. Roots are canonicalized like registration. The new order is written atomically to the registry before the reply.

### Health

Check daemon liveness and protocol version.

**Request**: `{"type": "health"}`

**Response**:
```json
{
  "type": "health_report",
  "pid": 12345,
  "uptime_seconds": 3600,
  "protocol_version": 14,
  "projects": ["/path/to/project"],
  "agent_count": 3
}
```

### Identify, WhoAmI

The daemon works out who is calling from the process ([DAEMON-021](../architecture/daemon-engine.md)). `identify` helps it, and may only be the first request of a connection. It has no answer unless it is refused (`CALLER_REFUSED`).

**Request**: `{"type": "identify", "credential": "r-….…", "run_id": "r-…", "call": {"tool": "agent_list", "id": "toolu_…"}}`

All three are optional. `credential` is what the daemon gave the chat's own `pu mcp`. `run_id` is the `PU_RUN_ID` the client inherited. `call` is the tool call its requests are for, for the audit.

**Request**: `{"type": "who_am_i"}`

**Response**: `{"type": "caller", "agent": {"agent_id": "ag-…", "run_id": "r-…", "project_root": "/path", "started_by": ["ag-…"], "has_tools": true}}`, with `agent` null for the person. `started_by` has the nearest first.

### AppProof

**Request**: `{"type": "app_proof"}`

**Response**: `{"type": "ok"}`, once PurePoint's app has [proved](../architecture/daemon-engine.md) to the daemon of its Mac that it is the one that asks. On Windows, the daemon looks whether the installed app asks, and there is nothing to prove. Refused with `APP_ONLY` like everything that only the app may do, on a Mac with `detail.prove`, which says how to prove it, and after a proof that doesn't count with `detail.unproven`, which says why. `PERSON_ONLY`: an agent could be behind whoever asks, so its answers don't count. A daemon that asks for no proof answers `ok` to everyone else.

### Audit

What agents and other machines did here.

**Request**: `{"type": "audit", "about": "ag-…", "since": 1766000000, "limit": 100}` (`about` and `since` optional; at most 5000)

**Response**: `{"type": "audit", "entries": [{"at": 1766000000, "fields": {"by": "ag-…", "op": "kill", "outcome": "ok"}}], "more": false}`, oldest first. `more` says older ones were left out.

### ConversationComputer

How much a chat's agent may do with [the apps on this computer](computer-trust.md), and which it is using now, for the chat's header.

**Request**: `{"type": "conversation_computer", "agent_id": "ag-1", "after": "…"}`

**Response**: `{"type": "conversation_computer", "revision": "…", "level": {"trust": "ask", "computer": "full", "role": "app-release"}, "using": [{"app": "Safari", "machine": "studio"}], "never_ask": false}`

- `level.trust` is what comes out, and `computer` what this computer allows. `role` is the one that allows less, if one does. Without `level`, none can be promised: there is no tool that uses the apps, or [one can't be held to a level](computer-trust.md#2-which-tools-it-is-about), or the agent isn't running.
- `using` has the apps of the calls that run now, the newest first, as the agent named them. `machine` is another one of the mesh whose app it is.
- `never_ask`: nothing that a tool asks on this computer reaches the person. It is told whatever the level.
- With `after`, the `revision` of an earlier answer, it answers once that has changed, or after 20 seconds.

Who may read it is the same as for `computer_trust`: this computer, and a phone or tablet that may answer questions in every project, on a connection of its own.

### RoleList, RoleApprove, RoleTrustSet

The [roles](../guide/roles.md) an agent can be started in.

**Request**: `{"type": "role_list", "project_root": "/path"}`

**Response**: `{"type": "role_list", "roles": [{"name": "fixer", "place": "project", "role": {…}, "approved": false, "approved_before": "…", "digest": "…", "content": "…"}]}`. `place` is `built_in`, `machine` or `project`. `role` is the parsed file, or `problem` says why it can't be used. `approved_before` is what the person approved of this name earlier, when it isn't this. `approved_by` is there when an [agent approved it](person-only-questions.md#what-an-agent-may-do-then) as it is: `agent`, `agent_name`, `at` and perhaps `raised_from`. A role that isn't built in has the `path` of its file. `rules` are its rules for the apps on a computer in words, each with `answer`, `about` ("pay anywhere") and perhaps `until`.

**Request**: `{"type": "role_approve", "project_root": "/path", "name": "fixer", "digest": "…"}`

`digest` names the contents the person saw; if the file is another by now, the answer is `ROLE_CHANGED`. It is for the person alone, on this machine: not for an agent, a peer, or anything the daemon started.

**Request**: `{"type": "role_trust_set", "project_root": "/path", "name": "fixer", "digest": "…", "trust": "ask"}`

Writes how much agents in the role may do with [the apps on a computer](computer-trust.md) into its file and approves that change. Without `trust`, the role has the computer's level. A lower level counts at once for agents that run. The answer is the `role_list`. It is for the person alone too (`PERSON_ONLY`). `ROLE_CHANGED`: the file isn't what `digest` names. `ROLE_NOT_APPROVED`: the person hasn't approved it as it is, so they do that first. `ROLE_INVALID`: it is built in, or has a mistake.

### Own tools

The person's [own tools](../guide/your-tools.md) on this daemon's machine. A tool is `{"name": "linear", "runs": {…}, "guide": "…", "time_limit": 60, "per_chat": true, "bound": true, "off": true}`, all but the first two optional. `runs` is `{"kind": "web", "url": "…", "headers": ["Authorization"]}`, `{"kind": "server", "command": "npx", "args": […], "env": ["API_KEY"], "folder": "…"}` or `{"kind": "program", "command": "…", "args": […], "env": […]}`. It only names its secrets: no answer holds a value.

| Request | Response |
|---|---|
| `{"type": "own_tool_list", "after": "<revision>"}` | `{"type": "own_tools", "revision": "…", "tools": [{"tool": {…}, "added_by": {"agent_id": "ag-…", "name": "…"}, "added_at": 1766000000, "state": "ready", "problem": "…", "missing": ["API_KEY"], "changeable": true, "offers": [{"name": "search", "about": "…"}], "sign_in": {"state": "signed_in", "until": 1766000000}}]}`. With `after`, once the list is something else than at that revision, or after 20 seconds |
| `{"type": "own_tool_save", "tool": {…}, "secrets": {"API_KEY": "…"}, "change": "<name>"}` | `{"type": "own_tool", "tool": {…}}`. `change` names the tool it takes the place of; without it the tool is new. Of `secrets` only new values are sent |
| `{"type": "own_tool_fetch", "name": "mail", "runs": {…}, "secret": "API_KEY", "from": {"from": "command", "run": ["pass", "show", "mail/key"]}}` | `own_tool`, with `fetched` (`{"API_KEY": {"from": "command", …}}`). From now on the command is run each time the tool starts, and no value is kept; without `from`, no longer. `runs` is what the person sees the tool run: `TOOL_CHANGED` if that is something else by now. `TOOL_INVALID` for a secret in an address, or for `op`. Only the person's (`PERSON_ONLY`), on this machine, and on a Mac or on Windows from the app (`APP_ONLY`) |
| `own_tool_switch` (`name`, `on`), `own_tool_try` (`name`) | `own_tool` |
| `own_tool_remove` (`name`) | `ok` |
| `own_tools_find` | `{"type": "own_tools_found", "found": [{"tool": {…}, "from": ["Codex"], "already": "linear", "problem": "…"}]}`: servers in the harnesses' own settings |
| `own_tools_bring_in` (`names`) | `own_tools` |
| `own_tool_sign_in` (`name`, `return_to`) | `{"type": "own_tool_sign_in_at", "url": "…"}`. `return_to` is where the person's browser goes afterwards |
| `own_tool_signed_in` (`name`, `address`), `own_tool_sign_out` (`name`) | `own_tool`. `address` is the whole address the browser went to |
| `own_tool_phone_connect` (`entry`, `key`, `name`) | `{"type": "own_tool_phone", "connected": false, "kept": false, "why": "not-open"}`, once the person has looked at the phone's code at that computer: up to 5 minutes. `key` is the phone's public key, 65 bytes in base64url, and `name` has at most 40 characters. Only the person, on a phone that may answer in every project. See [part 7](person-only-questions.md#7-a-question-that-a-phone-signs) |
| `own_tool_phones` (`entry`) | `{"type": "own_tool_phones", "keys": ["…"]}`: the IDs of the keys that can sign for it now. The same people |
| `{"type": "own_tool_catalog", "after": "<revision>"}` | `{"type": "own_tool_catalog", "revision": "…", "sets": [{"entry": "linear", "same": "…", "tools": […]}], "has": ["…"]}`: what the caller has, in MCP's words. `has` names the servers its harness has itself |
| `{"type": "own_tool_call", "call": {"entry": "linear", "tool": "search", "arguments": {…}, "can_ask": true, "chat": "…"}}` | Streams `own_tool_progress`, then `{"type": "own_tool_result", "result": {…}}`, MCP's own result or its question for the person. A question that [only the person can answer](person-only-questions.md) isn't sent to the caller: the daemon asks it in the chat. The next call brings the `answers` and the `state` that came with it. Hanging up cancels it |

`changeable` says that agents can change what it runs, so they can get at its secrets: a shell, or something in a folder that they work in. `state` is `off`, `ready` (starts when it is used), `starting`, `running`, `needs_sign_in` or `failed`. Errors are `TOOL_NOT_FOUND`, `TOOL_INVALID`, `SIGN_IN_FAILED` and, for anyone but the person who would change what runs with a kept secret or its command, `SECRET_KEPT` (on a Mac or on Windows it has to come from the app: `APP_ONLY`). An agent's role is applied to the catalog and to each call. On another machine they come with the `spawn` grant.

An entry that uses the apps on the computer has `computer`, the most agents may do with them. An agent's call at `off` is refused with `COMPUTER_OFF`.

### ComputerTrust / ComputerTrustSet / NeverAskSet / ComputerRuleAdd / ComputerRuleRemove

What agents may do with [the apps on this computer](computer-trust.md): the level (`off`, `ask` or `full`), and the rules kept here.

| Request | Response |
|---|---|
| `{"type": "computer_trust"}` | `{"type": "computer_trust", "trust": "ask", "rules": […], "tools": [{"name": "thirdhand", "held": true}], "never_ask": false}`. While `never_ask` is on, `never_ask_since` says when it was turned on (`at`, Unix seconds) and the `device` it was turned on from, if it wasn't this computer. `confirm_first` tells a phone that [isn't confirmed here](person-only-questions.md#whose-phones-and-machines) what the person has to do before it can turn that on |
| `{"type": "computer_trust_set", "trust": "full"}` | the same, as it is now |
| `{"type": "never_ask_set", "on": true}` | the same. [What it does](person-only-questions.md#a-person-who-doesnt-want-to-be-asked) |
| `{"type": "computer_rule_add", "rule": {"answer": "never", "about": {"what": "delete"}}}` | the same. `RULE_INVALID` if it says nothing clear |
| `{"type": "computer_rule_remove", "id": "cr-7k2m9x1a"}` | the same. `RULE_GONE` if there is none: its last time was used, or somebody took it back already |

Each of `rules` has the rule as it is `kept`, and in words for people: what it is `about` ("delete anywhere") and `whose` it is ("every agent"). `kept` has `id`, `rule` (`answer`, `about`, `until`, `times`) and, for an "Always" or a "Never", `said_of`: the role it was said for (`who`) and those above it (`above`).

`tools` are the person's tools that use the apps here, but for those switched off. `held` says whether one [can be held to the level](computer-trust.md#2-which-tools-it-is-about); it is left out until the tool has been started once. While one can't be held, an app must not offer Ask me first or Full: they would promise what nothing keeps.

Changing it is local. Reading it is too, but for a phone or tablet that may answer questions (`conversation_respond`, in every project) on a connection of its own, which may also send `never_ask_set` (`on`: only once it is confirmed here, else `NOT_CONFIRMED`); anyone else gets `not_granted`. Changing it is the person's alone: an agent, and anything started in one of PurePoint's terminals, gets `PERSON_ONLY`.

### MeshConfirm

`{"type": "mesh_confirm", "members": ["d-1a2b3c"]}`: these phones and machines, by member ID, [may answer for the person here](person-only-questions.md#whose-phones-and-machines). Local, and the person's alone: `PERSON_ONLY` for an agent and in PurePoint's terminals, also while **Never ask me** is on. Answers like `mesh_status`, whose `known` lists everyone who may, and `tried` who wanted to and isn't confirmed; the `admins` frame of `subscribe_mesh` has both too, on each change. Errors: `MESH_MEMBER_NOT_FOUND` for an ID that isn't another member's, `INVALID_ARGUMENT` for none, and `CONFIRM_SINGLY` for several of which an agent let one in, or when whom agents let in can't be read.

### MeshNotMine

`{"type": "mesh_not_mine", "member": "d-1a2b3c"}`: this phone or machine may not answer for the person here, or not any more. It stays in the mesh, leaves `known` and `tried`, and isn't offered beside a question again; `mesh_confirm` still takes it. Guarded and answered as `mesh_confirm` is.

### AgentsWhose

`{"type": "agents_whose"}`: the agents and terminals here of which [nobody knows who is behind them](person-only-questions.md#a-person-who-doesnt-want-to-be-asked), and of which the person hasn't said whose they are. → `{"type": "agents_whose", "agents": [{"id": "ag-1", "name": "Fix the cart", "project": "shop"}], "lost": false}`. An agent has no `project` in this machine's Home, `terminal` if it is one, and `from`, the phone or machine that started it, where this machine noted one, or else the project's own list names one. An agent can change that list, so a missing `from` proves nothing. `said_on` is the phone or tablet on which the person said that it is theirs, and which may not answer for them any more. `lost`: PurePoint had a note of it, and lost it. `not_mine` has those of which the person said that they aren't theirs, with the same fields; it is left out while there are none. The question is open while `agents` has one. An app shows it in its settings and never brings it up by itself, and nothing waits for it.

`{"type": "agents_say_whose", "mine": ["ag-1"], "not_mine": ["ag-2"]}`: the person's answer, by ID. Those of `mine` count as begun by the person here; a phone or machine that is noted for one stays noted. Said on a phone or tablet, `mine` holds only while that one is confirmed here; after that the agent is in `agents` again. Those of `not_mine` stay as they are and aren't asked about again; `mine` still takes them later. Same answer. Errors: `AGENT_NOT_FOUND` for one of `mine` that no project has, `INVALID_ARGUMENT` for none or for one in both, `NOT_CONFIRMED` for a phone or tablet that isn't confirmed here, also with `not_mine` alone, and `IO_ERROR`; then nothing is changed.

Both are the person's alone: `PERSON_ONLY` for an agent and in PurePoint's terminals, also while **Never ask me** is on. No terminal can say `mine`, on any system, since an agent can have the system start a program that looks like the person:

- On a Mac, the app has to prove that it asks (`APP_ONLY`).
- On Windows, the daemon takes it from the installed app, by the place of its program, and refuses any other (`APP_ONLY`). That is no proof: the app isn't signed there, so an agent can put a program in its place. A daemon that wasn't installed goes by the app's name (`PERSON_ONLY`).
- On Linux there is no app, so it is refused (`PERSON_ONLY`).
- On all of them, a phone or tablet can say it that is connected to this machine directly, may answer its agents' questions (`conversation_respond`, for every project) and is confirmed here (`NOT_CONFIRMED`). `confirm_first` in the answer says what the person has to do for that. Another machine can't, nor a phone through one.

### Within

`{"type": "within", "access": {"role": "reviewer", "permissions": ["message", "read"], "may_start": ["reviewer"], "confines": [{"commands": [], "tools": []}]}, "agent": {"agent_id": "ag-1", "name": "Build"}, "approved": ["<digest>"], "request": {…}}`

How a daemon sends another machine a request of an agent with a role, one that names a role, or one of any agent that changes or calls the person's tools. `agent` says who that is: such a change is then treated as an agent's there too. `job` comes with a call: the turn of its chat. `access` applies to `request`, to what follows on the connection and to what it starts. `approved` are the roles approved where it comes from. Accepted from a machine's daemon only, never from a device.

Three more say what only that daemon can know, and are left out when false:

- `"person": true`: the person there sends this themselves. It comes with an answer to a question that only they can answer (`conversation_respond` with a `request_id` that begins with `person:`), which is refused without it (`PERSON_ONLY`).
- `"asks": true`: with every `own_tool_call` of an agent. When the tool asks what only the person can answer, the answer to the call streams `{"type": "own_tool_asks", "question": {"id": "pq-…", "entry": "…", "says": "…", "app": "…", "for_job": true}}`. The daemon there asks its person and sends one line back on the same channel: `{"person_question": "pq-…", "answer": "once"}`, or `job`, `no`, `timeout`, `withdrawn` or `nobody`. If the question no longer waits for an answer, because the person has chosen never to be asked, `{"type": "own_tool_asked", "person_question": "pq-…"}` withdraws it, and the call goes on. It passes on nothing that the agent sends after its call. The answer to a call that names an app also streams `{"type": "own_tool_uses", "app": "Safari"}`, for the chat's header there; the agent doesn't see that line. Neither does it see `{"type": "own_tool_window", "why": "…", "seconds": 60}`: the tool asks on its own computer's screen, and the chat there says so.

- `"signs": true`: with the `own_tool_call` of an agent in a chat. When the tool asks what a phone signs, the answer to the call streams `{"type": "own_tool_signs", "question": "…", "keys": ["…"]}`, and the daemon there sends back `{"phone_question": "<the question's id>", "said": {"yes": {"allow": "once", "key": "<key ID>", "signature": "…"}}}`, or `"said": "no"` or `"nobody"`. `{"type": "own_tool_signed", "phone_question": "…", "how": "window"}` says that the question is over: also `time`, `stopped`, `locked` or `gone`. The agent sees neither.

### MachineStats / SubscribeMachineStats

This machine's load, so an agent can choose where to run work (MESH-LOAD). Facts about the machine only, never a project: the answer has no project roots. Sampled on demand and cached for 2 s; nothing samples while nobody asks. Between mesh machines both are default reads like `health`: a peer needs no grant (`machine_stats`, `subscribe_machine_stats`), and `MeshPeerCall` routes either to a member. A device reads them through the View preset, which holds both; an admin signs v0.17's View, Control and Manage grants once as today's presets, on top of the newest policy (once it has heard from the other machines after it starts and has caught up with them), so a device granted one then gets them too.

**Request**: `{"type": "machine_stats"}`

**Response**:
```json
{
  "type": "machine_stats",
  "cpu_count": 10,
  "load_1m": 2.1,
  "mem_total_bytes": 34359738368,
  "mem_used_bytes": 20961034240,
  "disk_free_bytes": 212000000000,
  "disk_total_bytes": 994662584320,
  "agents_running": 3,
  "agents_resumable": 2,
  "agents_ending": 1,
  "heavy_builds_running": 0,
  "on_battery": false,
  "agent_clis": [{"name": "claude", "installed": true}, {"name": "codex", "installed": false}, {"name": "opencode", "installed": true}],
  "sampled_at": "2026-12-21T12:00:00Z"
}
```

- `load_1m` is the 1-minute load average in CPUs, so `load_1m / cpu_count` near 1 is busy. Windows has no load average: there it is the CPU busy fraction over about 200 ms times `cpu_count`.
- `mem_used_bytes` is total minus available (reclaimable caches count as free).
- `disk_*` are for the volume holding `~/.pu/worktrees`; both 0 when unreadable.
- `agents_resumable` and `agents_ending` say what restarting or updating the machine does to its running agents, and add up to `agents_running` (Home included): the first can be resumed afterwards (chats, and terminal agents with a session to go back to), the second end for good (plain terminals and every other agent). Both are absent from v0.19 and earlier, and while a registered project there can't be read, since its agents can't be told apart.
- `heavy_builds_running` is 1 while `scripts/heavy-build.sh` holds `~/.pu/heavy-build.lock` (or `PU_HEAVY_BUILD_LOCK`), else 0.
- `on_battery` is absent when the machine has no battery or it can't be told.
- `agent_clis` lists the built-in agents (`claude`, `codex`, `opencode`) and whether each is on the PATH agents launch with, then the other agents PurePoint knows that are installed there, such as `pi` and `gemini`. One is found by its program's name. Sign-in is not reported.

A sample is bounded (5 s) and only one runs at a time. One that fails, runs late or finds an earlier one still running answers `{"type": "error", "code": "MACHINE_STATS_UNAVAILABLE", ...}`, never zeros, so a machine that couldn't measure itself never looks idle.

**Request**: `{"type": "subscribe_machine_stats"}` streams a `machine_stats` frame at once and every 3 s after. A tick whose sample fails sends nothing; the last frame's `sampled_at` shows its age. Any request line, or a hang-up, ends the stream; a subscriber that stops reading is dropped after 10 s. A daemon that predates these answers `PARSE_ERROR`.

### Init

Add a project: create `.pu/manifest.json` if needed and register the root. This is the only request that registers a project.

**Request**: `{"type": "init", "project_root": "/path/to/project"}`

**Response**: `{"type": "init_result", "created": true}`

### RemoveProject

Forget a project on this daemon, for every client. Its files and `.pu/` are kept (suspending agents only updates the manifest), so a later `init` brings it back with its worktrees and agents. Live agents refuse the removal with `PROJECT_HAS_LIVE_AGENTS` unless `suspend_agents` is true (default false), which suspends them so they can be resumed once the project is added again. An unregistered root answers `removed: false`.

A mesh member needs `projects` on the machine, and `suspend` and `kill` as well to stop live agents. Without those two, `suspend_agents` removes only a project where none runs, and is refused (`not_granted`) otherwise. An unregistered root answers a member `PROJECT_NOT_REGISTERED`.

**Request**: `{"type": "remove_project", "project_root": "/path/to/project", "suspend_agents": true}`

**Response**: `{"type": "project_removed", "project_root": "/path/to/project", "removed": true, "suspended": ["ag-abc"], "killed": []}`

`killed` lists live sessions in the folder that the manifest did not record; they are stopped and cannot be resumed. A daemon loading its registry drops, in the background, registered folders that exist without a manifest; `subscribe_projects` sends its first list only after that.

### Shutdown

Gracefully shut down the daemon.

**Request**: `{"type": "shutdown"}`

**Response**: `{"type": "shutting_down"}`

### GetConfig

Read agent configuration for a project.

**Request**: `{"type": "get_config", "project_root": "/path"}`

**Response**:
```json
{
  "type": "config_report",
  "default_agent": "claude",
  "terminal_available": true,
  "agents": [
    {
      "id": "claude",
      "name": "claude",
      "command": "claude",
      "launch_args": null,
      "resolved_launch_args": ["--model", "opus"],
      "interactive": true,
      "project_launch_args": null,
      "machine_launch_args": "--model opus",
      "resolved_command": "claude --model opus",
      "inherited_command": "claude",
      "origin": "builtin"
    }
  ]
}
```

`launch_args` is the project value as a list (`null` when unset).
`project_launch_args` and `machine_launch_args` are the project and
machine-level values in their string form, omitted when unset.
`resolved_launch_args` is what spawn and resume
append (project, else machine, else none), and `resolved_command`
previews the command line. The three string
fields were added additively; older clients ignore them.
`project_command` is the project's `command` (omitted when unset),
`inherited_command` is the command used when the project leaves it unset
(machine-level, else built-in), and `origin` is where the agent is defined:
`builtin`, `machine` or `project`. These are additive too.

### UpdateAgentConfig

Set or clear the project command and launch args for an agent type, or remove
the agent from the project.

**Request**: `{"type": "update_agent_config", "project_root": "/path", "agent_name": "claude", "launch_args": "--model opus --append-system-prompt 'be terse'"}`

`launch_args` is a shell-style string or a list of strings; `null` clears the
project value so the machine-level args (or none) apply. An unbalanced quote is
rejected. The project config is written with the string form. Optional
`command` sets the project command (a blank string clears it; left out keeps
it) and `"remove": true` drops the agent's entry. `agent_name` may be any agent
type of lowercase letters, digits, `-` and `_`; a new one adds that agent.

**Response**: `config_report` for the updated config.

### GetGlobalAgentSettings / UpdateGlobalAgentSettings

Read or update the machine settings in `~/.pu/agent-settings.yaml`.

**Request**: `{"type": "update_global_agent_settings", "launch_args": {"claude": "--dangerously-skip-permissions"}}`

All fields are optional and omitted ones keep their stored value:
`agent_status_tracking` (bool), `agent_tools` (bool: whether chats get PurePoint's
tools), `launch_args` (agent type →
launch args string; a blank string removes that agent's entry), `commands`
(agent type → command; a blank string removes it, and a type that isn't built
in adds that agent) and `remove_agents` (agent types whose command and launch
args are removed). Invalid agent type names and unbalanced quotes are rejected
without saving.

A `codex_yolo` field sent by older clients is ignored; Codex full access is now
a launch arg (`--dangerously-bypass-approvals-and-sandbox`).

**Response**: `{"type": "global_agent_settings_report", "codex_yolo": false, "agent_status_tracking": true, "agent_tools": true, "launch_args": {"claude": "--dangerously-skip-permissions"}}`

`codex_yolo` is deprecated and always `false`. It is still sent so protocol-12
apps that require it can decode the report; clients should ignore it.
`launch_args` defaults to `{}`. A daemon that omits it predates protocol v11
and does not save machine-level launch args. The report also carries
`commands` (agent type → command); a daemon that omits it predates
machine-level commands.

**Protocol v11:** `update_agent_config.launch_args` takes a shell-style string
(v10 daemons accept only a list), `update_global_agent_settings` and
`global_agent_settings_report` carry machine-level `launch_args`, and each
`config_report` agent adds `project_launch_args`, `machine_launch_args` and
`resolved_command`. Clients that require an exact version match reject a v10
daemon; restart the daemon after updating.

## Agent lifecycle

### Spawn

Spawn a new agent, optionally in a new worktree.

**Request**:
```json
{
  "type": "spawn",
  "project_root": "/path",
  "prompt": "fix the bug",
  "agent": "claude",
  "name": "fix-auth",
  "base": "main",
  "root": false,
  "worktree": null,
  "command": null,
  "no_auto": false,
  "extra_args": null,
  "plan_mode": false,
  "trigger": null,
  "placement": {"workspace": "ws-ag-abc", "surface": 2},
  "role": "reviewer"
}
```

`role` (optional) limits what the agent may do ([roles](../guide/roles.md)); left out, it is `full`, or the starting agent's own. It is refused with `ROLE_REFUSED`, `ROLE_NOT_APPROVED` or `ROLE_INVALID`. `agent` (optional) is an agent type; left out or blank, the project's `defaultAgent` starts. `no_auto: true` launches the agent's bare command, ignoring project and machine-level launch args; `extra_args` still apply. `trigger` optionally names a trigger preset to add to the new chat. `placement` (optional) names the app tab the agent was spawned for; the daemon only records it on the agent's manifest entry and status report, so every app showing the project puts the agent in that tab rather than giving it a workspace of its own.

**Response**:
```json
{
  "type": "spawn_result",
  "worktree_id": "wt-abc12345",
  "agent_id": "ag-xyz98765",
  "status": {"streaming": null}
}
```

The `status` field is an `AgentStatus` enum, not a string. See Agent Status section for all variants.

### Status

Get workspace or single-agent status.

**Request**: `{"type": "status", "project_root": "/path"}` or `{"type": "status", "project_root": "/path", "agent_id": "ag-xyz"}`

**Response** (workspace):
```json
{
  "type": "status_report",
  "worktrees": [...],
  "agents": [...]
}
```

An agent's record here and in the inventory has `role` when it was started in one other than `full`.

### Kill

Kill one or more agents.

**Request**:
```json
{
  "type": "kill",
  "project_root": "/path",
  "target": {"type": "agent", "id": "ag-xyz"},
  "exclude": []
}
```

KillTarget variants: `{"agent": "..."}`, `{"worktree": "..."}`, `{"all": null}`, `{"all_worktrees": null}`

- `all` kills all agents including root project agents
- `all_worktrees` kills only worktree agents (excludes root)

**Response**:
```json
{
  "type": "kill_result",
  "killed": ["ag-xyz"],
  "exit_codes": {"ag-xyz": 0},
  "skipped": []
}
```

### Suspend

Suspend (bench) agents.

**Request**: `{"type": "suspend", "project_root": "/path", "target": {"type": "agent", "id": "ag-xyz"}}`

SuspendTarget variants: `{"type": "agent", "id": "..."}`, `{"type": "all"}`

**Response**: `{"type": "suspend_result", "suspended": ["ag-xyz"]}`

### Resume

Resume a suspended agent.

**Request**: `{"type": "resume", "project_root": "/path", "agent_id": "ag-xyz"}`

**Response**: `{"type": "resume_result", "agent_id": "ag-xyz", "status": "streaming"}`

### Rename

Rename an agent.

**Request**: `{"type": "rename", "project_root": "/path", "agent_id": "ag-xyz", "name": "new-name"}`

**Response**: `{"type": "rename_result", "agent_id": "ag-xyz", "name": "new-name"}`

### Diff

Get git diffs across worktrees.

**Request**: `{"type": "diff", "project_root": "/path", "worktree_id": null, "stat": false}`

**Response**: `{"type": "diff_result", "diffs": [...]}`

### Worktree changes

What one worktree holds that its base branch doesn't, uncommitted and untracked files included. With `file`, that file's patch too.

**Request**: `{"type": "worktree_changes", "project_root": "/path", "worktree_id": "wt-xyz", "file": "src/main.rs"}`

**Response**: `{"type": "worktree_changes", "changes": {"worktree_id": "wt-xyz", "branch": "pu/fix", "base_branch": "main", "files": [{"path": "src/main.rs", "added": 4, "removed": 1, "uncommitted": true}], "ignored": [".env.local"], "submodules": [{"path": "lib", "commits_only_here": 1, "uncommitted_files": 0}], "commits_only_here": 2, "state": "9f2c…", "patch": "…"}}`

`added` and `removed` are absent for a binary file and for untracked ones too large to count. `uncommitted` and `untracked` are absent when false. `commits_only_here` counts the commits no other local or remote branch has. `base_branch` is absent when it no longer resolves, and the changes are then since the last commit. `ignored` leaves out build output and copies of the project's own files. `state` changes whenever anything that would be lost with the worktree does. A mesh member needs `fs_read` as well for the patch of an untracked file.

### Host branch

A worktree's branch on the git host (`origin`), asked there and not taken from the last fetch.

**Request**: `{"type": "host_branch", "project_root": "/path", "worktree_id": "wt-xyz"}`

**Response**: `{"type": "host_branch", "branch": {"tip": "1f3c…", "commits_only_there": 2}}`

`tip` is absent when the host doesn't have the branch, or the project has no `origin`. `commits_only_there` counts the commits no other branch has, and is absent when some were never fetched here. A mesh member that may `delete_worktree` may ask this too.

### Pulse

Get a real-time workspace overview.

**Request**: `{"type": "pulse", "project_root": "/path"}`

**Response**: `{"type": "pulse_report", "worktrees": [...], "root_agents": [...]}`

## Chat agents

A client that can show chats sends `"prefer_chat": true` with `spawn`; the daemon opens a chat when the agent can be driven as one on that machine and a terminal otherwise. `"mode": "chat"` asks for a chat outright and fails with `SPAWN_FAILED` when the agent's program lacks the mode.

An agent spawned as a chat is driven by the daemon over the agent's structured protocol and has a conversation instead of a terminal. Model and behaviour: [product/conversation.md](../product/conversation.md). Types: `crates/pu-core/src/conversation/mod.rs`.

### ConversationGet

**Request**: `{"type": "conversation_get", "agent_id": "ag-xyz", "limit": 400}` (`limit` is optional)

**Response**: `{"type": "conversation", "snapshot": {...}}`

A snapshot holds `agent_id`, `revision`, `thread` (`driver`, `native_session_id`, `model`, `agent_version`), `capabilities`, the current or last `turn`, `items` and the pending `requests`. With `limit`, `items` holds only the newest that many and `omitted_items` counts the older ones.

A turn holds `id`, `status` (`running`, `completed`, `failed`, `interrupted`), `acknowledged` (false until the agent shows it took the message), and for a failed turn `error`, `failure` (`usage_limit`, `auth`, `other`) and `retry_at_ms` when the agent said when a limit resets. From protocol 17 a turn also carries `usage` when the agent reported what it used.

Protocol 17 adds, all optional so a protocol 16 snapshot still decodes:

- `session`: `title`, `commands` (`name`, `description`, `argument_hint`, `kind`: `command`, `skill` or `agent`), `models` and `current_model`, `modes` and `current_mode` (each option `id`, `label`, `description`), `usage` (`total` for the session so far and `last` for the latest call, each `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens`, `reasoning_tokens`; `context_used`, `context_window`, and `cost` `{amount, currency}` so far), `rate_limit` (`status`: `ok`, `warning`, `limited`; `utilization` 0–1; `resets_at_ms`), `mcp_servers` (`name`, `status`: `connected`, `failed`, `pending`, `disabled`, `needs_auth`, `other`) and `account` (`label`, `plan`). Changed by `{"type": "session_info", "session": {...}}`, which merges field by field: a field left out keeps its value.
- `queued`: messages (`id`, `text`, `state`: `held` while the daemon holds it, `handed_over` once the agent queued it itself) waiting for the running turn, changed by `{"type": "queued", "message": {...}}` (append, or replace by `id`) and `{"type": "unqueued", "id": "…"}`.
- `capabilities` gains `set_model`, `set_mode`, `attachments`, `steer`, `compact` and `cost`, false when absent.
- Every item may carry `parent_item_id` (the `subagent` item it ran under), `started_at_ms` and `ended_at_ms`. The daemon stamps the times on each `item` event it publishes: first sight, and when the status leaves `running` (or the turn ends and closes it).
- New item types `web_search` (`query`, `results` of `title` and `url`), `compaction` (`summary`) and `subagent` (`title`, `agent`). A `file_change` change may carry `hunks` (`old_start`, `old_lines`, `new_start`, `new_lines`, `lines`).

### ConversationSubscribe

**Request**: `{"type": "conversation_subscribe", "agent_id": "ag-xyz", "limit": 400}` (`limit` is optional and applies to each snapshot sent)

**Response**: `{"type": "conversation_subscribed", "snapshot": {...}}`, then one `{"type": "conversation_update", "agent_id": "ag-xyz", "revision": 12, "event": {...}}` per change. `revision` is the snapshot's revision after the event. A subscriber that falls behind is sent the full snapshot again, in batches when it is long ([Long replies](#long-replies)). When the agent is killed the stream ends with `{"type": "error", "code": "CONVERSATION_CLOSED"}`. Any later request on the connection ends the stream.

Events: `thread`, `turn_started`, `turn_acknowledged`, `turn_ended` (`status`, and `error`, `failure`, `retry_at_ms` when it failed), `capabilities`, `item` (insert or replace by `id`), `text_delta` (append to an item's text or output) and `request` (insert or replace; one that is no longer `pending` is removed).

### ConversationPoll

For a client with no stream. Asks for what changed after the revision it holds.

**Request**: `{"type": "conversation_poll", "agent_id": "ag-xyz", "after_revision": 12, "limit": 400}` (`limit` is optional)

**Response**: `{"type": "conversation_updates", "agent_id": "ag-xyz", "revision": 15, "events": [...]}`. Apply the events in order and take `revision` as the new one; `events` is empty when nothing changed. When the daemon no longer holds changes that far back (it keeps the last 2048), or the revision is not one it issued, the response is `{"type": "conversation", "snapshot": {...}}` instead.

### ConversationSend

**Request**: `{"type": "conversation_send", "agent_id": "ag-xyz", "text": "fix the test"}`

**Response**: `{"type": "conversation_sent", "agent_id": "ag-xyz", "turn_id": "turn-…"}`

`conversation_send`, `conversation_submit` and `conversation_submit_steered` accept an optional `expected_session_id` from the composer snapshot. An empty string binds the submission to a snapshot without a native ID. A stale binding returns an error before queue admission. A successful session switch replaces the transcript and establishes a new snapshot window.

Managed slash controls use the same submission routes. `/new` opens a fresh native session. `/resume <exact ID>` reopens a specific session. Bare `/resume` emits a question with the ID of the picker request and a `session` field. Answer with `conversation_respond` and the selected option label or `Cancel` in `decision.answers.session`. `/goal` reads the provider's objective or applies the provider-supported action supplied after the command. Goal state appears in the snapshot and session info updates as `goal.current`.

Starts the agent's process if it is not running. A message sent during a turn is queued and runs as its own turn.

### ConversationInterrupt

**Request**: `{"type": "conversation_interrupt", "agent_id": "ag-xyz"}`

**Response**: `{"type": "ok"}`, or `INVALID_STATE` when no turn is running.

The stop is passed to the agent once it has taken the turn's message. If the turn has not ended ten seconds later, the daemon stops the agent's process and ends the turn as `interrupted`; the next message reopens the session.

### ConversationRespond

**Request**: `{"type": "conversation_respond", "agent_id": "ag-xyz", "request_id": "…", "decision": {"option_id": "allow"}}`

For a question: `"decision": {"answers": {"q0": ["Blue"]}}`. `decision.text` carries free text, such as the reason for a denial.

**Response**: `{"type": "ok"}`, or `NOT_FOUND` when that request is not pending.

### AgentHealth

**Request**: `{"type": "agent_health", "project_root": "/path"}`

**Response**: `{"type": "agent_health_report", "agents": [{"agent": "claude", "installed": true, "version": "2.1.333", "signed_in": true, "chat": "supported"}, ...]}`

One entry per configured agent. `signed_in` is absent when the agent has no quick way to tell. `chat` is `supported`, `unsupported` (the installed program lacks the mode), `unknown` (a driver is configured but was not checked) or `none` (no chat driver). `tested_version` is present when the installed program is older than the one chats were tested with. The daemon runs only `--version`, `--help` and the agent's own sign-in status command, each with a five-second limit, and caches the result for five minutes.

## Shell Spawning

### SpawnShell

Spawn an interactive shell in a directory (used by desktop app for terminal panes).

**Request**: `{"type": "spawn_shell", "cwd": "/path/to/directory"}`

**Response**:
```json
{
  "type": "spawn_result",
  "worktree_id": null,
  "agent_id": "ag-xyz98765",
  "status": {"streaming": null}
}
```

## PTY I/O

### Logs

Read the last N bytes of an agent's PTY output.

**Request**: `{"type": "logs", "agent_id": "ag-xyz", "tail": 500}`

**Response**: `{"type": "logs_result", "agent_id": "ag-xyz", "data": "hex-encoded-bytes"}`

### Attach

Enter streaming mode for an agent's terminal.

**Request**: `{"type": "attach", "agent_id": "ag-xyz"}`

**Response**: `{"type": "attach_ready", "buffered_bytes": 4096}`

After `attach_ready`, the server streams `Output` messages:
```json
{"type": "output", "agent_id": "ag-xyz", "data": "hex-encoded-bytes"}
```

The client can send `Input` and `Resize` messages on the same connection.

### Input

Send input to an agent's PTY.

**Request**: `{"type": "input", "agent_id": "ag-xyz", "data": "hex-encoded-bytes", "submit": true}`

**Response**: `{"type": "ok"}`

A chat agent has no PTY. With `submit: true` the text is submitted as a message (the same as `conversation_send`); without it the reply is `NOT_A_TERMINAL`.

### Resize

Resize an agent's PTY.

**Request**: `{"type": "resize", "agent_id": "ag-xyz", "cols": 120, "rows": 40}`

**Response**: `{"type": "ok"}`

## Subscriptions

### SubscribeWorkspace

Receive workspace commands for a project and answer them. Only the PurePoint apps subscribe.

**Request**: `{"type": "subscribe_workspace", "project_root": "/path"}`

**Response**: `{"type": "workspace_subscribed"}`

Then streams: `{"type": "workspace_event", "project_root": "/path", "request_id": "w7", "caller": "ag-a", "workspace": "ws-1", "command": {...}}` (`caller` and `workspace` are left out when unset).

The app answers each event on the same connection with `{"type": "answer_workspace", "project_root": "/path", "request_id": "w7", "answer": {...}}`. The daemon writes nothing back for an answer. Any other request line ends the stream.

### SubscribeStatus

Subscribe to workspace status changes.

**Request**: `{"type": "subscribe_status", "project_root": "/path"}`

**Response**: `{"type": "status_subscribed"}`

Then streams: `{"type": "status_event", "worktrees": [...], "agents": [...]}`

The first event is the status as of subscribing, then one follows each state change. The daemon builds each event once per project and sends the same bytes to every subscriber. The first change after a quiet spell is sent at once; further changes within 50ms of a build are folded into one more event. Status events carry `prompt: null` for every agent (root and worktree): use `status` for the prompt.

### SubscribeProjects

Follow the registered projects. The full list of roots, in registry order, is sent once on subscribing and again after every `init` that adds a project, every removal and every `reorder_projects` that changes the order, so every client shows the same projects without polling. Any request line ends the stream.

**Request**: `{"type": "subscribe_projects"}`

**Response**: `{"type": "projects_subscribed"}`

Then streams: `{"type": "projects_changed", "projects": ["/path/a", "/path/b"]}`

## Workspace commands

**Request**: `{"type": "workspace", "project_root": "/path", "caller": "ag-a"?, "workspace": "ws-1"?, "command": {"action": ..., ...}}`

**Response**: `{"type": "workspace_result", "answer": {...}}`

The daemon does not model the layout; the app owns it (`.pu/workspaces.json`). The daemon gives the command a request id, sends it as `workspace_event` to one `subscribe_workspace` stream of the project (the one subscribed longest, so the layout changes once), and returns that app's `answer_workspace`. If that app's stream ends first, its unread commands go to the next app. With no app subscribed it returns `{"type": "error", "code": "NO_APP"}`; with 64 commands already waiting for the app, `APP_BUSY`; with no answer within 5 s, `NO_ANSWER` (the command may still have been applied).

The command acts on `workspace` when given, else on the workspace holding `caller`'s chat, else on the one on screen. `caller` is the agent sending it (the CLI sends `PU_AGENT_ID`). Pane and tab ids are unique within a workspace and stable across saves.

| `action` | Fields | Description |
|---|---|---|
| `snapshot` | `all`? | Change nothing; with `all`, also list the other workspaces |
| `split_pane` | `pane`?, `side` (`right` default, or `below`) | Split a pane; the new pane is empty |
| `close_pane` | `pane` | Close a pane and its tabs |
| `focus_pane` | `pane`?, `direction`? (`left`, `right`, `up`, `down`) | Focus a pane, or the focused pane's neighbour |
| `open_tab` | `pane`?, `new_pane`?, `agent_id`? | Open a tab showing `agent_id` (empty without) in `pane`, or in a new pane split off it on side `new_pane` |
| `select_tab` | `tab` | Make a tab the one its pane shows |
| `move_tab` | `tab`, `to_pane`?, `index`?, `new_pane`? | Move a tab to `to_pane` at 1-based `index` (default: last), or into a new pane beside its own |
| `close_tab` | `tab` | Close a tab; the agent it shows keeps running |
| `show_page` | `browser_tab` | Put a browser page on screen beside the caller (see below) |
| `show_sim` | `sim_id` | Put a simulator on screen beside the caller, by the same rule |

`?` marks optional fields. A missing `pane` means the pane showing the caller's chat, or the focused pane when there is no caller.

`show_page` places the page by one rule. If it is already shown, it is brought forward. Otherwise it goes in a tab of a pane that already shows the caller's pages. Failing that, a new pane opens to the right of the caller's chat when there is room. When there is no room, it becomes a tab beside the chat, left unselected if selecting it would hide the chat.

Only `focus_pane` moves the person's focus or changes the workspace on screen. Splits made by commands (`split_pane`, and `open_tab`/`move_tab` with `new_pane`) are refused when the workspace already has three panes, or when a pane would be narrower than 480pt (right) or shorter than 240pt (below).

The answer:

| Field | Description |
|---|---|
| `outcome` | `applied`, `unchanged` (nothing needed to change), `refused` (with the reason), `not_found` (a named workspace, pane, tab or agent does not exist) |
| `message` | One plain sentence, e.g. `"Opened the page as t3 in a new pane p2 to the right of your chat."` |
| `snapshot`? | The workspace after the command: `id`, `name`, `on_screen`, `person_in`? (the name of the workspace on screen when it is another), and `panes` in reading order. Each pane has `id`, `x`, `y`, `width`, `height` (fractions 0–1), `focused` and `tabs`. Each tab has `id`, `shown`, `content` (`agent`, `page`, `file`, `empty`), `title`, and optionally `agent_id`, `url`, `path`, `opened_by` (the agent that opened it) and `opened_at_ms` |
| `others` | For `snapshot` with `all`: every other workspace as `{id, name, on_screen, panes, tabs}` |

## Browser

The daemon runs one headless Chromium for all its projects (`docs/product/browser.md`), started on first use. They share its logins, but each tab belongs to one project: a request sees and acts on the tabs of its `project_root` only, and another project's `tab_id` answers `BROWSER_TAB_NOT_FOUND`, as an unknown one does. Ops are `{"type": "browser", "project_root": "/path", "op": {"action": ..., ...}}`. Every op except `open` and `list` takes an optional `tab_id`; without one it acts on the project's most recently opened or used tab.

| `action` | Fields | Response |
|---|---|---|
| `open` | `url`?, `opener`? | `browser_tab` (starts the browser; waits up to 15 s for the page). `opener` is the agent opening it, recorded on the tab. When that agent already has a tab open at `url`, that tab is reloaded (unless a person is driving it) and returned with `"reused": true` instead of opening another. Without `opener` a new tab always opens. If the reply cannot be written (the client left, or stopped reading for 20 s), a new tab is closed again (a reused one stays). This is best effort: a reply written but never read leaves the tab open |
| `list` | | `browser_tabs` (never starts the browser) |
| `close` | | `ok` (the last tab of any project stops the browser) |
| `sign_in` | `url`?, `done`? | `browser_tab`: the tab shown in the sign-in window. Closes the headless browser and opens a visible window on the same profile. With `tab_id` that tab moves into the window and comes back on the page the window left it on; without `url` it opens the tab's `sign_in_needed.url`, else its page. While a window is open, a new `url` opens as another tab in it. With `done`, closes the window → `ok`; only the project that started it may. If the window's browser does not exit, or the headless one does not start again, the answer is an error that says so (`BROWSER_LAUNCH_FAILED`, or why the launch failed) and every project's tabs are closed. When the window closes, every project's tabs come back in the headless browser with the same ids. Only for clients on the daemon's own socket, which includes anyone with a shell on the machine as that user (also over SSH): a peer or device gets `not_granted` |
| `navigate` | `url` | `browser_tab` after the page loads (bare hosts get `http://` if local, else `https://`) |
| `history` | `direction`: `back`/`forward`/`reload` | `browser_tab` |
| `snapshot` | | `browser_snapshot` `{tab, tree}`: an indented accessibility outline; interactive elements carry `[ref=eN]` |
| `click` | `ref` | `ok` |
| `type` | `ref`?, `text`, `submit`? | `ok`; replaces the element's contents (or types into the focused element) |
| `press` | `key` (DOM name or chord: `Enter`, `Shift+Tab`, `Control+a`) | `ok` |
| `scroll` | `dx`?, `dy` | `ok` |
| `screenshot` | `path`? (absolute), `full_page`? | `browser_screenshot` `{tab_id, path}` (PNG on the daemon's machine) |
| `picture` | `full_page`? | `pictures` `{of, pictures: [{mime_type, data, width, height}], goes_on}`: for a model, in the answer itself (base64), scaled to at most 1568 pixels. A long page comes in up to 4 pieces; `goes_on` when there is more below |
| `console` | `clear`? | `browser_console` `{tab_id, entries: [{level, text, timestamp_ms}]}` |
| `eval` | `expression` | `browser_eval_result` `{tab_id, value}` (promises awaited) |
| `wait` | `text`?, `timeout_ms`? | `browser_tab`, or `BROWSER_TIMEOUT` |
| `control` | `driver`: `agent`/`human` | `browser_tab` |
| `input` | `event` | `ok` (viewer input, see below) |
| `resize` | `width`, `height`, `scale`? | `ok` (CSS viewport and device scale) |
| `frame_ack` | `seq` | attach streams only |

A tab is `{tab_id, url, title, loading, driver, can_go_back, can_go_forward, width, height, opener?, sign_in?, sign_in_owner?, sign_in_needed?}`. `tab_id` is the daemon's own and outlives a browser restart for a sign-in. `sign_in` is true while a sign-in window is open on the machine (the tab is in it, or waits), and `sign_in_owner` when this tab's project started it. `sign_in_needed` `{site, reason: passkey|google, url}` means the page can only be signed in to in that window, starting at `url`: it asked for a passkey, or it is a Google sign-in page. It is cleared when the tab navigates to another origin. Input events are tagged by `kind`: `mouse` `{action: down|up|move, x, y, button?: none|left|middle|right, click_count?, modifiers?}`, `wheel` `{x, y, dx, dy, modifiers?}`, `key` `{action: down|up, key, code?, text?, modifiers?}` and `text` `{text}`. Coordinates are CSS pixels; modifier bits are Alt=1, Ctrl=2, Meta=4, Shift=8.

Errors: `BROWSER_NOT_FOUND` (no Chrome, Chromium, Edge or Brave found. Set `PU_BROWSER` to override discovery), `BROWSER_LAUNCH_FAILED`, `BROWSER_UNSUPPORTED` (older daemons without browser support), `BROWSER_NO_TAB`, `BROWSER_TAB_NOT_FOUND`, `BROWSER_REF_NOT_FOUND`, `BROWSER_NOT_VISIBLE`, `BROWSER_HUMAN_DRIVING` (a person drives the tab), `BROWSER_NAVIGATION_FAILED`, `BROWSER_EVAL_FAILED`, `BROWSER_TIMEOUT`, `BROWSER_INVALID_PATH`, `BROWSER_CLOSED`, `BROWSER_NO_VIEWER` (a `control` to `human` with no pane watching the tab), `BROWSER_PROFILE_IN_USE` (another daemon or browser owns the machine browser's profile, or an old profile it is to take over), `BROWSER_SIGNING_IN` (a person is signing in on this machine; every project's agents, and panes on other machines and devices, wait and retry; a tab asked to `close` closes when the sign-in ends, unless used since), `BROWSER_NO_WINDOW` (this machine cannot show a sign-in window), `BROWSER_SIGN_IN_NOT_KEPT` (a sign-in ended and the tabs are back, or its window opened, but some cookies were lost, or a browser had to be killed because it did not close in time, so a site may ask to sign in again), `BROWSER_SHUTTING_DOWN`, `BROWSER_ERROR`; on attach streams also `BROWSER_OTHER_TAB`, `BROWSER_NOT_ON_STREAM` and `BROWSER_BUSY`.

### BrowserAttach

Watch and drive a tab, as a browser pane does.

**Request**: `{"type": "browser_attach", "project_root": "/path", "tab_id": "…"}` (`tab_id` optional)

**Response**: `{"type": "browser_attached", "tab": {...}}`, then the stream:
- `{"type": "browser_frame", "tab_id", "seq", "data", "width", "height"}`: a base64 JPEG of the page at the viewer's pixel density; `width`/`height` are the CSS viewport it shows. Ack each drawn frame with a `frame_ack` op. At most two frames are sent un-acknowledged; newer frames replace undrawn ones.
- `{"type": "browser_tab_state", "tab": {...}}` whenever the URL, title, loading state, history, driver or viewport changes.
- `{"type": "browser_tab_closed", "tab_id"}`, after which the connection returns to request mode.

The client sends `browser` requests on the same connection. They act as the person at the pane (never refused for `BROWSER_HUMAN_DRIVING`) and only on the attached tab: an op naming another tab is refused with `BROWSER_OTHER_TAB`, and `open` with `BROWSER_NOT_ON_STREAM`. `input`, `resize` and `frame_ack` are answered only on error, and only the newest waiting `resize` is applied; other ops run alongside the stream and their responses arrive between frames, at most 8 outstanding (running or waiting to be written) before further ones are refused with `BROWSER_BUSY`. Any line that is not a `browser` request ends the stream. Ops sent anywhere but an attach stream act as an agent.

## Simulator

A phone simulator on the daemon's machine (`docs/product/simulator.md`). It belongs to the machine; one agent at a time has it. Since protocol 27.

**Request**: `{"type": "sim", "project_root": "/path", "caller": {...}?, "op": {"action": "...", ...}}`. `caller` is the agent asking; without it the person is. Every op but `list` and `open` takes an optional `sim_id`: without it an agent means the one it has. Ops marked * act, and are refused to agents while a person drives.

| Action | Fields | Response |
|--------|--------|----------|
| `list` | | `sim_list` `{sims, support: [{platform, available, reason?}]}`. Starts nothing |
| `open` | `sim`? (name or id), `platform`?, `wait`? (default true) | `sim` once it is on; with `wait: false` at once |
| `close` | | `ok`: ends the claim, and the simulator stays on |
| `shutdown` | | `sim`. An agent may turn off only a boot PurePoint started |
| `snapshot` | | `sim_snapshot` `{sim, tree}`: an outline with `[ref=eN]` |
| `tap` * | `target`, `hold_ms`? | `ok`. A target is `{by: "ref", ref}`, `{by: "label", label}` or `{by: "point", x, y}` |
| `type` * | `target`?, `text`, `submit`? | `ok`. Replaces the target's text; without one, types into the focused field |
| `swipe` * | `from`, `to`, `duration_ms`? | `ok` |
| `scroll` * | `direction`, `amount`? (0–1, default 0.6) | `ok` |
| `press` * | `key` (`Enter`, `Backspace`, `a`) | `ok` |
| `button` * | `button`: `home`/`back`/`app_switcher`/`lock`/`volume_up`/`volume_down`/`shake` | `ok`. `sim.buttons` lists the ones it has |
| `rotate` * | `orientation`?, `left`? (default false) | `sim`. Without `orientation`, a quarter turn clockwise, or with `left` counterclockwise; the engine picks the next orientation (an iPhone skips upside down). With `orientation`, `left` is ignored |
| `appearance` * | `appearance`: `light`/`dark` | `sim` |
| `location` * | `at`?: `{latitude, longitude}` | `ok`. Without `at`, clears it |
| `text_size` * | `size`: `small`/`default`/`large`/`extra_large`/`accessibility` | `ok` |
| `permission` * | `app`, `permission`: `camera`/`microphone`/`photos`/`contacts`/`calendar`/`location`/`notifications`, `decision`: `grant`/`revoke`/`reset` | `ok` |
| `push` * | `app`, `payload` (JSON text) | `ok`. iOS only |
| `pick` | `x`, `y` (0–1, as a pane's input) | `sim_picked` `{element: {kind, label?, value?, identifier?, enabled, x, y, width, height}, path}`: the smallest element there, its rectangle in fractions of the upright screen, and a PNG of it with a margin |
| `screenshot` | `path`? | `sim_screenshot` `{sim_id, path}` |
| `picture` | | `pictures` `{of, pictures}`, as a tab's |
| `record` | `on`, `path`? | `sim` when it starts, `sim_recording` `{sim_id, path}` when it stops |
| `install` * | `path` | `sim_apps` with the app, or with an empty list when it is installed but cannot be named |
| `apps` | | `sim_apps` `{sim_id, apps: [{app_id, name}]}` |
| `launch` * | `app_id`, `relaunch`? | `ok` |
| `terminate` * | `app_id` | `ok` |
| `open_url` * | `url` | `ok` |
| `logs` | `app_id`?, `lines`? (default 200, at most 2000) | `sim_logs` `{sim_id, app_id?, lines}` |
| `wait` | `text`, `gone`? (default false), `timeout_ms`? | `ok` once the text shows, or with `gone` once it no longer does; or `SIM_TIMEOUT` |
| `control` | `driver`: `agent`/`human` | `sim` |
| `input`, `resize`, `frame_ack` | see below | attach streams only |

Agents' positions are points of the upright screen (`sim.screen`); those of a pane and of `pick` are fractions of it, 0 to 1.

Errors:

| Code | Meaning |
|------|---------|
| `SIM_UNAVAILABLE` | This machine cannot run that kind of simulator, or cannot list them right now; the message says why. Not a sign that the one named is gone |
| `SIM_INSTALL_FAILED` | The iOS engines could not be downloaded or checked |
| `SIM_NOT_FOUND` | No such simulator, or none this asker may know of; also: nothing on the screen has that label, or nothing is at that point |
| `SIM_AMBIGUOUS` | Several simulators, or several things on the screen, are called that |
| `SIM_NOT_OPEN` | The caller has no simulator, and named none |
| `SIM_NOT_READY` | It is off, starting or reconnecting |
| `SIM_IN_USE` | Another agent has it; another machine's member is not told which agent or project |
| `SIM_HUMAN_DRIVING` | A person drives; wait, or read only |
| `SIM_NOT_YOURS` | An agent may not turn off what the person turned on |
| `SIM_NOT_YOUR_AGENT` | Another machine's member named an agent outside its project |
| `SIM_NO_VIEWER` | `control` to `human` while no pane shows it |
| `SIM_STALE_REF` | The ref is from an older snapshot, or its element is gone |
| `SIM_OFF_SCREEN` | That position is outside the screen; scroll first |
| `SIM_UNSUPPORTED` | This kind of simulator cannot do that; the message says what and why |
| `SIM_NO_BUTTON`, `SIM_NO_KEY` | It has no such button; no key is called that |
| `SIM_NO_APP`, `SIM_BAD_APP` | The app is not installed; the file or name is not an app's |
| `SIM_BAD_URL` | Not an address, or nothing on the phone opens it |
| `SIM_BAD_PATH`, `SIM_FILE_EXISTS` | The path may not be used; a file is there already |
| `SIM_RECORDING`, `SIM_NOT_RECORDING` | It is recording already; it is not |
| `SIM_TIMEOUT` | It took too long, or the text did not appear or did not go |
| `SIM_FAILED` | A tool failed; the message says how |
| `SIM_TURNED_OFF` | Only in `sim.problem`: it was turned off elsewhere |
| `SIM_OTHER`, `SIM_BUSY` | Attach streams: the op names another simulator; too many are waiting |

### SimAttach

Watch and drive a simulator, as a pane does.

**Request**: `{"type": "sim_attach", "project_root": "/path", "sim_id": "…"}`

**Response**: `{"type": "sim_attached", "sim": {...}}`, then the stream:
- `{"type": "sim_frame", "sim_id", "seq", "data", "width", "height", "rotation"}`: a base64 JPEG. Turn it `rotation` degrees clockwise to show it upright. Ack each drawn frame with a `frame_ack` op; at most two are sent un-acknowledged, and newer frames replace undrawn ones.
- `{"type": "sim_state", "sim": {...}}` first of all, then whenever anything in it changes: power, progress, problem, driver, claim, orientation.
- `{"type": "sim_closed", "sim_id", "reason", "message"}` when it was deleted (`removed`) or another project's agent took it (`in_use`). Turning it off does not end the stream.

The client sends `sim` requests on the same connection, for this simulator only. `input` carries an `event`: `touch` `{phase, x, y, x2?, y2?}`, `scroll` `{x, y, dx, dy}`, `key` `{action, code}` (a DOM `KeyboardEvent.code`), `text` or `button`. It takes control from an agent. `text` that does not arrive, and a `lock` or `shake` that fails, are answered later with an error (mostly `SIM_FAILED`), on the stream that sent them. `resize` `{width, height}` is the size the pane draws at, in pixels.

## Worktree management

### CreateWorktree

**Request**: `{"type": "create_worktree", "project_root": "/path", "name": "feature", "base": "main"}`

**Response**: `{"type": "create_worktree_result", "worktree_id": "wt-abc12345"}`

`env_files_not_copied` here and in `spawn_result` names the project's `envFiles` a new worktree did not get, for one because the repository tracks them as a link or has one there, or their folder is a link out of the worktree. Left out when there are none.

### NestedWorktree

**Request**:
`{"type": "nested_worktree", "project_root": "/path", "parent_worktree_id": "wt-parent", "request": {"type": "create_worktree", "project_root": "/path", "name": "feature-part1"}}`

The child starts at the parent checkout's verified branch. The inner request
can also be a `spawn` that creates a new worktree. Requests that join an
existing worktree, launch a root agent, or change project scope are rejected.
The response is the corresponding `create_worktree_result` or `spawn_result`.
An older daemon rejects the distinct operation. Clients keep the requested
scope on failure and retry.

### DeleteWorktree and DeleteWorktreeLocal

- `{"type": "delete_worktree", "project_root": "/path", "worktree_id": "wt-abc12345"}` removes the worktree and attempts to delete its branch from `origin`. It takes `agreed` as below, and then deletes the branch on `origin` only with `host_branch` in it, the `tip` that `host_branch` gave, and only while it is still at that commit. A daemon from before `host_branch` ignores `agreed` here, so ask for that first.
- `{"type": "delete_worktree_local", "project_root": "/path", "worktree_id": "wt-abc12345"}` uses the same local cleanup without contacting the Git remote. With `"agreed": {"state": "9f2c…", "agents": ["ag-1"]}`, from `worktree_changes` and the worktree's agents, it is refused with `WORKTREE_CHANGED` when anything else would be lost by now; leave out `state` for one whose folder is gone. An older daemon rejects the new type with `PARSE_ERROR`. Clients must keep the selected scope on refusal, transport failure and retry.

A registered parent with children cannot be removed with either operation.

**Response**:
```json
{
  "type": "delete_worktree_result",
  "worktree_id": "wt-abc12345",
  "killed_agents": ["ag-xyz"],
  "branch_deleted": true,
  "remote_deleted": false,
  "directory_removed": true
}
```

Local-only success always reports `remote_deleted: false`. Failure to remove the directory reports `directory_removed: false` and an `error` message. The daemon keeps the failed worktree in the manifest for retry. If the directory was removed and the manifest update fails, the result has `directory_removed: true`, both branch flags false, and an `error` that asks the user to resolve the manifest error and retry the same removal option. Branch cleanup runs after the manifest update.

## Template CRUD

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `list_templates` | `template_list` | `project_root` |
| Get | `get_template` | `template_detail` | `project_root`, `name` |
| Save | `save_template` | `ok` | `project_root`, `name`, `description`, `agent`, `body`, `scope`, `command` (optional) |
| Delete | `delete_template` | `ok` | `project_root`, `name`, `scope` |

## Agent def CRUD

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `list_agent_defs` | `agent_def_list` | `project_root` |
| Get | `get_agent_def` | `agent_def_detail` | `project_root`, `name` |
| Save | `save_agent_def` | `ok` | `project_root`, `name`, `agent_type`, `template`, `inline_prompt`, `tags`, `scope`, `available_in_command_dialog`, `icon`, `command` |
| Delete | `delete_agent_def` | `ok` | `project_root`, `name`, `scope` |

## Swarm def CRUD + execution

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `list_swarm_defs` | `swarm_def_list` | `project_root` |
| Get | `get_swarm_def` | `swarm_def_detail` | `project_root`, `name` |
| Save | `save_swarm_def` | `ok` | `project_root`, `name`, `worktree_count`, `worktree_template`, `roster`, `include_terminal`, `scope` |
| Delete | `delete_swarm_def` | `ok` | `project_root`, `name`, `scope` |
| Run | `run_swarm` | `run_swarm_result` or `run_swarm_partial` | `project_root`, `swarm_name`, `vars` |

`run_swarm` responds with `run_swarm_result` (all agents spawned) or `run_swarm_partial` (some agents spawned, includes `error_code` and `error_message`).

## Triggers

Requests about one chat's triggers. Each also takes `project_root` and `agent_id`, and answers `agent_triggers`.

| Operation | Request type | Key fields |
|---|---|---|
| List | `agent_triggers_get` | |
| Add | `agent_trigger_add` | `triggers` (drafts) |
| Add a preset's | `agent_trigger_add_preset` | `name` |
| Change | `agent_trigger_update` | `trigger_id`, `trigger` (a draft) |
| Switch | `agent_trigger_set` | `trigger_id`, `state` (`on`, `off` or `resume`) |
| Remove | `agent_trigger_remove` | `trigger_id` |
| Report on a loop | `agent_trigger_report` | `trigger_id?` (default: the running one), `report` (`done` or `stuck`), `reason?` |
| Stop offering pull request events | `agent_pr_offer_dismiss` | |
| Follow a chat's pull request: failed checks, reviews and conflicts each get a trigger that is on, and the offer closes | `agent_pr_subscribe` | |

`agent_triggers` is `{agent_id, revision, pull_request, offer_pr_events, triggers}`, in the order they run. `pull_request` is `null` and `offer_pr_events` is `false` until there are pull request events. A trigger is:

```json
{
  "id": "tr-1a2b3c4d",
  "spec": {
    "event": "turn_finished",
    "action": {"kind": "run", "command": "cargo test", "timeout_secs": 900, "on_fail": {"text": "Fix the tests.", "prompt": "fix"}},
    "repeat": "until_passes",
    "limit": 5
  },
  "enabled": true,
  "round": 2,
  "last": {"at_ms": 1766500000000, "outcome": "failed"}
}
```

- `event`: `turn_finished`, `checks_failed`, `checks_passed`, `review`, `conflict`, `closed`.
- `action`: `{kind: "send", message}` or `{kind: "run", command, expect_exit?, timeout_secs?, on_fail?}`.
- `repeat`: `once`, `every`, `until_passes`, `until_done`.
- `outcome`: `sent`, `passed`, `failed`, `done`.
- `paused`: `{reason, detail?, at_ms}`, left out when it isn't paused. The reasons are in [triggers.md](../product/triggers.md#pauses).

A **draft** is a `spec` whose messages are `{text, prompt?}`, or `{prompt, variables?}` for the daemon to copy from a saved prompt.

Errors: `INVALID_TRIGGER` (settings that don't go together, or a message that starts with `/new`, `/clear` or `/resume`), `EVENT_UNAVAILABLE` (an event that doesn't happen yet), `NOT_FOUND`, `INVALID_STATE` (a report with no loop running, or `done` for an `until_passes` loop).

`status` reports each chat's `triggers`, and a worktree's agents their `triggerSummary`: `{on, paused, revision, offer_pr_events}`. Fetch the list when `revision` changes.

### Trigger presets

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `list_trigger_presets` | `trigger_presets` | `project_root` |
| Get | `get_trigger_preset` | `trigger_preset` | `project_root`, `name` |
| Save | `save_trigger_preset` | `ok` | `project_root`, `name`, `description`, `triggers` (drafts), `scope` |
| Delete | `delete_trigger_preset` | `ok` | `project_root`, `name`, `scope` |

A preset is `{name, description, scope, triggers, error}`. One whose file can't be used has no triggers and says why in `error`.

## Commit checks

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `commit_checks_get` | `commit_checks` | `project_root` |
| Turn on or off | `commit_check_set` | `commit_checks` | `project_root`, `phase`, `command`, `enabled` |
| Run by hand | `evaluate_gate` | `gate_result` | `event` (`pre-commit` or `pre-push`), `project_root`, `worktree_path` |
| Run for a Git hook | `evaluate_hook_gate` | `gate_result` | `project_root`, `worktree_path`, `git_dir`, `input` |

`commit_checks` is `{hooks, checks}`. `hooks` is `installed`, `custom_hooks_path` or `not_installed`, which is normal while no check is on. A check is `{phase, command, timeout_secs, enabled, error?}` with `phase` `before_commit` or `before_push`. `error` says why the check can't run, and its `command` is empty when the config names none. Turning on a check that is missing or invalid answers `INVALID_ARGUMENT`. Each check runs for at most its `timeout_secs`; there is no limit for all of them together.

## Daemon lifecycle

- **Auto-start**: CLI calls `ensure_daemon()`, finds binary, spawns detached, polls health with exponential backoff (up to 3s)
- **Single instance**: before touching the socket, every daemon takes an exclusive lock on `daemon.sock.lock` beside it (`flock` on Unix, `fs4` on Windows); if another live daemon holds it, the new one logs "already running" and exits 0
- **PID file**: written to `~/.pu/daemon.sock.pid` in both modes; on exit the PID file and socket are removed only if the PID file still names this daemon
- **Managed mode**: `--managed` flag (for the macOS and Windows apps); exits when parent process dies (on Windows with `--parent-pid <pid>`, by waiting on that process handle)
- **Connection limit**: at most 1024 concurrent connections; further connections get one `BUSY` error line and are closed
- **Signals**: SIGTERM and SIGINT trigger graceful shutdown (Unix); console Ctrl-C, Ctrl-Break, close and shutdown events on Windows

Conversation reads (protocol 8): `Read { project_root, agent_id, limit, since?, session_id? }` returns `ReadResult` with runtime, exact session ID, source kind, normalized records, cursor and completeness indicators. See [Agent Conversation Reads](../product/agent-read.md). Resume uses exact recorded native identity; legacy unbound workers require `pu read AGENT --session ID`. No newest-session selection.
