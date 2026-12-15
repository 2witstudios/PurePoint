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

! [CLI-002] `--json` flag for machine-readable output — provides raw JSON responses for conductor agents and scripts. Available on nearly every command: `init`, `spawn`, `status`, `bench`, `play`, `kill`, `logs`, `health`, `pulse`, `diff`, `clean`, and all CRUD subcommands (`prompt`, `agent`, `swarm`, `schedule`, `trigger`). Per-command flag (not global). Implemented across command handlers in `pu-cli/src/commands/`.

## Implemented Commands

| Command | Args/Flags | Description |
|---|---|---|
| `pu init` | `--json` | Add the current project to the daemon (same as `pu projects add`) |
| `pu spawn [prompt]` | `--agent`, `--name`, `--base`, `--root`, `--worktree`, `--template`, `--file`, `--command`, `--var KEY=VALUE`, `--no-auto`, `--agent-args`, `--plan`, `--no-trigger`, `--trigger`, `--chat`, `--terminal`, `--json` | Spawn an agent (in worktree or root), as a terminal or a chat ([conversation.md](conversation.md)) |
| `pu status` | `--project <root>`, `--agent <id>`, `--global` (deprecated alias), `--json` | Machine board by default: totals plus one section per registered project; `--project` narrows to one project, `--agent` shows one agent |
| `pu projects list` | `--global`, `--json` | List daemon-known projects |
| `pu projects add [path]` | `--json` | Add a folder as a project, initializing it if needed; path defaults to `--project`, then cwd. Works with `--machine` given an absolute path |
| `pu projects remove [path]` | `--suspend-agents`, `--json` | Remove a project for every client of its owning daemon. Keeps the checkout, Git data and `.pu/`. Refuses while agents run unless `--suspend-agents` |
| `pu agents list` | `--global`, `--state running\|suspended\|broken\|unknown`, `--json` | List agent instances with ownership |
| `pu worktrees list` | `--global`, `--json` | List worktrees with ownership |
| `pu migrate-worktrees` | `--all`, `--apply`, `--parent CHILD=PARENT`, `--json` | Preview or apply the worktree manifest conversion on the owning host |
| `pu bench [agent_id]` | `--all`, `--json` | Suspend (bench) agents |
| `pu play <agent_id>` | `--json` | Resume a benched agent |
| `pu kill` | `--agent`, `--worktree`, `--all` (mutually exclusive), `--include-root` (requires `--all`), `--json` | Kill agent(s) |
| `pu attach <agent_id>` | — | Interactive PTY attach to agent |
| `pu read <agent_id>` | `--limit <n>` (default 50), `--since <cursor>`, `--session <exact-id>`, `--json` | Read exact native conversation or labeled terminal text |
| `pu read <agent_id> --follow` | `--limit <n>`, `--json` | Chat agents: print the conversation, then each item as it finishes |
| `pu chat <agent_id>` | `--json` | Chat agents: the conversation and anything it is waiting on |
| `pu wait <agent_id>` | `--request-id <id>` or `--turn <id>`, `--timeout <s>`, `--json` | Wait for a chat turn or exact receipt. Exit 0 finished, 1 failed, 2 stopped or withdrawn, 3 waiting on you, 4 uncertain, 124 timed out |
| `pu doctor` | `--json` | Each configured agent: installed, version, signed in, usable as a chat. Runs only quick, passive commands, and none set by the project's config (those are only looked up on `PATH`) |
| `pu stop <agent_id>` | `--json` | Chat agents: stop the running turn, keeping the agent |
| `pu approve <agent_id>` | `--request <id>`, `--session`, `--always`, `--option <id>`, `--json` | Chat agents: allow a pending approval |
| `pu deny <agent_id>` | `--request <id>`, `--reason <text>`, `--json` | Chat agents: refuse a pending approval |
| `pu answer <agent_id> <answer>…` | `--request <id>`, `--json` | Chat agents: answer a pending question, one answer per question |
| `pu effort <agent_id> [level]` | `--json` | Chat agents: list the reasoning efforts the current model offers (current marked), or choose one |
| `pu setting <agent_id> [<setting_id> <value>]` | `--json` | Chat agents: list the agent's own settings, or change one (a choice ID, or `true`/`false`) |
| `pu sessions <agent_id>` | `--json` | Chat agents: the agent's own sessions in this worktree (the `/resume` list): ID, last change in local time when the agent reports it, and title |
| `pu fork <agent_id>` | `--at <item_id>`, `--json` | Chat agents: copy the session into a new chat agent, whole or up to a message |
| `pu rewind <agent_id> <item_id>` | `--option <id>` (required), `--json` | Chat agents: rewind to before a message, the way a session rewind option says |
| `pu redo <agent_id>` | `--json` | Chat agents: undo the last rewind, where the agent can |
| `pu action <agent_id> <json>` | `--json` | Chat agents: any conversation action, e.g. `'{"type":"stats"}'`; refused without sending when the type is unknown |
| `pu logs <agent_id>` | `--tail <n>` (default 500), `--json` | Deprecated raw terminal diagnostic bytes |
| `pu send <agent_id> [text]` | `--request-id <id>`, `--steer`, `--no-enter`, `--keys <key>`, `--json` | Report the current delivery state for chat text or send text and keys to a terminal. Claude terminal agents get screen-confirmed submission or a nonzero exit |
| `pu health` | `--json` | Check daemon health |
| `pu daemon proxy` | `--mux`; honours global `--socket` | Relay stdin/stdout to the daemon socket as one connection, for SSH exec channels; `--mux` carries many connections as channels of one session. Never starts the daemon (see below) |
| `pu pulse` | `--project <root>`, `--json` | Machine pulse by default (per-project agent runtimes and git stats); `--project` narrows to one project |
| `pu diff` | `--project <root>`, `--worktree <id>`, `--stat`, `--json` | Machine diff by default (labeled sections per project); `--project` narrows |
| `pu watch` | `--project <root>`, `--interval <ms>` (default 800 project, 2000 machine) | Live TUI dashboard across every project by default; `--project` narrows |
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
| `pu schedule list` | `--project <root>`, `--json` | Machine list by default (globals once, locals per project); `--project` narrows |
| `pu schedule show <name>` | `--project <root>`, `--json` | Show schedule details; resolves from anywhere via the global scope |
| `pu schedule create <name>` | `--recurrence`, `--start-at`, `--trigger`, `--trigger-name`, `--trigger-prompt`, `--agent`, `--var KEY=VALUE`, `--scope`, `--json` | Create schedule; `--scope global` needs no project |
| `pu schedule delete <name>` | `--scope`, `--json` | Delete schedule; `--scope global` needs no project |
| `pu schedule enable <name>` | `--json` | Enable schedule; resolves from anywhere via the global scope |
| `pu schedule disable <name>` | `--json` | Disable schedule; resolves from anywhere via the global scope |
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
| `pu trigger list` | `--project <root>`, `--json` | Machine list by default (globals once, locals per project); `--project` narrows |
| `pu trigger show <name>` | `--project <root>`, `--json` | Show trigger details; resolves from anywhere via the global scope |
| `pu trigger create <name>` | `--on <event>`, `--inject`, `--gate`, `--description`, `--scope`, `--json` | Create trigger; `--scope global` needs no project |
| `pu trigger delete <name>` | `--scope`, `--json` | Delete trigger; `--scope global` needs no project |
| `pu trigger assign <agent_id> <trigger_name>` | `--json` | Assign trigger to idle agent |
| `pu gate <event>` | `--project-root` | Evaluate git hook gates (pre-commit, pre-push) |
| `pu machine list` | `--json` | List machines registered in `~/.pu/machines.json` |
| `pu machine add <name> <ssh_host>` | `--json` | Register a machine (`~/.ssh/config` alias or `user@host[:port]`) |
| `pu machine remove <name>` | `--json` | Forget a machine; its daemon and agents keep running |
| `pu machine status [name]` | `--json` | Probe machine daemons over SSH: `running`, `busy`, `stopped`, `incompatible` or `unreachable`, with each running daemon's `machine_id`. Never starts a daemon |
| `pu machine start <name>` | — | Start a machine's daemon by running `pu health` there over ssh |
| `pu push devices` | `--json` | List the devices this machine pushes to, with kinds, previews and last result (REQ-PUSH-017) |
| `pu push test <device>` | `--json` | Send one test push now, without retries, and print the outcome |
| `pu push remove <device>` | `--json` | Stop pushing to a device |
| `pu doctor --machine <name>` | `--json` | Check a machine for settings that drop connections and print a fix for each; changes nothing (MACH-019, see below) |
| `pu phone install` / `uninstall` | `--now`, `--port` | Linux only: write, enable (and start) or remove the `pu-pointguard.service` user unit for the payload matching this `pu` (LPH-003). Uninstall keeps device trust |
| `pu phone start` / `stop` / `restart` / `status` | `--force` (stop, restart), `--json` (status) | Service lifecycle. `stop`/`restart` ask the bridge to stop only while idle; `restart` moves to this `pu`'s payload and prunes older ones |
| `pu phone run` | `--port` | Run the bridge in the foreground with an empty, explicit environment (hosts without systemd) |
| `pu phone pair` | `--ttl <1-300>`, `--text` | Terminal QR (or `purepoint-pair:` paste code) for one single-use enrollment; revoked on any exit except success (LPH-007) |
| `pu phone devices` / `grant` / `rename` / `revoke` | `--json`; `--terminals off\|view\|control`, `--workspace on\|off` | Device administration by name or unique id prefix (≥ 4 characters). Grants apply downgrades first and print the derived chat level (LPH-013) |
| `pu phone login` / `model` / `cwd` | `[provider]`, `--api-key-stdin`; `[<provider>/<model>]`; `<path>` | Headless provider sign-in over the owner admin socket, model choice and working folder (LPH-009) |
| `pu --machine <name> <command>` | conflicts with `--socket` | Run a command against a machine's daemon (see below) |

