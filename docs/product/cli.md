# CLI

**Maturity: DECIDED** | ID Prefix: CLI | Dependencies: `architecture/ipc-api.md`, `product/machines.md`

## Purpose

The `pu` command-line tool. A thin client that sends requests to the daemon and formats responses for terminal output. Zero domain logic — all state and operations live in the daemon.

## Conceptual Model

```
User types: pu {command} [args] [--flags]
  CLI parses args (clap)
  CLI ensures daemon is running (auto-start if needed)
  CLI connects to Unix socket (~/.pu/daemon.sock)
  CLI sends JSON request, reads JSON response
  CLI formats response for terminal (or raw JSON with --json)
  CLI exits with appropriate code
```

Key behaviors:
- Auto-starts daemon if not running
- Machine-readable output mode for conductor agents
- Ability to attach directly to an agent's terminal session

## Decisions

! [CLI-001] Auto-start with a 3s wall-clock startup budget, exits with error pointing to `~/.pu/daemon.log` — CLI calls `ensure_daemon()` which first checks health (up to three 2s-bounded probes, 200ms apart; a `BUSY` reply counts as a live daemon), then spawns `pu-engine` (a bundled `pu` uses only its app's `Contents/MacOS/pu-engine`; otherwise `PU_ENGINE_PATH` if set, else next to the `pu` executable, else `~/.pu/bin`; never a bare `PATH` search, and only an executable owned by the user or root that others can't write) in its own session (`setsid`, null stdin/stdout) so it outlives an SSH session that started it with stderr redirected to `~/.pu/daemon.log`. A redundant spawn is harmless: it exits on the daemon lock. Then polls `Request::Health` with exponential backoff (10ms doubling to 640ms) inside a 3s timeout that includes the probes. On timeout: `CliError::Other("daemon did not start within 3 seconds")`. Implemented in `pu-cli/src/daemon_ctrl.rs`.

! [CLI-002] `--json` flag for machine-readable output — provides raw JSON responses for conductor agents and scripts. Available on nearly every command: `init`, `spawn`, `status`, `bench`, `play`, `kill`, `logs`, `health`, `pulse`, `diff`, `clean`, and all CRUD subcommands (`prompt`, `agent`, `swarm`, `trigger`). Per-command flag (not global). Implemented across command handlers in `pu-cli/src/commands/`.

## Implemented Commands

