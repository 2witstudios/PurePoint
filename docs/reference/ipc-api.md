# IPC API Reference

The PurePoint daemon communicates with clients (CLI, macOS app, Windows app) via NDJSON over a Unix domain socket on Unix, or a private named pipe on Windows. The protocol is identical on both.

## Transport

| Property | Value |
|---|---|
| Socket path | `~/.pu/daemon.sock` (Unix: mode 0600; the daemon keeps `~/.pu` at 0700) |
| Windows endpoint | `\\.\pipe\purepoint-<hash16>-daemon`, where `<hash16>` is the first 8 bytes of SHA-256 of the normalized socket path. The socket path is not created but still names the `.pid`, `.lock` and `.projects.json` siblings. Protected owner-only DACL, remote clients rejected ([windows-app.md](../product/windows-app.md) WINAPP-003/004) |
| Access | Only processes running as the daemon's user. Unix: every accepted connection's peer uid must equal the daemon's effective uid, or it is closed. Windows: the client token's user SID must equal the daemon's, and clients refuse a server whose SID differs or whose PID is not the live PID in `daemon.sock.pid` |
| Protocol version | 18 |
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

## Error codes

| Code | When |
|---|---|
| `PARSE_ERROR` | Malformed JSON request (the connection stays open) |
| `FRAME_TOO_LARGE` | Request line over 1 MB; the connection is closed right after |
| `AGENT_NOT_FOUND` | Agent ID does not exist |
| `WORKTREE_NOT_FOUND` | Worktree ID does not exist |
| `NOT_FOUND` | Template, agent def, swarm def, schedule, or trigger not found |
| `NOT_INITIALIZED` | Project not initialized (run `pu init`) |
| `ALREADY_INITIALIZED` | Project already initialized |
| `PROJECT_HAS_LIVE_AGENTS` | `remove_project` without `suspend_agents` while the project has live agents |
| `DAEMON_NOT_RUNNING` | Daemon is not running |
| `DAEMON_CONNECTION_FAILED` | Connection to daemon failed |
| `PROTOCOL_MISMATCH` | Client/daemon protocol version mismatch |
| `MANIFEST_LOCKED` | Another process is writing to manifest |
| `IO_ERROR` | File I/O failure |
| `JSON_ERROR` | JSON parse/serialization error |
| `YAML_ERROR` | YAML parse/serialization error |
| `INTERNAL_ERROR` | Unexpected internal error |
| `SPAWN_FAILED` | Agent spawn failed |
| `KILL_TARGET_REQUIRED` | Kill command requires --agent, --worktree, or --all |
| `INVALID_ARGUMENT` | Invalid argument provided |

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

ResolveAgent returns `type: agent_resolved`, agent_id, project_root and worktree_id. Legacy Status (with agent_id), Kill (single agent), Suspend (single agent), Resume, Rename and AssignTrigger accept an empty project_root for daemon ownership resolution. Explicit roots constrain ownership. Bulk requests require a root. Duplicate durable IDs return AMBIGUOUS_AGENT; a live session owned by another project returns AGENT_OWNERSHIP_CONFLICT; an incomplete durable inventory returns INVENTORY_INCOMPLETE when a known live owner cannot resolve the ID. Standalone shells support status/logs/input/attach/kill and reject resumable project operations with UNSUPPORTED_AGENT_OPERATION.

Production registry: `<socket>.projects.json`, loaded on startup and atomically updated by `init` (add) and `remove_project` (remove) — nothing else adds a project, so a removed project stays removed even while other clients still use it. A registered root whose folder still exists but has no `.pu/manifest.json` (removed by an older client) is dropped in the background when the daemon starts (inventory itself never changes the registry); a root whose folder is missing stays, reported unavailable, since it may be on an unmounted volume. `/`, `$HOME` and ancestors of `$HOME` are never registered, even when `~/.pu/manifest.json` makes `$HOME` look initialized; such entries left by older daemons are removed when the registry loads. Requests naming such a root fail with `project_root_not_allowed`, except `status`, `subscribe_status`, `read`, `channel_read` and `kill`, which stay available so agents an older version recorded there can be seen and stopped. Roots are canonical, registration survives restart, and startup does not resume agents. Health returns registered roots and counts only session handles without observed exits.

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