## Research Notes

**Client implementation (`pu-cli/src/client.rs`):** Connects to Unix socket, writes `{json}\n`, reads one newline-terminated response. 30-second request timeout. `ConnectionRefused`/`NotFound` errors converted to `DaemonNotRunning` error type.

**Daemon discovery:** Socket path resolved from `pu_core::paths::daemon_socket_path()` → `~/.pu/daemon.sock`, overridden by the global `--socket PATH` or `--machine NAME` flags. No environment variable override for the socket.

## Global Inventory and Routing Contract

**Feature maturity: SPECIFIED.** Scope is the selected daemon's registered projects plus its standalone sessions. Registration survives restarts, with project manifests retaining durable agent/worktree state. The CLI never enumerates manifests to answer global queries.

- REQ-CLI-003: Given any cwd, global status should return totals and project summaries through one Inventory request, without git scans, logs or full prompts.
- REQ-CLI-004: Given any cwd, projects/agents/worktrees list should default to global scope; --project should constrain the inventory and --state should filter agent records without changing scope totals.
- REQ-CLI-005: Given a targeted agent ID without an explicit --project scope, status/kill/bench/play/trigger assign should resolve ownership in the daemon. Duplicate durable IDs should require project scope; a mismatched live owner should reject the operation.
- REQ-CLI-006: Given --project ROOT, project commands should prefer it over PU_PROJECT_ROOT and cwd; global session commands should validate that scope before acting. Existing channel/gate --project-root flags retain their explicit routing behavior.
- REQ-CLI-007: Given unreadable projects or unowned persisted agents, inventory should report project errors and unknown states instead of inventing running agents or an exhaustive zero. Known live sessions remain visible, including standalone shells.
- REQ-CLI-008: Given any cwd and no explicit scope, `pu status` should render a machine board — per-project sections with live working/idle/waiting signals, an unavailable marker for projects that fail, and a Home & standalone section listing sessions with no project — while `--project` renders the single-project view, `--agent` resolves ownership daemon-wide, and the board's JSON groups sections by project (`machine_status`). Given a folder-inherent command resolving its project from an unserved cwd, it should refuse listing the daemon's registered projects rather than reporting a manifest error.
- REQ-CLI-009: Given any cwd and no explicit scope, `pulse`, `diff`, `watch` and every definition `list` should answer machine-wide through the same bounded fan-out, labeling each project's section and hoisting global-scope definitions once; `--project` narrows to one project. Given `--scope global` on a definition create or delete, the command should succeed without any project root; given a scope-less definition lookup (`show`, `enable`, `disable`) from an unserved cwd, it should resolve through the global scope. Machine views over `--machine` answer for that machine's registry, while project-bound commands (spawn, `--scope local` writes) still require `--project` there.