| Command | Args/Flags | Description |
|---|---|---|
| `pu init` | `--json` | Add the current project to the daemon (same as `pu projects add`) |
| `pu spawn [prompt]` | `--agent`, `--name`, `--base`, `--root`, `--worktree`, `--template`, `--file`, `--command`, `--var KEY=VALUE`, `--no-auto`, `--agent-args`, `--plan`, `--trigger <preset>`, `--chat`, `--terminal`, `--json` | Spawn an agent (in worktree or root), as a terminal or a chat ([conversation.md](conversation.md)) |
| `pu status` | `--project <root>`, `--agent <id>`, `--timeout <s>`, `--json` | Every machine by default: the machines, totals, and one section per project; `--project` narrows to one project, `--agent` shows one agent |
| `pu projects list` | `--timeout <s>`, `--json` | List every machine's projects |
| `pu projects add [path]` | `--json` | Add a folder as a project, initializing it if needed; path defaults to `--project`, then cwd. Works with `--machine` given an absolute path |
| `pu projects remove [path]` | `--suspend-agents`, `--json` | Remove a project for every client of its owning daemon. Keeps the checkout, Git data and `.pu/`. Refuses while agents run unless `--suspend-agents` |
| `pu agents list` | `--timeout <s>`, `--state running\|suspended\|broken\|unknown`, `--json` | List agent instances with ownership |
| `pu worktrees list` | `--timeout <s>`, `--json` | List worktrees with ownership |
| `pu migrate-worktrees` | `--all`, `--apply`, `--parent CHILD=PARENT`, `--json` | Preview or apply the worktree manifest conversion on the owning host |
| `pu bench [agent_id]` | `--all`, `--json` | Suspend (bench) agents |
| `pu play <agent_id>` | `--json` | Resume a benched agent |
| `pu kill` | `--agent`, `--worktree`, `--all` (mutually exclusive), `--include-root` (requires `--all`), `--json` | Kill agent(s) |
| `pu attach <agent_id>` | — | Interactive PTY attach to agent |
| `pu read <agent_id>` | `--limit <n>` (default 50), `--since <cursor>`, `--session <exact-id>`, `--json` | Read exact native conversation or labeled terminal text |
| `pu read <agent_id> --follow` | `--limit <n>`, `--json` | Chat agents: print the conversation, then each item as it finishes |
| `pu chat <agent_id>` | `--json` | Chat agents: the conversation and anything it is waiting on |
| `pu wait <agent_id>` | `--request-id <id>` or `--turn <id>`, `--timeout <s>`, `--json` | Wait for a chat turn or exact receipt. Exit 0 finished, 1 failed, 2 stopped or withdrawn, 3 waiting on you, 4 uncertain, 124 timed out. For a terminal started with `--command`, wait for the command and exit with its code |
| `pu doctor` | `--json` | Each configured agent: installed, version, signed in, usable as a chat. Runs only quick, passive commands, and none set by the project's config (those are only looked up on `PATH`) |
| `pu stop <agent_id>` | `--json` | Chat agents: stop the running turn, keeping the agent |
| `pu approve <agent_id>` | `--request <id>`, `--session`, `--always`, `--option <id>`, `--json` | Chat agents: allow a pending approval |
| `pu deny <agent_id>` | `--request <id>`, `--reason <text>`, `--json` | Chat agents: refuse a pending approval |
| `pu answer <agent_id> <answer>…` | `--request <id>`, `--json` | Chat agents: answer a pending question, one answer per question |
| `pu effort <agent_id> [level]` | `--json` | Chat agents: list the reasoning efforts the current model offers (current marked), or choose one |
| `pu mode <agent_id> [mode]` | `--json` | Chat agents: list the modes the agent offers (current marked), or choose one by ID or label: its permission mode among them, e.g. `acceptEdits`, so an agent that asks before each command can be moved on without `pu approve` per prompt. Works with `--machine`; needs the grant the apps' mode picker needs (Control) |
| `pu setting <agent_id> [<setting_id> <value>]` | `--json` | Chat agents: list the agent's own settings, or change one (a choice ID, or `true`/`false`) |
| `pu sessions <agent_id>` | `--json` | Chat agents: the agent's own sessions in this worktree (the `/resume` list): ID, last change in local time when the agent reports it, and title |
| `pu fork <agent_id>` | `--at <item_id>`, `--json` | Chat agents: copy the session into a new chat agent, whole or up to a message |
| `pu rewind <agent_id> <item_id>` | `--option <id>` (required), `--json` | Chat agents: rewind to before a message, the way a session rewind option says |
| `pu redo <agent_id>` | `--json` | Chat agents: undo the last rewind, where the agent can |
| `pu action <agent_id> <json>` | `--json` | Chat agents: any conversation action, e.g. `'{"type":"stats"}'`; refused without sending when the type is unknown |
| `pu logs <agent_id>` | `--tail <n>` (default 500), `--json` | Deprecated raw terminal diagnostic bytes |
| `pu send <agent_id> [text]` | `--request-id <id>`, `--steer`, `--no-enter`, `--keys <key>`, `--json` | Report the current delivery state for chat text or send text and keys to a terminal. Claude terminal agents get screen-confirmed submission or a nonzero exit |
| `pu mcp` | — | Serve PurePoint's agent tools to a harness over MCP on stdin and stdout. The daemon gives every agent that can take it its own (`--for-agent`, hidden); one added by hand offers nothing to an agent that has it. Refuses `--machine`. See [the guide](../guide/mcp.md) |
| `pu audit` | `--about <id>`, `--since <time>`, `--limit <n>` (default 100), `--json` | What agents and other machines did through this daemon, oldest first (DAEMON-021). The person's own requests are not recorded |
| `pu role list\|show\|approve` | `<name>`, `--yes` (approve), `--json` (list, show) | What agents may do (DAEMON-022). Approving is the person's alone. See [the guide](../guide/roles.md) |
| `pu computer` | `[off\|ask\|full]`; `never-ask on\|off`; `rule allow\|ask\|never [<step>]`: `--app`, `--site`, `--button`, `--until`, `--times`; `remove <ID>`; `--json` | What agents may do with the apps on this computer (DAEMON-023): the level, and rules for steps, apps and websites. Choosing is the person's alone |
| `pu tool list\|show\|add\|change\|on\|off\|remove\|try\|import\|sign-in\|sign-out\|call` | `<name>`; `add` and `change`: `--url`, `--program`, `--env`, `--header`, `--guide`, `--time-limit`, `--per-chat`, `--bound`; `--json` (list, show, import, call) | The person's own MCP servers and programs, for every agent on every machine (DAEMON-023). See [the guide](../guide/your-tools.md) |
| `pu health` | `--json` | Check daemon health |
| `pu pulse` | `--project <root>`, `--timeout <s>`, `--json` | Every machine by default (per-project agent runtimes and git stats); `--project` narrows to one project |
| `pu diff` | `--project <root>`, `--worktree <id>`, `--stat`, `--timeout <s>`, `--json` | Every machine by default (labeled sections per project); `--project` narrows |
| `pu watch` | `--project <root>`, `--interval <ms>` (default 800 project, 2000 all), `--timeout <s>` | Live TUI dashboard across every project on every machine by default; `--project` narrows |
| `pu clean` | `--worktree <id>`, `--all`, `--local-only`, `--json` | Remove worktrees, agents, and branches. Pass `--local-only` to keep remote branches. |
| `pu prompt list` | `--project <root>`, `--json` | Machine list by default: globals once plus each project's locals, labeled; `--project` narrows |
| `pu prompt show <name>` | `--project <root>`, `--json` | Show template details; resolves from anywhere via the global scope |
| `pu prompt create <name>` | `--body`, `--description`, `--agent`, `--scope`, `--json` | Create template; `--scope global` needs no project |
| `pu prompt delete <name>` | `--scope`, `--json` | Delete template; `--scope global` needs no project |
| `pu agent list` | `--json` | List agent definitions |
| `pu agent show <name>` | `--json` | Show agent definition details |
| `pu agent create <name>` | `--agent-type`, `--template`, `--inline-prompt`, `--command`, `--tags`, `--scope`, `--json` | Create agent definition |
| `pu agent delete <name>` | `--scope`, `--json` | Delete agent definition |
| `pu swarm list` | `--project <root>`, `--json` | Machine list by default (globals once, locals per project); `--project` narrows |
| `pu swarm show <name>` | `--project <root>`, `--json` | Show swarm details; resolves from anywhere via the global scope |
| `pu swarm create <name>` | `--worktrees`, `--worktree-template`, `--roster AGENT:ROLE:QTY`, `--include-terminal`, `--scope`, `--json` | Create swarm; `--scope global` needs no project |
| `pu swarm delete <name>` | `--scope`, `--json` | Delete swarm; `--scope global` needs no project |
| `pu swarm run <name>` | `--var KEY=VALUE`, `--json` | Execute a swarm (project-bound) |
| `pu workspace` | `--all`, `--json` | Show your workspace: panes (`p<id>`), their tabs (`t<id>`), who opened each, and where the person is; `--all` lists the other workspaces |
| `pu pane split [p<id>]` | `--below` | Split a pane (default: the one showing your chat); refused under 480pt wide or past three panes |
| `pu pane close p<id>` | | Close a pane and its tabs |
| `pu pane focus [p<id>]` | `--direction <left\|right\|up\|down>` | Move the person's focus to a pane or its neighbour (exactly one) |
| `pu tab open` | `--in p<id>`, `--new-pane <right\|below>`, `--agent <id>` | Open a tab (empty unless `--agent`) in a pane or a new pane |
| `pu tab select t<id>` | | Make a tab the one its pane shows |
| `pu tab move t<id>` | `--to p<id>`, `--index <n>`, `--new-pane <right\|below>` | Move a tab to another pane (default: last) or a new pane (exactly one of `--to`, `--new-pane`) |
| `pu tab close t<id>` | | Close a tab; the agent it shows keeps running |
| `pu workspace\|pane\|tab` | `--workspace <id>`, `--json` | Act on that workspace instead of your own; print the app's structured answer. Refused and not-found answers exit 1 |
| `pu browser show [url]` | `--tab <id>`, `--json` | Show a page to the person in your workspace (a local file opens as `file://`) |
| `pu sim list` | `--json` | This machine's simulators; starts nothing |
| `pu sim open [name]` | `--platform <ios\|android>`, `--no-show`, `--json` | Start one, take it for this agent and show it to the person; PurePoint's own without a name |
| `pu sim snapshot`, `tap`, `type`, `swipe`, `scroll`, `press`, `button`, `wait` | `--sim <name>`, `--json` | Read the screen as an outline, and act on it by ref (`e5`), label or point. `type <target> -` reads the text from standard input |
| `pu sim screenshot`, `record`, `logs`, `apps`, `install`, `launch`, `terminate`, `open-url`, `rotate`, `appearance`, `text-size`, `location`, `permission`, `push` | `--sim <name>`, `--json` | Files, apps and settings; all in the [CLI guide](../guide/cli-reference.md#sim) |
| `pu sim control <human\|agent>`, `close`, `shutdown` | `--sim <name>`, `--json` | Hand it over, let go of it, turn it off |
| `pu trigger list [agent]` | `--json` | A chat's triggers; an agent's own by default |
| `pu trigger add <agent>` | `--on <event>` with one of `--send`, `--prompt`, `--run`; `--var`, `--on-fail-prompt`, `--repeat`, `--limit`, `--timeout`; or `--preset <name>`; `--json` | Add a trigger, or a preset's |
| `pu trigger pause\|resume\|remove <agent> <trigger>` | `--json` | Switch one off, on or carry on after a pause; remove it |
| `pu trigger done`, `pu trigger stuck <reason>` | `--json` | An agent reports on the loop in its own chat |
| `pu trigger preset list\|show\|create\|delete` | `--scope`, `--json` | Saved lists of triggers, invalid files included with the reason |
| `pu gate list` | `--json` | The project's commit checks, which are on here, and whether the Git hooks are installed |
| `pu gate on\|off <before-commit\|before-push> <command>` | `--json` | Turn one commit check on or off on this machine |
| `pu gate pre-commit\|pre-push` | `--project-root` | Run the commit checks that are on; the managed Git hooks call it |
| `pu push devices` | `--json` | List the devices this machine pushes to, with kinds, previews and last result (REQ-PUSH-017) |
| `pu push test <device>` | `--json` | Send one test push now, without retries, and print the outcome |
| `pu push remove <device>` | `--json` | Stop pushing to a device |
| `pu --machine <name> <command>` | conflicts with `--socket` | Narrow a command to one machine's daemon (see below) |

## Research Notes

**Client implementation (`pu-tools/src/client.rs`):** Connects to Unix socket, writes `{json}\n`, reads one newline-terminated response. 30-second request timeout. `ConnectionRefused`/`NotFound` errors converted to `DaemonNotRunning` error type.

**Daemon discovery:** Socket path resolved from `pu_core::paths::daemon_socket_path()` → `~/.pu/daemon.sock`, overridden by the global `--socket PATH` or `--machine NAME` flags. No environment variable override for the socket.

## Global Inventory and Routing Contract

**Feature maturity: SPECIFIED.** Each daemon answers for its registered projects plus its standalone sessions; the CLI puts the machines' answers together (see [Every machine as one](#every-machine-as-one)). Registration survives restarts, with project manifests retaining durable agent/worktree state. The CLI never enumerates manifests to answer global queries.

- REQ-CLI-003: Given any cwd, an inventory list should return totals and flat records through one Inventory request per machine, without git scans, logs or full prompts.
- REQ-CLI-004: Given any cwd, projects/agents/worktrees list should cover every project on every machine; --project should constrain the inventory to one project and --state should filter agent records without changing scope totals.
- REQ-CLI-005: Given a targeted agent ID without an explicit --project scope, a command should run on the machine that has it (REQ-CLI-011), where the daemon resolves ownership. Duplicate durable IDs should require project scope; a mismatched live owner should reject the operation.
- REQ-CLI-006: Given --project ROOT, project commands should prefer it over PU_PROJECT_ROOT and cwd; global session commands should validate that scope before acting. Existing gate --project-root flags retain their explicit routing behavior.
- REQ-CLI-007: Given unreadable projects or unowned persisted agents, inventory should report project errors and unknown states instead of inventing running agents or an exhaustive zero. Known live sessions remain visible, including standalone shells.
- REQ-CLI-008: Given any cwd and no explicit scope, `pu status` should render a board of every machine — per-project sections with live working/idle/waiting signals, an unavailable marker for projects that fail, and a Home & standalone section listing sessions with no project — while `--project` renders the single-project view, `--agent` resolves ownership daemon-wide, and the board's JSON groups sections by project (`machine_status`). Given a folder-inherent command resolving its project from an unserved cwd, it should refuse listing the daemon's registered projects rather than reporting a manifest error.
- REQ-CLI-009: Given any cwd and no explicit scope, `pulse`, `diff`, `watch` and every definition `list` should answer for every project through the same bounded fan-out, labeling each project's section and hoisting global-scope definitions once; `--project` narrows to one project. Given `--scope global` on a definition create or delete, the command should succeed without any project root; given a scope-less definition lookup (`show`, `enable`, `disable`) from an unserved cwd, it should resolve through the global scope. Machine views over `--machine` answer for that machine's registry, while project-bound commands (spawn, `--scope local` writes) still require `--project` there.

### Every machine as one

One module, `pu-cli/src/commands/machines.rs`, asks the machines for every command that covers them; `commands/locate.rs` finds an ID. Definition lists (`prompt`, `agent`, `swarm`, `trigger preset`) stay on one machine.

- REQ-CLI-010: Given a mesh, `status`, `projects list`, `agents list`, `worktrees list`, `pulse`, `diff` and `watch` should cover every machine, this one first. Checkouts with one `remote_key` are one project; a checkout with none stays by itself. Every row names its machine. `--project` (a root on any machine) takes that repository on every machine, and `--machine` leaves one machine.
- REQ-CLI-011: Given an agent or worktree ID with no machine, a command should ask this machine first and run here at once when it has the ID. Otherwise it asks the others for up to 3 s: a command that reads runs on the first that has it; one that changes something waits for all, runs on the only match (naming on stderr any machine that wasn't checked), and refuses two matches with `AMBIGUOUS_MACHINE`, listing both. With no match, a machine that didn't answer makes the error `MACHINES_UNANSWERED`, never `AGENT_NOT_FOUND`. The command is then sent to that one machine and never repeated on another, even when its answer is lost.
- REQ-CLI-012: Given a machine that is offline, too old, refuses or doesn't answer in time (1 s for a view, `--timeout` 1–30), the command should name it with the reason and succeed with the rest. Nothing about it is kept on disk. `watch` keeps its last rows, marked as old, and asks again without holding up the others.
- REQ-CLI-013: `clean --all`, `kill --all` and `bench --all` should act on this machine, or on the one `--machine` names, and afterwards say what the project still has on the others with the command that includes it. Asking never delays or fails the removal. `kill` and `bench` JSON have `left_elsewhere` and `unanswered`; `clean --json` keeps its array and says it on stderr.
- REQ-CLI-014: Given no mesh, commands should ask nothing about one, print the text they always have, and give JSON of the same shape as in a mesh (`machine.member_id` null, `machine.local` true, `unanswered` empty).

Interfaces: global `--project ROOT` and `--socket PATH` flags; `Inventory { project_root?: string, kind: summary|projects|agents|worktrees, state?: running|suspended|broken|unknown }`; `ResolveAgent { agent_id, project_root?: string }`. Inventory returns observation time, scope, completeness, whole-scope counts, project availability, and requested flat records in deterministic order. Running counts derive from live session exit receivers; AI and terminal subtotals are separate. Legacy targeted requests with an empty project_root request daemon ownership resolution. Standalone shells have null ownership and support status/logs/input/attach/kill; resumable project operations return UNSUPPORTED_AGENT_OPERATION for them.

Global summary and list commands ignore PU_PROJECT_ROOT unless --project is supplied. `pu status` answers for every machine from any cwd: a board assembled by the CLI with one per-project Status request per registered project (bounded concurrency, no new IPC), with `--project` narrowing to one project. Folder-inherent commands that fall back to the cwd refuse with the daemon's registered projects listed when the cwd is not served. Bulk operations retain project scope. `pu init` sends Init to the daemon so already-initialized projects also register. The CLI does not install global plugin files when connected to a custom socket.

Validation: `crates/pu-cli/tests/global_inventory.rs` exercises real CLI processes and IPC from an unrelated cwd across two projects, root/worktree agents, scoped rejection, send/logs, bench/kill, standalone shells and registry restart. Engine inventory tests cover aliases, corrupt stores, invalid registrations, duplicate IDs, partial inventories and exited handles before reaping.

The CLI verifies the daemon's wire protocol version before daemon commands. PurePoint release v0.14.0 shipped wire protocol 19 and introduced project manifest version 2. An older or newer protocol produces an explicit incompatibility error with restart guidance. The CLI leaves running daemons and their agents in place. A busy daemon reports BUSY until compatibility can be verified. A machine's daemon on protocol 19, 20 or 21 is still accepted for everything it can parse: chat controls (`pu effort`, `pu setting`, `pu action`) need protocol 20 and workspace commands (`pu workspace`, `pu pane`, `pu tab`, `pu browser show`) need protocol 21, `pu push` needs protocol 22, and an older daemon is refused with both version numbers.


Conversation reads (protocol 8): `Read { project_root, agent_id, limit, since?, session_id? }` returns `ReadResult` with runtime, exact session ID, source kind, normalized records, cursor and completeness indicators. See [Agent Conversation Reads](../product/agent-read.md). Resume uses exact recorded native identity; legacy unbound workers require `pu read AGENT --session ID`. No newest-session selection.

### Removing and reopening projects

`pu projects remove [path]` removes the project from the selected daemon's persistent registry. The removal survives daemon restart and client reconnect. A second removal reports `removed: false`. Use `pu projects add [path]`, `pu init`, or the updated app's Open Project to reopen it with the saved checkout, Git data, worktrees, layouts and `.pu/` data.

Without `--suspend-agents`, live terminal and chat agents block removal. With it, resumable agents are suspended and sessions that cannot be saved are reported as stopped (`killed` in JSON). A missing or unreadable manifest remains as found. If a readable manifest cannot be written, removal fails before the agents are stopped. If the later registry write fails, the project stays registered and the error identifies any suspension or stops already performed. Retrying can complete removal.

Protocol 18 uses `reopen_project` for explicit registration. A legacy `init` aimed at a removed root returns `PROJECT_REMOVED` with instructions to update and reopen. Project spawn and resume require explicit reopen after removal.

### Migrating worktree manifests

`pu migrate-worktrees` previews one project on its owning host. Select the project
with the global `--project ROOT` flag or run from the project root. With
`--all`, preview projects in the host's default local registry. Supply
`--apply` to write the conversion after reviewing the preview and upgrading the
host so that all remaining writers are compatible. Parent overrides apply to
one project.

The migration leaves daemon lifecycle to the operator. A compatible daemon can
read the converted worktrees immediately. After an apply that converts any
project, print one advisory to relaunch after the full host batch if saved agents
or held messages need startup recovery. Previews and retries that convert no
projects are silent about restart. An already-converted result confirms the
manifest format. Any startup recovery still pending from an earlier conversion
remains a one-time operator step after the batch. See
[WT-003 and REQ-WT-004](worktree-management.md#wt-003-nested-worktrees-and-child-prs).

## Chat delivery receipts

- REQ-CLI-008: Given a receipt from `pu send`, should show the request, message and reserved turn IDs and distinguish queued, awaiting agent acknowledgement, accepted, completed, failed, interrupted, withdrawn and unknown delivery. By default a send returns immediately with the observed receipt. JSON retains `status: "ok"` and exit 0 when a receipt is returned. Read its `state` for the delivery outcome and `acknowledged` for agent acknowledgement. The states for awaiting acknowledgement and unknown delivery are `starting` and `uncertain`. With `--steer`, should briefly wait for a steering result on a chat submission and report `steer_outcome` and the effective turn when known.
- REQ-CLI-009: Given a lost tracked reply, should report unknown delivery with the request ID and exit nonzero. JSON returns `status: "unknown"` and `state: "uncertain"`. Use `pu wait AGENT --request-id ID` to reconcile, or `pu wait AGENT --turn ID` with the reserved turn ID. Exact wait observes that receipt's progress and uses its documented exit codes.
- REQ-CLI-010: Given a protocol-17 daemon that rejects the receipt route as unknown, should allow plain chat text via the legacy route and explicitly report untracked delivery. JSON returns `status: "ok"`, `state: "untracked"` and the legacy turn ID. An explicit `--request-id` or exact wait requires receipt support and returns `TRACKED_DELIVERY_UNSUPPORTED` on that daemon. Terminal sends retain their existing output and behavior.

## Machines (`--machine`)

See [Machines](machines.md) (MACH-003, MACH-006). `pu --machine <name> <command>` resolves the name as a `<machine>:<id>` address does (`crates/pu-core/src/mesh/machine_address.rs`): `local`, or a mesh roster machine by member ID or exact name. The local daemon relays every request over its mesh session to that machine (DAEMON-015), and the mesh policy there decides.

- No daemon is ever started on the other machine, and an unreachable one fails with the mesh's error.
- Local paths are never sent: project-scoped commands require `--project <root on that machine>` (`PU_PROJECT_ROOT` and cwd are ignored); agent-targeted commands (`status --agent`, `kill --agent`, `send`, `attach`, `read`, `logs`, `bench`, `play`) resolve the agent by ID on that daemon.
- `init`, `gate pre-commit`, `gate pre-push` and `mesh` work on local files and reject `--machine`. A new worktree starts at the commit that machine's checkout is at, or at a full commit ID given with `--base`. `spawn --template` fetches the template from that machine's daemon (`GetTemplate`, granted by name); `spawn --at` uses this machine's template, as it uses this machine's checkout. `spawn --file` reads the local file with both. `prompt list` never falls back to local templates.
- The global plugin freshness check is skipped, as for `--socket`.

Validation: `crates/pu-cli/src/address_tests.rs`, and real daemons driven by the real `pu` in `crates/pu-cli/tests/mesh_p3_e2e.rs`.

### Machine Home scope

`pu --home spawn --agent terminal` starts a managed terminal in the daemon account's home directory without Git. `pu --home status` lists Home sessions. Combine `--home` with `--machine <name>` to use the remote account's home directory instead. Session IDs work with the ordinary terminal and agent commands, and `--home` selects the Home scope for commands such as status, rename, bench and kill. Project `--root` remains the root of the selected project.