### Init

Add a project: create `.pu/manifest.json` if needed and register the root. This is the only request that registers a project.

**Request**: `{"type": "init", "project_root": "/path/to/project"}`

**Response**: `{"type": "init_result", "created": true}`

### RemoveProject

Forget a project on this daemon, for every client. Its files and `.pu/` are kept (suspending agents only updates the manifest), so a later `init` brings it back with its worktrees and agents. Live agents refuse the removal with `PROJECT_HAS_LIVE_AGENTS` unless `suspend_agents` is true (default false), which suspends them so they can be resumed once the project is added again. An unregistered root answers `removed: false`.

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
`agent_status_tracking` (bool), `launch_args` (agent type →
launch args string; a blank string removes that agent's entry), `commands`
(agent type → command; a blank string removes it, and a type that isn't built
in adds that agent) and `remove_agents` (agent types whose command and launch
args are removed). Invalid agent type names and unbalanced quotes are rejected
without saving.

A `codex_yolo` field sent by older clients is ignored; Codex full access is now
a launch arg (`--dangerously-bypass-approvals-and-sandbox`).

**Response**: `{"type": "global_agent_settings_report", "codex_yolo": false, "agent_status_tracking": true, "launch_args": {"claude": "--dangerously-skip-permissions"}}`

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
  "no_trigger": false,
  "trigger": null,
  "placement": {"workspace": "ws-ag-abc", "surface": 2}
}
```

`no_auto: true` launches the agent's bare command, ignoring project and machine-level launch args; `extra_args` still apply. The `trigger` field optionally binds a trigger by name to the spawned agent. `placement` (optional) names the app tab the agent was spawned for; the daemon only records it on the agent's manifest entry and status report, so every app showing the project puts the agent in that tab rather than giving it a workspace of its own.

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

**Response**: `{"type": "conversation_subscribed", "snapshot": {...}}`, then one `{"type": "conversation_update", "agent_id": "ag-xyz", "revision": 12, "event": {...}}` per change. `revision` is the snapshot's revision after the event. A subscriber that falls behind is sent `conversation_subscribed` again with a full snapshot. When the agent is killed the stream ends with `{"type": "error", "code": "CONVERSATION_CLOSED"}`. Any later request on the connection ends the stream.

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

`?` marks optional fields. A missing `pane` means the pane showing the caller's chat, or the focused pane when there is no caller.

`show_page` places the page by one rule. If it is already shown, it is brought forward. Otherwise it goes in a tab of a pane that already shows the caller's pages. Failing that, a new pane opens to the right of the caller's chat when there is room. When there is no room, it becomes a tab beside the chat, left unselected if selecting it would hide the chat.

Only `focus_pane` moves the person's focus or changes the workspace on screen. Splits made by commands (`split_pane`, and `open_tab`/`move_tab` with `new_pane`) are refused when the workspace already has three panes, or when a pane would be narrower than 480pt (right) or shorter than 240pt (below).

The answer:

| Field | Description |
|---|---|
| `outcome` | `applied`, `unchanged` (nothing needed to change), `refused` (with the reason), `not_found` (a named workspace, pane, tab or agent does not exist) |
| `message` | One plain sentence, e.g. `"Opened the page as t3 in a new pane p2 to the right of your chat."` |
| `snapshot`? | The workspace after the command: `id`, `name`, `on_screen`, `person_in`? (the name of the workspace on screen when it is another), and `panes` in reading order. Each pane has `id`, `x`, `y`, `width`, `height` (fractions 0–1), `focused` and `tabs`. Each tab has `id`, `shown`, `content` (`agent`, `page`, `file`, `point_guard`, `empty`), `title`, and optionally `agent_id`, `url`, `path`, `opened_by` (the agent that opened it) and `opened_at_ms` |
| `others` | For `snapshot` with `all`: every other workspace as `{id, name, on_screen, panes, tabs}` |

## Browser

Each project has a headless Chromium on the daemon's machine (`docs/product/browser.md`), started on first use. Ops are `{"type": "browser", "project_root": "/path", "op": {"action": ..., ...}}`. Every op except `open` and `list` takes an optional `tab_id`; without one it acts on the project's most recently opened or used tab.

| `action` | Fields | Response |
|---|---|---|
| `open` | `url`?, `opener`? | `browser_tab` (starts the browser; waits up to 15 s for the page). `opener` is the agent opening it, recorded on the tab. When that agent already has a tab open at `url`, that tab is reloaded (unless a person is driving it) and returned with `"reused": true` instead of opening another. Without `opener` a new tab always opens. If the reply cannot be written (the client left, or stopped reading for 20 s), a new tab is closed again (a reused one stays). This is best effort: a reply written but never read leaves the tab open |
| `list` | | `browser_tabs` (never starts the browser) |
| `close` | | `ok` (the last tab stops the browser) |
| `navigate` | `url` | `browser_tab` after the page loads (bare hosts get `http://` if local, else `https://`) |
| `history` | `direction`: `back`/`forward`/`reload` | `browser_tab` |
| `snapshot` | | `browser_snapshot` `{tab, tree}`: an indented accessibility outline; interactive elements carry `[ref=eN]` |
| `click` | `ref` | `ok` |
| `type` | `ref`?, `text`, `submit`? | `ok`; replaces the element's contents (or types into the focused element) |
| `press` | `key` (DOM name or chord: `Enter`, `Shift+Tab`, `Control+a`) | `ok` |
| `scroll` | `dx`?, `dy` | `ok` |
| `screenshot` | `path`? (absolute), `full_page`? | `browser_screenshot` `{tab_id, path}` (PNG on the daemon's machine) |
| `console` | `clear`? | `browser_console` `{tab_id, entries: [{level, text, timestamp_ms}]}` |
| `eval` | `expression` | `browser_eval_result` `{tab_id, value}` (promises awaited) |
| `wait` | `text`?, `timeout_ms`? | `browser_tab`, or `BROWSER_TIMEOUT` |
| `control` | `driver`: `agent`/`human` | `browser_tab` |
| `input` | `event` | `ok` (viewer input, see below) |
| `resize` | `width`, `height`, `scale`? | `ok` (CSS viewport and device scale) |
| `frame_ack` | `seq` | attach streams only |

A tab is `{tab_id, url, title, loading, driver, can_go_back, can_go_forward, width, height, opener?, passkey_refused?}`. `passkey_refused` names the site whose passkey (WebAuthn) request the headless browser refused on the current page; it is cleared when the tab navigates to another origin. Input events are tagged by `kind`: `mouse` `{action: down|up|move, x, y, button?: none|left|middle|right, click_count?, modifiers?}`, `wheel` `{x, y, dx, dy, modifiers?}`, `key` `{action: down|up, key, code?, text?, modifiers?}` and `text` `{text}`. Coordinates are CSS pixels; modifier bits are Alt=1, Ctrl=2, Meta=4, Shift=8.

Errors: `BROWSER_NOT_FOUND` (no Chrome, Chromium, Edge or Brave found. Set `PU_BROWSER` to override discovery), `BROWSER_LAUNCH_FAILED`, `BROWSER_UNSUPPORTED` (older daemons without browser support), `BROWSER_NO_TAB`, `BROWSER_TAB_NOT_FOUND`, `BROWSER_REF_NOT_FOUND`, `BROWSER_NOT_VISIBLE`, `BROWSER_HUMAN_DRIVING` (a person drives the tab), `BROWSER_NAVIGATION_FAILED`, `BROWSER_EVAL_FAILED`, `BROWSER_TIMEOUT`, `BROWSER_INVALID_PATH`, `BROWSER_CLOSED`, `BROWSER_NO_VIEWER` (a `control` to `human` with no pane watching the tab), `BROWSER_PROFILE_IN_USE` (another daemon owns the project's browser profile), `BROWSER_SHUTTING_DOWN`, `BROWSER_ERROR`; on attach streams also `BROWSER_OTHER_TAB`, `BROWSER_NOT_ON_STREAM` and `BROWSER_BUSY`.

### BrowserAttach

Watch and drive a tab, as a browser pane does.

**Request**: `{"type": "browser_attach", "project_root": "/path", "tab_id": "…"}` (`tab_id` optional)

**Response**: `{"type": "browser_attached", "tab": {...}}`, then the stream:
- `{"type": "browser_frame", "tab_id", "seq", "data", "width", "height"}`: a base64 JPEG of the page at the viewer's pixel density; `width`/`height` are the CSS viewport it shows. Ack each drawn frame with a `frame_ack` op. At most two frames are sent un-acknowledged; newer frames replace undrawn ones.
- `{"type": "browser_tab_state", "tab": {...}}` whenever the URL, title, loading state, history, driver or viewport changes.
- `{"type": "browser_tab_closed", "tab_id"}`, after which the connection returns to request mode.

The client sends `browser` requests on the same connection. They act as the person at the pane (never refused for `BROWSER_HUMAN_DRIVING`) and only on the attached tab: an op naming another tab is refused with `BROWSER_OTHER_TAB`, and `open` with `BROWSER_NOT_ON_STREAM`. `input`, `resize` and `frame_ack` are answered only on error, and only the newest waiting `resize` is applied; other ops run alongside the stream and their responses arrive between frames, at most 8 outstanding (running or waiting to be written) before further ones are refused with `BROWSER_BUSY`. Any line that is not a `browser` request ends the stream. Ops sent anywhere but an attach stream act as an agent.

## Worktree management

### CreateWorktree

**Request**: `{"type": "create_worktree", "project_root": "/path", "name": "feature", "base": "main"}`

**Response**: `{"type": "create_worktree_result", "worktree_id": "wt-abc12345"}`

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

- `{"type": "delete_worktree", "project_root": "/path", "worktree_id": "wt-abc12345"}` removes the worktree and attempts to delete its branch from `origin`.
- `{"type": "delete_worktree_local", "project_root": "/path", "worktree_id": "wt-abc12345"}` uses the same local cleanup without contacting the Git remote. An older daemon rejects the new type with `PARSE_ERROR`. Clients must keep the selected scope on refusal, transport failure and retry.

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

## Schedule CRUD

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `list_schedules` | `schedule_list` | `project_root` |
| Get | `get_schedule` | `schedule_detail` | `project_root`, `name` |
| Save | `save_schedule` | `ok` | `project_root`, `name`, `enabled`, `recurrence`, `start_at`, `trigger`, `target`, `scope`, `root`, `agent_name` |
| Delete | `delete_schedule` | `ok` | `project_root`, `name`, `scope` |
| Enable | `enable_schedule` | `ok` | `project_root`, `name` |
| Disable | `disable_schedule` | `ok` | `project_root`, `name` |

## Trigger CRUD + gate evaluation

| Operation | Request type | Response type | Key fields |
|---|---|---|---|
| List | `list_triggers` | `trigger_list` | `project_root` |
| Get | `get_trigger` | `trigger_detail` | `project_root`, `name` |
| Save | `save_trigger` | `ok` | `project_root`, `name`, `description`, `on`, `sequence`, `variables`, `scope` |
| Delete | `delete_trigger` | `ok` | `project_root`, `name`, `scope` |
| Evaluate gate | `evaluate_gate` | `gate_result` | `event`, `project_root`, `worktree_path` |
| Assign | `assign_trigger` | `assign_trigger_result` | `project_root`, `agent_id`, `trigger_name` |

Gate evaluation timeouts: 60 seconds per command, 5 minutes total.

`assign_trigger` binds a trigger to an agent. Response includes `sequence_len` (number of actions in trigger).

## Daemon lifecycle

- **Auto-start**: CLI calls `ensure_daemon()`, finds binary, spawns detached, polls health with exponential backoff (up to 3s)
- **Single instance**: before touching the socket, every daemon takes an exclusive lock on `daemon.sock.lock` beside it (`flock` on Unix, `fs4` on Windows); if another live daemon holds it, the new one logs "already running" and exits 0
- **PID file**: written to `~/.pu/daemon.sock.pid` in both modes; on exit the PID file and socket are removed only if the PID file still names this daemon
- **Managed mode**: `--managed` flag (for the macOS and Windows apps); exits when parent process dies (on Windows with `--parent-pid <pid>`, by waiting on that process handle)
- **Connection limit**: at most 1024 concurrent connections; further connections get one `BUSY` error line and are closed
- **Signals**: SIGTERM and SIGINT trigger graceful shutdown (Unix); console Ctrl-C, Ctrl-Break, close and shutdown events on Windows

## Project channel

Channel operations were introduced additively in protocol v6; their payloads
remain unchanged in protocol **7**. CLI channel commands verify daemon protocol
compatibility before dispatch and never auto-start a daemon.
The authoritative fields and cursor rules are in
[`project-channel.md`](../product/project-channel.md). Channel payloads use
snake_case throughout, including nested authors and messages.

`channel_read` defaults to 100 primary messages (1–200 allowed). `after` returns
the **earliest next page**, while `before` or no cursor returns the latest
matching window. Parent context is added after selecting the primary page;
`oldest_sequence` and `has_more` never count that context. A query and parent
filter combine when both are supplied. Thread clients should omit their timeline
search query unless they intend to search the thread. `reply_counts` covers each
returned top-level parent across the full store. `self_author_id` identifies the
requesting producer even on empty/unchanged history. `known_revision` skips only
cursor-free reads with neither query nor parent filter.

Human producers are resolved by the daemon as `human:<effective Unix UID>`
(`human:<user SID>` on Windows, REQ-WINAPP-052);
CLI and app clients on the daemon's account therefore share an identity.
Display names come from `/usr/bin/id -un <UID>`, with `Developer <UID>` as fallback,
not client-provided names or username environment variables. Agent IDs are
manifest membership claims, not credentials. Stored author snapshots survive
agent/worktree removal; removed agents cannot submit new operations as that ID.

The version-1 `.pu/channel.json` store uses a persistent `channel.json.lock`,
exclusive read/update locks, a unique fsynced temporary file, atomic rename and
parent-directory fsync. Corrupt data and unsupported versions return errors.
Reaction activation/removal is idempotent and changes revision only on mutation.
Edits change text and edited timestamp, preserving IDs and creation sequences.

Commit reference values are 7–64 ASCII hexadecimal bytes; PR values are positive
unsigned 64-bit decimal numbers (at most 20 bytes). Up to 8 references are allowed,
with optional labels at most 256 UTF-8 bytes and no control characters.
Reaction strings are 1–64 UTF-8 bytes, nonblank and without control characters.
Errors use `CHANNEL_INVALID`, `CHANNEL_NOT_FOUND`, `CHANNEL_OWNERSHIP`,
`CHANNEL_VERSION`, `CHANNEL_CORRUPT`, `CHANNEL_IO`, or `CHANNEL_INTERNAL` in the
existing error envelope.

### CLI

```
pu channel send 'Ready for review' --commit abcdef0 --pr 42 --json
pu channel send 'Reply' --reply-to msg-ID
pu channel read --since 42 --limit 100 --json
pu channel read --before 42 --search review
pu channel read --thread msg-ID
pu channel edit msg-ID 'Updated text'
pu channel react msg-ID
pu channel react msg-ID --remove
```

`--project-root PATH` is accepted before or after the channel subcommand and
wins over `PU_PROJECT_ROOT`; otherwise Git common-directory discovery routes
root subdirectories and linked worktrees to the primary checkout. `PU_AGENT_ID`
selects a registered agent producer when present; otherwise the daemon uses its
local human producer. Commands do not prompt, inject terminal input, trigger
work or start agents. A missing daemon is reported without starting it.

For linked checkouts with separately stored Git metadata, Git may report the
metadata directory as the primary worktree because it has no backlink to the
original checkout. If that reported root has no initialized project manifest,
routing returns an explicit error; use `--project-root` or `PU_PROJECT_ROOT`.
Primary checkouts with separate metadata resolve through Git's show-toplevel.

The shared Swift fixture [`channel-history.json`](fixtures/channel-history.json)
is generated by the real Rust serializer: `cargo run -p pu-core --example
channel_wire_fixture`. Its colocated example test verifies exact fixture equality
and JSON round-trip. It includes injected parent context, nullable fields, agent
context, Unicode, edit time, references, reactions and all history metadata.


Conversation reads (protocol 8): `Read { project_root, agent_id, limit, since?, session_id? }` returns `ReadResult` with runtime, exact session ID, source kind, normalized records, cursor and completeness indicators. See [Agent Conversation Reads](../product/agent-read.md). Resume uses exact recorded native identity; legacy unbound workers require `pu read AGENT --session ID`. No newest-session selection.