Interfaces: global `--project ROOT` and `--socket PATH` flags; `Inventory { project_root?: string, kind: summary|projects|agents|worktrees, state?: running|suspended|broken|unknown }`; `ResolveAgent { agent_id, project_root?: string }`. Inventory returns observation time, scope, completeness, whole-scope counts, project availability, and requested flat records in deterministic order. Running counts derive from live session exit receivers; AI and terminal subtotals are separate. Legacy targeted requests with an empty project_root request daemon ownership resolution. Standalone shells have null ownership and support status/logs/input/attach/kill; resumable project operations return UNSUPPORTED_AGENT_OPERATION for them.

Global summary and list commands ignore PU_PROJECT_ROOT unless --project is supplied. Ordinary `pu status` answers for the whole machine from any cwd: a machine board assembled by the CLI with one per-project Status request per registered project (bounded concurrency, no new IPC), with `--project` narrowing to the single-project view and `--global` kept as a deprecated alias. Folder-inherent commands that fall back to the cwd refuse with the daemon's registered projects listed when the cwd is not served. Bulk operations retain project scope. `pu init` sends Init to the daemon so already-initialized projects also register. The CLI does not install global plugin files when connected to a custom socket.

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

See [Machines over SSH](machines.md) (MACH-003, MACH-006, MACH-008, MACH-020). `pu --machine <name> <command>` resolves the name as a `<machine>:<id>` address does (`crates/pu-core/src/mesh/machine_address.rs`): `local`, a mesh roster computer, or an SSH machine in `~/.pu/machines.json` (case-insensitive). A mesh computer, an enrolled SSH machine included, is reached through the local daemon's mesh session. Only a trusted SSH machine is reached by its raw forward; one neither enrolled nor trusted fails with `NOT_ENROLLED`. For a trusted machine:

- If the app's forward `~/.pu/machines/<id>/daemon.sock` answers `Health`, it is reused. Otherwise the CLI resolves the remote `$HOME` (`ssh -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none <host> 'printf %s "$HOME"'`), opens a private `ssh -N -L ~/.pu/machines/<id>/cli-<pid>.sock:<home>/.pu/daemon.sock` forward, waits up to 10s for it, and kills ssh and removes the socket when the command ends. Sockets left by CLI processes that died are swept on the next run.
- The daemon is never auto-started. A stopped daemon fails with ``daemon not running on <name>; start it with `pu machine start <name>` ``; a protocol mismatch or unreachable host fails too. No local daemon is ever started.
- Local paths are never sent: project-scoped commands require `--project <root on that machine>` (`PU_PROJECT_ROOT` and cwd are ignored); agent-targeted commands (`status --agent`, `kill --agent`, `send`, `attach`, `read`, `logs`, `bench`, `play`) resolve the agent by id on that daemon.
- `init`, `channel` and `gate` work on local files and reject `--machine`. `spawn --template` fetches the template from the machine's daemon (`GetTemplate`); `spawn --file` still reads the local file. `prompt list` never falls back to local templates.
- The global plugin freshness check is skipped, as for `--socket`.
- `PU_SSH` overrides the ssh binary (default `/usr/bin/ssh`); used by tests.
- Every ssh command passes `-o ConnectTimeout=10 -o TCPKeepAlive=yes`; the forward and the Windows relay also pass `-o ServerAliveInterval=15 -o ServerAliveCountMax=3` (MACH-017). An ssh failure is reported as `machine <name> (<host>) is unreachable over ssh: <ssh's message> — <SshFailureCause summary>` (MACH-018); `pu machine start` reports `failed to start the daemon on <name>: <ssh's message> — <summary>`.

Validation: `crates/pu-cli/tests/machines.rs` drives real CLI processes through a fake `PU_SSH` against an in-process daemon, including a stopped daemon (no local daemon started, no sockets left) and an unreachable host.

## Machine readiness check (`pu doctor`)

See [Machines over SSH](machines.md) (MACH-019) for the remote script's contract. Without `--machine`, `pu doctor` is the agent check above (it asks the local daemon, `agent_health`). `pu doctor --machine <name>` opens no daemon endpoint: it runs before `--machine` connects, so it works when the forward cannot open. It runs `ssh -G <host>`, a timed `ssh -T <batch options> <host> true` login, and, only if that login worked, one `ssh -T <batch options> <host> '/bin/sh -s'` with the check script on stdin. A pure `evaluate(report)` (`crates/pu-cli/src/commands/doctor.rs`) turns the results into findings, each `ok`, `warn` (with `fix`), `skipped` (with the reason) or `fail`.

- Exit status is 1 only when the login fails (ssh exit 255 or timeout); the report is still printed, then `machine <name> (<host>) could not be reached: <summary>`.
- `--json`: `{ machine, ssh_host, reachable, findings: [{ check, status, detail, fix? }] }`.
- A check that needs root and could not run through `sudo -n` is `skipped (needs sudo)`, never `ok`. A key the script did not print is `skipped`.

Validation: unit tests in `doctor.rs` evaluate fixture outputs; `tests/machines.rs` runs the real script through the fake ssh against stand-in `sshd`, `sudo`, `systemctl`, `ufw` and this build's `pu`, with and without sudo, and against an unreachable host.

## Daemon proxy (`pu daemon proxy`)

See [Machines over SSH](machines.md) (MACH-003). Clients that cannot `ssh -L` a Unix socket (the iPad app) open an SSH exec channel running `pu daemon proxy`; each channel is exactly one daemon connection carrying newline-delimited JSON.

- Connects to the daemon socket (`~/.pu/daemon.sock`, or `--socket`) and copies stdin to the socket and socket output to stdout byte-for-byte. Stdin EOF half-closes the socket's write side and the proxy keeps draining replies; the daemon closing the connection ends the proxy with exit 0, even while stdin is still open. Stdout is flushed before exit.
- Never starts a daemon: `daemon_ctrl::ensure_daemon` is not on this path. A missing or refusing socket exits 69 (`EX_UNAVAILABLE`) with ``error: cannot connect to the daemon at <socket> (<os error>); start it with `pu daemon start` `` on stderr.
- Stdout carries only daemon bytes. Every diagnostic goes to stderr, and the plugin freshness check is skipped so the proxy has no side work.
- Implemented in `crates/pu-cli/src/commands/daemon_proxy.rs`.

`pu daemon proxy --mux` is the multiplexed relay the Windows app holds one of per machine (MACH-013; wire contract in [machines.md](machines.md), Multiplexed relay). It writes `PUMUX 1\n`, checks the client's `PUMUX 1\n`, then serves frames: each channel `open` connects to the daemon socket (`--socket` honoured) and fails with reason 1 when none answers, instead of exiting 69. Never starts a daemon; stdout carries only the hello and frames, diagnostics go to stderr. Exits 0 when stdin closes, 1 on a wrong client version, a protocol error, or 60 s with nothing received. Server and client are `pu_transport::mux` (`serve`, `MuxClient`).

Validation: unit tests in `daemon_proxy.rs` relay 256 KiB both ways through an echo daemon, check half-close draining and daemon-side close; `crates/pu-cli/tests/daemon_proxy.rs` runs the real binary against a fake protocol daemon and the in-process `pu-engine` daemon (a `{"type":"health"}` line yields exactly the health response line) and against a missing socket (non-zero exit, empty stdout, no daemon started). For `--mux`, `crates/pu-transport/src/mux/` tests the codec bounds and a real client and server over in-memory pipes (200 concurrent channels, an 8 MiB round trip, an unread channel not blocking another, window overruns, channel limit, half-close, daemon close, and in virtual time a blackholed link ending in a ping timeout, a cut link, and the 60 s idle exit); `crates/pu-cli/tests/daemon_proxy.rs` runs the real `pu daemon proxy --mux` against the in-process daemon (four channels each get a health report), a missing daemon (`NoDaemon`, none started), a wrong client version (exit 1) and stdin closing (exit 0).

### Machine Home scope

`pu --home spawn --agent terminal` starts a managed terminal in the daemon account's home directory without Git. `pu --home status` lists Home sessions. Combine `--home` with `--machine <name>` to use the remote account's home directory instead. Session IDs work with the ordinary terminal and agent commands, and `--home` selects the Home scope for commands such as status, rename, bench and kill. Project `--root` remains the root of the selected project.
