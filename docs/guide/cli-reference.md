# CLI Reference

`pu` is the command-line interface to PurePoint. All commands support `--json` for machine-readable output.

## Commands

| Command | Description |
|---|---|
| [`pu init`](#init) | Initialize a PurePoint workspace |
| [`pu spawn`](#spawn) | Spawn an agent in a new worktree |
| [`pu status`](#status) | Show the machine board: every project's agents and worktrees |
| [`pu bench`](#bench) | Suspend agents |
| [`pu play`](#play) | Resume a suspended agent |
| [`pu kill`](#kill) | Kill agents |
| [`pu attach`](#attach) | Attach to an agent's terminal |
| [`pu read`](#read) | Read native agent conversations |
| [`pu chat`, `wait`, `stop`, `approve`, `deny`, `answer`](chat-agents.md) | Work with chat agents |
| [`pu logs`](#logs) | Deprecated raw terminal diagnostics |
| [`pu send`](#send) | Send text or keys to an agent |
| [`pu health`](#health) | Check daemon health |
| [`pu recover`](#recover) | Release an agent's runs a dead daemon left `unknown` |
| [`pu mesh`](#mesh) | Make or join a mesh, grant operations, revoke members |
| [`pu daemon`](#daemon) | Start, stop or supervise the daemon |
| [`pu pulse`](#pulse) | Workspace overview at a glance |
| [`pu diff`](#diff) | Show git diffs across worktrees |
| [`pu watch`](#watch) | Live dashboard |
| [`pu clean`](#clean) | Remove worktrees and branches |
| [`pu migrate-worktrees`](#migrate-worktrees) | Preview or apply the one-time v0.14.0 worktree manifest conversion |
| [`pu prompt`](#prompt) | Manage saved prompt templates |
| [`pu agent`](#agent) | Manage saved agent definitions |
| [`pu swarm`](#swarm) | Manage and run swarm compositions |
| [`pu workspace`](#workspace-pane-tab) | See your workspace in the app |
| [`pu pane`](#workspace-pane-tab) / [`pu tab`](#workspace-pane-tab) | Arrange panes and tabs in your workspace |
| [`pu browser`](#browser) | Drive the project's browser |
| [`pu schedule`](#schedule) | Manage scheduled tasks |
| [`pu trigger`](#trigger) | Manage event-driven triggers |
| [`pu gate`](#gate) | Evaluate git hook gates |
| [`pu machine`](#machine) | Manage machines reachable over SSH (`--machine`) |
| [`pu push`](#push) | List, test and remove the devices this machine sends push notifications to |
| [`pu doctor`](#doctor) | Check each agent is installed, signed in and can chat, and warn about JS lockfiles above the project; or a machine for settings that drop connections |

## init

Initialize a PurePoint workspace. Creates `.pu/` with manifest and config.

```sh
pu init [--json]
```

## migrate-worktrees

Convert version 1 project manifests to the format introduced by PurePoint
v0.14.0. Upgrade PurePoint, its CLI and its daemon on the owning host first.
Stop any older app or daemon that can still write the manifests before applying.
Run the preview, review its results, then add `--apply`.

```sh
pu migrate-worktrees --all
pu migrate-worktrees --all --apply

pu --project PATH migrate-worktrees
pu --project PATH migrate-worktrees --apply
```

`--all` selects projects from the host's default local registry. Omit both `--all` and `--project` to
select a single project from its root. The original v0.14.0 CLI supports the
single-project commands. For one project, repeat `--parent CHILD=PARENT` to
override inferred parents by worktree ID. Use `--parent CHILD=root` to keep one
at the project level.

The command leaves the daemon's running state alone. A compatible daemon can
read converted worktrees immediately. If saved agents or held messages need
startup recovery, quit and reopen the desktop app once after the entire batch,
or run `pu daemon stop` followed by `pu daemon start` once on a standalone host.
A preview leaves recovery unchanged. An already-converted result confirms the
manifest format. If recovery from an earlier conversion is still pending, finish
it with that same one-time relaunch after the batch. If it already ran, you're done.
See [Nested worktrees and pull requests](workflows/nested-worktrees.md#upgrade-projects-from-before-v0140).

For a project on another computer in your mesh, or a trusted SSH machine, name
it and its root there. That computer's daemon (v0.14 or newer) runs the same
conversion, and says when its startup recovery skipped any of the project's
agents. `--all` and `--parent` run on the owning host only.

```sh
pu --machine NAME --project PATH migrate-worktrees
pu --machine NAME --project PATH migrate-worktrees --apply
```

In the apps, a project that needs this conversion offers **Convert…** in its
context menu, on any computer.

## spawn

Spawn a supported agent as a chat in the project root or a worktree.

```sh
pu spawn [prompt] [options]
```

| Flag | Description |
|---|---|
| `prompt` | The prompt text (optional if `--template` or `--file` provided) |
| `-a, --agent <type>` | Agent type: claude (default), codex, opencode, terminal |
| `-n, --name <name>` | Worktree name (becomes branch `pu/{name}`) |
| `-b, --base <branch>` | Base branch for a top-level checkout, or the same branch as an explicit parent |
| `--parent-worktree <id>` | Create a child from this managed worktree |
| `--top-level` | Create a top-level checkout even when running inside a worktree |
| `--root` | Spawn in project root, no worktree (conflicts with `--worktree`) |
| `-w, --worktree <id>` | Add agent to existing worktree (conflicts with `--root`) |
| `--template <name>` | Use a saved prompt template (conflicts with `--file`) |
| `--file <path>` | Read prompt from a file (conflicts with `--template`) |
| `--command <cmd>` | Run a command in a terminal |
| `--chat` | Request chat mode for a supported agent |
| `--terminal` | Use the agent’s terminal interface |
| `--var KEY=VALUE` | Variable substitution (repeatable) |
| `--no-auto` | Launch the bare agent command, ignoring configured launch args (project and machine); `--agent-args` still apply |
| `--agent-args <args>` | Extra flags passed to the agent CLI |
| `--plan` | Launch in the agent’s plan/architect mode |
| `--no-trigger` | Disable event triggers for this agent |
| `--trigger <name>` | Bind an idle trigger to this agent (conflicts with `--no-trigger`) |
| `--at <location>` | Where to run: `local`, a computer in the mesh (its name or ID), or a registered SSH machine (conflicts with `--machine`) |
| `--op-id <id>` | Repeat an earlier `--at` spawn by its operation ID: its answer comes back and nothing launches twice |
| `--no-publish` | With `--at <computer>`: don't put a base commit no remote branch contains into the hub's mirror first |
| `--json` | Machine-readable output |

With `--at <computer>` the agent runs on that computer, in its own checkout of this project (found by project ID; the project must be registered there), and needs a `spawn` grant there for this project. A new worktree starts at exactly the commit the base names here (`--base`, else the current branch), so the remote run sees what you see; `--base` may also be a full commit ID, the start itself. `--fetch` and `--allow-local-base` don't apply: that computer never starts from a branch tip it fetches by name. That computer uses the commit if it has it, else fetches it from its own copy of the project's remote, then from the hub's mirror. A commit that no remote branch here contains is first put into the hub's mirror, when the mesh has a hub (see [Mesh hub](mesh-hub.md#project-mirror)), so a mesh with no internet still works; `--no-publish` keeps it on this computer. If no source has it, the spawn is refused with `SOURCE_UNAVAILABLE` and nothing is created: push the commit first. It never falls back to a branch tip. Run from inside the checkout, `--at` needs no `--project`. If that computer is a Mac and keeps the project in a folder macOS guards (Desktop, Documents, Downloads, iCloud Drive or a removable volume), the CLI warns that its daemon may need access to it. A spawn whose connection drops, or whose computer is busy or unreachable, is retried once; one still running there is waited for (up to 10 minutes). If it still gets no answer, the CLI prints the flags to repeat it with (`--op-id <id> --base <commit>`): the computer answers a repeat from its record, and starts nothing twice, even if the branch here has moved since. Without `--at`, `pu spawn` runs here; the project's default location (see [`pu projects location`](#projects-location)) is what the apps' location picker starts from.

### Examples

```sh
pu spawn "fix the auth bug" --name fix-auth
pu spawn "refactor tests" --agent codex --name refactor
pu spawn --root "research the codebase"
pu spawn --root --agent terminal
pu spawn --root --agent terminal --command "npm run dev"
pu spawn --template code-review --var BRANCH=main
pu spawn --file prompt.md --name task1
pu spawn "review code" --plan --name review
pu spawn "fix the flaky test" --at studio --name flaky
```

### projects location

```sh
pu projects location [--json]               # where this project's new worktrees can go
pu projects location <local|computer>       # set the default location
```

Lists this computer first, then each computer in the mesh, with its state, its checkout of this project (by project ID), and whether this computer's grants let it spawn there. The default is the project's last location, kept by the mesh hub for every computer and app in the mesh (the location New worktree last used, or the one set here by its key or name). A default that is no longer listed reads as `local`.

## status

Show the machine board: every registered project's agents and worktrees, from
any directory.

```sh
pu status [--project <root>] [--agent <id>] [--json]
```

Plain `pu status` answers for the whole machine: a totals line, then one
section per project with its agents and worktree lanes. Pass `--project <root>`
for one project's report or `--agent <id>` for a single agent; agent IDs
resolve on the daemon, so no cd or `--project` is needed. `--global` is a
deprecated alias of the machine view. `--json` emits
`{ "type": "machine_status", "projects": [...] }` with each project's
`worktrees` and `agents`.

`pu --project <root> status` names the computer: its machine ID (`machine_id`
in JSON) and, on this computer, where its key is kept (`machine_key_backend`:
`secure-enclave`, `tpm` or `file`). A daemon whose identity needs re-enrolment
reports `machine_identity_error` instead.

In JSON, each agent also carries its current run, when the daemon keeps one:
`run_id`, `lifecycle` (`accepted`, `starting`, `running`, `exited`, `failed`,
`interrupted` or `unknown`), `control_epoch`, `session_revision` and
`lifetime_mechanism` (how the run is kept from outliving the daemon: `job` on
Windows; on Linux `cgroup` when the daemon's cgroup is delegated, otherwise
`tree-sweep`; `tree-sweep` on macOS). An `unknown` run is one a restarted
daemon could not confirm had stopped; it keeps its place against the run limit.

## bench

Suspend (bench) agents. Pauses the agent process.

```sh
pu bench [agent_id] [--all] [--json]
```

When using `--all`, the invoking agent may also be suspended. Use `pu play` to resume.

## play

Resume a suspended agent.

```sh
pu play <agent_id> [--json]
```

## kill

Kill agents.

```sh
pu kill [options]
```

| Flag | Description |
|---|---|
| `--agent <id>` | Kill a specific agent (exclusive with `--worktree`, `--all`) |
| `-w, --worktree <id>` | Kill all agents in a worktree (exclusive with `--all`) |
| `--all` | Kill all worktree agents |
| `--include-root` | Also kill root agents (requires `--all`) |
| `--json` | Machine-readable output |

By default, `--all` preserves root agents (point guards). Add `--include-root` to kill everything.

## attach

Attach to an agent's terminal for interactive use.

```sh
pu attach <agent_id>
```

Press `Ctrl+C` to detach without killing the agent.

## read

Read the exact native conversation for Claude, Codex, OpenCode or configured Pi. Terminal workers return labeled terminal text.

```sh
pu read <agent_id> [--limit <records>] [--since <cursor>] [--session <exact-id>] [--json]
```

Default limit: 50 records; range: 1–200. JSON includes source metadata and `next_cursor`; use it with `--since` for incremental reads. On stale cursors, restart without `--since`. Missing identity or unsupported data fails explicitly. `--session` persists an explicitly verified native session binding; never select the newest transcript by timestamp.

Retained native sources can be read after an agent stops. Reaped terminal captures are unavailable.

For a [chat agent](chat-agents.md), `pu read` returns its conversation, and `pu read <agent_id> --follow` keeps printing each item as it finishes.

## logs

Deprecated raw PTY diagnostics. Use `pu read` for conversation monitoring.

```sh
pu logs <agent_id> [--tail <bytes>] [--json]
```

Default tail: 500 bytes. Increase for more context: `--tail 5000`.

## send

Send a conversation message or terminal input. Chat messages queue while a turn runs. For chats, `--keys C-c` interrupts a turn, and `--no-enter` has no effect.

```sh
pu send <agent_id> [text] [--request-id <id>] [--queue | --steer] [--no-enter] [--keys <sequence>] [--json]
```

| Flag | Description |
|---|---|
| `text` | Text to send (appends Enter by default) |
| `--request-id <id>` | Provide a chat idempotency key. Reuse it with the identical payload to reconcile a lost receipt. |
| `--queue` | Wait for the current chat turn to finish before sending. |
| `--steer` | Ask the adapter for explicit steering. On supported Claude chats, this interrupts and sends next. |
| `--no-enter` | Don't append Enter after text in terminals |
| `--keys <seq>` | Send control key sequence (e.g., `C-c`, `C-d`) |

Chat sends with `--json` print a durable receipt. Use `pu wait <agent_id> --request-id <id> --json` or `pu wait <agent_id> --turn <turn_id> --json` to follow that submission through the queue and check its outcome.

For Claude agents running in a terminal, delivery is confirmed against the agent’s screen: `pu send` (and the prompt given to `pu spawn`) returns success only once the complete text was submitted as one turn. If the input box never appears, the text does not fully arrive, or it is not submitted, the command fails with a non-zero exit and a `DELIVERY_FAILED` / `PROMPT_DELIVERY_FAILED` error. If Enter cleared the input box but the submitted turn was not seen on screen, `pu send` fails with `DELIVERY_UNCONFIRMED` instead: the prompt was probably submitted, so check the agent before sending it again. If the input box could not be read at all after Enter (the agent was redrawing), or it ended up empty while someone else was typing into the agent, it fails with `DELIVERY_UNKNOWN`: the prompt may have been submitted or may still be in the input box, so check the agent before doing anything else. No follow-up "nudge" (an empty `pu send`) is needed; sending one can submit a duplicate.

## health

Check daemon health.

```sh
pu health [--json]
```

## recover

Release an agent's runs that a daemon left `unknown` when it died: their processes could not be confirmed gone, so they still hold capacity. Each run is swept again; one the sweep confirms gone is marked `interrupted` and frees its capacity. `--mark-interrupted` releases every one of them whatever the sweep finds. Local only; a daemon too old to know the request says so.

```sh
pu recover <agent-id> [--mark-interrupted] [--json]
```

## mesh

A mesh is your computers and devices, admitted by one root key. `pu mesh create` makes the root on this computer, makes it the first admin, and prints a paper recovery key once: write it down and keep it offline. Admins sign the mesh policy with their own computer's key; the recovery key decides who the admins are. Joining is the one approval on the joining computer: it pins the mesh root and prints the mesh ID and the root's fingerprint. A computer belongs to one mesh at a time.

```sh
pu mesh create [--name <mesh name>] [--json]
pu mesh status [--json]
pu mesh join --ssh <machine> [--json]    # on an admin: enrol a registered SSH machine (`pu machine add`)
pu mesh join --request > req.json        # offline: on the admin, `pu mesh sign req.json > bundle.json`
pu mesh join --bundle bundle.json
pu mesh leave [--forget-root]
pu mesh grant --from <member|*computers|*devices> --to <member|*computers> --ops spawn,kill [--projects p-…] [--expires-at <unix seconds>]
pu mesh revoke <member> [--reason <text>] [--push-ssh <host>…] [--json]
pu mesh policy push --ssh <host>… [--json]
pu mesh policy apply <file> | --stdin
pu mesh recover                          # make this computer an admin; reads the paper key, not echoed
pu mesh restart <member> [--json]        # restart its daemon (an admin)
pu mesh update <member> [--version <v>] [--json]
pu mesh wake <member> [--via <member>] [--json]
```

`pu mesh join --ssh <machine>` runs on an admin. Your SSH login to the machine is the proof that you control it, so there is no prompt: the machine sends a join request signed by its own key, the admin signs it (the audit log records it), and the machine joins. The machine then records the member ID it joined as, and `--machine <name>` reaches it through mesh sessions, with SSH as one of their routes: when no direct or hub route answers, the session runs over `ssh <host> pu mesh relay`, still end-to-end TLS with that computer, under the mesh policy. `pu status --mesh` shows a session's route as `direct`, `hub` or `ssh`.

Computers may read each other's status, output and logs by default; every other operation needs a grant. Revoking a member stops it at once on every computer that has the new policy: its queued commands are refused, and the agents it controlled are released (they keep running). Revoke by member ID, or by a name only one member has (names are unique within a mesh). Revoking an admin also takes it out of the admins, which needs the paper recovery key: `pu mesh revoke` asks for it. The last admin can't be revoked. To add an admin, run `pu mesh recover` on that computer. A computer refuses a policy that drops a revocation it already has, so an admin that signed from an old copy must pull the newest policy first. The mesh is named after the computer that created it unless `--name` is given. With `--json`, the per-member push lines go to stderr.

## daemon

Start, stop or supervise the daemon. Other commands start it automatically when needed. Started that way, it runs detached in its own session and outlives the terminal or SSH session that started it.

```sh
pu daemon start          # start if not running (through the service when installed)
pu daemon stop           # stop; running agents are suspended and resume on next start
pu daemon status         # health and service state
pu daemon install [--now]  # run as a user service (systemd on Linux, launchd on macOS); --now also starts it
pu daemon uninstall      # remove that service
pu daemon proxy [--mux]  # relay stdin/stdout to the daemon for SSH clients (used by the apps)
```

`install` supervises the default socket (`~/.pu/daemon.sock`) only, so it can't be combined with `--socket`. The service restarts the daemon after a crash, but not after `pu daemon stop`. On Linux, also run `sudo loginctl enable-linger $USER` so it runs without a login session. See [Run PurePoint on a Linux server](linux-server.md).

`proxy` is what the iPad and Windows apps run over SSH; you don't run it yourself. It never starts the daemon. Plain `proxy` carries one daemon connection; `--mux` carries all of an app's connections to the machine over one SSH session, so a network blip doesn't make every pane log in again at once.

## pulse

Machine pulse: per-project agent runtimes and git stats, labeled by project.

```sh
pu pulse [--project <root>] [--json]
```

Plain `pu pulse` covers every registered project from any directory (one
section each, totals first). `--project` narrows to one project's pulse.

## diff

Show git diffs across agent worktrees, for every project by default.

```sh
pu diff [--project <root>] [--worktree <id>] [--stat] [--json]
```

| Flag | Description |
|---|---|
| `--project <root>` | Narrow to one project |
| `--worktree <id>` | Diff a specific worktree |
| `--stat` | Show file summary instead of full diff |

## watch

Live TUI dashboard across every project by default.

```sh
pu watch [--project <root>] [--interval <ms>]
```

Default refresh: 800ms for one project, 2000ms machine-wide (each tick fans
out one Status request per project). Alt-screen mode. Press `Ctrl+C` to exit.

Shows a machine summary bar, then per project: root agents and worktree lanes
with status, elapsed time, and prompt preview.

## clean

Remove worktrees, kill their agents, and delete branches.

```sh
pu clean [--worktree <id>] [--all] [--json]
```

## prompt

Manage saved prompt templates.

```sh
pu prompt list [--project <root>] [--json]
pu prompt show <name> [--project <root>] [--json]
pu prompt create <name> --body <text> [--description <desc>] [--agent <type>] [--scope local|global] [--json]
pu prompt delete <name> [--scope local|global] [--json]
```

`list` is machine-wide by default: a "Global" section once, then each
project's locals under its name. `--scope global` on `create`/`delete` needs
no project; `show` resolves global definitions from any directory.

## agent

Manage saved agent definitions.

```sh
pu agent list [--project <root>] [--json]
pu agent show <name> [--project <root>] [--json]
pu agent create <name> [--agent-type <type>] [--template <name>] [--inline-prompt <text>] [--command <cmd>] [--tags <csv>] [--scope local|global] [--json]
pu agent delete <name> [--scope local|global] [--json]
```

`list` is machine-wide by default (globals once, locals per project);
`--scope global` on `create`/`delete` needs no project.

## swarm

Manage and run swarm compositions.

```sh
pu swarm list [--project <root>] [--json]
pu swarm show <name> [--project <root>] [--json]
pu swarm create <name> --roster AGENT:ROLE:QTY [--worktrees <n>] [--worktree-template <tpl>] [--include-terminal] [--scope local|global] [--json]
pu swarm delete <name> [--scope local|global] [--json]
pu swarm run <name> [--var KEY=VALUE] [--json]
```

The `--roster` flag is repeatable. Format: `agent_def_name:role:quantity`.
`list` is machine-wide by default; `--scope global` on `create`/`delete` needs
no project; `run` stays project-bound.

## workspace, pane, tab

See and arrange the PurePoint app's workspace. A workspace is one sidebar row: panes side by side, each a stack of tabs showing a chat, terminal, page or file.

```sh
pu workspace [--all]
pu pane split [p<id>] [--below]
pu pane close p<id>
pu pane focus [p<id>] [--direction left|right|up|down]
pu tab open [--in p<id>] [--new-pane right|below] [--agent <id>]
pu tab select t<id>
pu tab move t<id> --to p<id> [--index <n>]
pu tab move t<id> --new-pane right|below
pu tab close t<id>
```

Every command takes `--workspace <id>` and `--json`.

Commands act on your own workspace: the one that holds the chat of the agent running the command (`PU_AGENT_ID`). Without an agent, they act on the workspace on screen. `--workspace` names another one (ids from `pu workspace --all`).

`pu workspace` prints an outline. Panes are `p<id>`, in reading order, with where each sits and whether it has focus. Tabs are `t<id>`, with what each shows and who opened it; `▸` marks the tab a pane shows. The first line says whether the person is looking at the workspace, and if not, where they are. `--all` also lists the project's other workspaces.

Pane and tab refs need their prefix (`p2`, `t4`). A pane left out means the pane showing your chat. `--index` is 1-based.

The app applies each command and answers with one sentence about what happened, then the workspace afterwards. When the app refuses (a split that would leave panes under 480pt wide or 240pt tall, or a fourth pane) or a pane or tab does not exist, the command prints the reason and exits 1. Commands never move the person's focus or switch their screen, except `pane focus`. With no app showing the project, they fail with `NO_APP`; with no answer in 5 seconds, with `NO_ANSWER`.

## browser

Drive the project's headless browser, which runs on the daemon's machine and is shared with browser panes in the app. See [Browser](../product/browser.md).

```sh
pu browser open [<url>]
pu browser show [<url>]
pu browser tabs
pu browser close
pu browser goto <url>
pu browser back | forward | reload
pu browser snapshot
pu browser click <ref>
pu browser type <ref|focused> <text> [--submit]
pu browser press <key>                      # Enter, Tab, Escape, ArrowDown, Control+a
pu browser scroll up|down|left|right [<px>]
pu browser screenshot [<path>] [--full-page]
pu browser console [--clear]
pu browser eval <expression>
pu browser wait [--text <text>] [--timeout <ms>]
pu browser control human|agent
pu browser sign-in [<url>] [--done]
```

Every subcommand takes `--tab <id>` (default: the tab used last) and `--json`. Bare addresses get a scheme: `localhost:3000` and other local hosts become `http://`, anything else `https://`.

`snapshot` prints the page as an indented accessibility outline. Links, buttons, fields and other interactive elements carry `[ref=eN]`; pass that ref to `click` and `type`. Refs last until the next snapshot or page load. `type` replaces the element's contents.

`open` loads a page off screen, for your own checks. `show` puts a page in front of the person in your workspace: it brings the page forward if it is already shown, else adds a tab to a pane that already shows your pages, else opens a new pane to the right of your chat, else adds a tab beside your chat. It never moves the person's focus. Without an address, `show` shows the `--tab` page (default: the last). With an address, both reuse a page you already have open at that address (reloading it) instead of opening another. A local file (`./index.html`, `~/designs/x/index.html`) opens as a `file://` URL.

`sign-in` reopens the project's browser as a visible window on this computer, on the same profile, for sites the headless browser can't sign in to: Google, passkeys and password managers. The person signs in there and closes the window, or you run `sign-in --done`. The headless browser then has the same sign-ins. While the window is open, page actions fail with `BROWSER_SIGNING_IN`. On a machine without a display it fails with `BROWSER_NO_WINDOW`. Agents: ask the person to sign in this way when a site refuses the headless browser.

While a person drives the tab from a pane (`control human`, or Take Control in the app), page actions fail with `BROWSER_HUMAN_DRIVING`; `snapshot`, `screenshot` and `console` still work.

The browser is Chrome, Chromium, Edge or Brave on the daemon's machine; set `PU_BROWSER` in the daemon's environment to choose one. Screenshots are saved on the daemon's machine (default `~/.pu/browser/screenshots/`). With `--machine`, pass `--project` and an absolute screenshot path.

## schedule

Manage scheduled tasks.

```sh
pu schedule list [--project <root>] [--json]
pu schedule show <name> [--project <root>] [--json]
pu schedule create <name> --start-at <datetime> --trigger <type> [options] [--json]
pu schedule delete <name> [--scope local|global] [--json]
pu schedule enable <name> [--json]
pu schedule disable <name> [--json]
```

`list` is machine-wide by default (globals once, locals per project);
`--scope global` on `create`/`delete` needs no project; `show`, `enable` and
`disable` resolve global schedules from any directory.

### Create options

| Flag | Description |
|---|---|
| `--recurrence <type>` | none (default), hourly, daily, weekdays, weekly, monthly |
| `--start-at <datetime>` | Start time (RFC 3339 or YYYY-MM-DDTHH:MM:SS) |
| `--trigger <type>` | Trigger: agent-def, swarm-def, inline-prompt |
| `--trigger-name <name>` | Name of agent def or swarm def |
| `--trigger-prompt <text>` | Prompt text for inline-prompt trigger |
| `--agent <type>` | Agent type for inline-prompt (default: claude) |
| `--var KEY=VALUE` | Variable substitution (repeatable) |
| `--root` | Spawn in project root |
| `--name <name>` | Worktree name (required when not `--root`) |
| `--scope local\|global` | Definition scope |

## trigger

Manage event-driven triggers.

```sh
pu trigger list [--project <root>] [--json]
pu trigger show <name> [--project <root>] [--json]
pu trigger create <name> --on <event> [--inject <text>] [--gate <cmd>] [--scope local|global] [--json]
pu trigger delete <name> [--scope local|global] [--json]
```

`list` is machine-wide by default (globals once, locals per project);
`--scope global` on `create`/`delete` needs no project; `show` resolves global
triggers from any directory.

| Flag | Description |
|---|---|
| `--on <event>` | Event: agent_idle, pre_commit, pre_push |
| `--inject <text>` | Text to inject (repeatable, creates sequence steps) |
| `--gate <cmd>` | Gate command (repeatable, creates gate-only steps) |
| `--description <text>` | Trigger description |

### trigger assign

Assign a trigger to an idle agent.

```sh
pu trigger assign <agent_id> <trigger_name> [--json]
```

## gate

Evaluate git hook gates. Called by git hooks installed in worktrees.

```sh
pu gate <event> [--project-root <path>]
```

Events: `pre-commit`, `pre-push`.

## machine

Work with PurePoint daemons on other computers you can reach over SSH. Machines are stored in `~/.pu/machines.json`.

```sh
pu machine list [--json]
pu machine add <name> <ssh_host> [--json]   # ssh_host: ~/.ssh/config alias or user@host[:port]
pu machine remove <name> [--json]           # the machine's daemon and agents keep running
pu machine status [<name>] [--json]         # running, busy, stopped, incompatible or unreachable; a running daemon's machine_id
pu machine start <name>                     # runs `pu health` on the machine over ssh
pu machine trust <name> [--off] [--json]    # trusted SSH: a raw forward of its daemon socket, full authority
```

Run any daemon command on a machine with the global `--machine <name>` flag (not combinable with `--socket`). `--machine` takes the same names as a `<machine>:<id>` address: `local`, a computer in your mesh, or a registered SSH machine. An SSH machine is reached one of two ways:

- **Enrolled into the mesh** (`pu mesh join --ssh <name>`): it is that mesh computer, and its requests run under the mesh policy, with SSH as one route.
- **Trusted SSH** (`pu machine trust <name>`): the CLI forwards the machine's own daemon socket over SSH, so every request runs with full authority, as if typed on that machine.

A machine that is neither is refused with `NOT_ENROLLED`, naming both commands. The name `local` always means this computer and cannot name a machine.

```sh
pu --machine studio agents list --global --json
pu --machine studio --project /Users/me/code/app spawn "fix the build" --name fix
pu --machine studio attach ag-xxx
```

- For a trusted machine, the CLI uses the app's SSH forward if it is live, otherwise opens its own for the command and closes it afterwards.
- It never starts a daemon automatically, on the machine or locally. If the machine's daemon is stopped, run `pu machine start <name>`.
- Project commands need `--project` with the project's path on that machine; your current directory is not used. Agent commands find the agent by id on that machine.
- `init`, `channel` and `gate` work on local files and cannot be used with `--machine`.
- `PU_SSH` overrides the ssh binary (default `/usr/bin/ssh`).
- Every ssh command passes `-o ConnectTimeout=10 -o TCPKeepAlive=yes`. When one fails, the error gives ssh's message and what it means, e.g. "The server refused the login (rate limit or MaxStartups)". See [what the connection errors mean](reliable-machine-connections.md#what-the-connection-errors-mean).

## push

The iPhones and iPads this machine's daemon sends [push notifications](push-notifications.md) to. Apps register themselves; these commands list, test and remove them. Needs daemon protocol 22 or later.

```sh
pu push devices [--json]              # devices, the events each wants, previews, last result
pu push test <device-id> [--json]     # one test push now, no retries: sent, gone, retry or failed
pu push remove <device-id> [--json]   # stop pushing to a device
```

To send with your own APNs key instead of the relay, see [Send with your own APNs key](push-notifications.md#send-with-your-own-apns-key).

## doctor

With no `--machine`, list each configured agent: whether it is installed, its version, whether it is signed in, and whether it can open as a chat. It runs only quick, passive commands such as `--version`, and never a command set in the project's own `.pu/config.yaml`, which it only looks up on `PATH`. See [Chat agents](chat-agents.md).

```sh
pu doctor [--json]
```

It then looks for a JS lockfile (`pnpm-lock.yaml`, `package-lock.json`, `yarn.lock`, `bun.lock`, `bun.lockb`) in every folder above the project and above each of its worktrees, up to and including your home folder. Next.js takes the highest folder holding one as its root and Turbopack watches that whole tree, so a stray `~/pnpm-lock.yaml` can make a dev server index your entire home folder. A lockfile inside the checkout is fine.

- A lockfile above the project is a `warn` naming the folder and file, reported once. Fix: remove it, or pin `turbopack.root` (and `outputFileTracingRoot`) to the app folder in `next.config`.
- Worktrees live outside the project (`~/.pu/worktrees/<project>-<hash>/<id>`), so no lockfile of the main checkout is above them. When `worktrees.dir` puts them inside the checkout, the main checkout's lockfile is above every worktree; that is reported once as a `note`: set `worktrees.dir` to a folder outside the checkout, or pin `turbopack.root` in each Next.js app you run from a worktree.
- `--json` adds `lockfiles: [{ check, status, detail, fix? }]` with `status` one of `ok`, `warn`, `note`. It does not run with `--machine`, since it reads this computer's folders.

With `--machine`, check a registered machine for settings that make connections drop, and print the exact fix for each. It changes nothing on either machine.

```sh
pu doctor --machine <name> [--json]
```

- On this computer: the options your ssh config sets for the host (`ssh -G`), and how long a `BatchMode=yes` login takes (a warning above 3 s).
- On the machine, in one login: sshd's `MaxStartups`, `MaxSessions`, `ClientAliveInterval`/`ClientAliveCountMax` and `TCPKeepAlive` (from `sshd -T`), whether fail2ban or sshguard is running, any `ufw limit` rule on ssh, whether the machine can sleep (macOS `pmset`, Linux sleep targets), whether `pu` is installed and supports `pu daemon proxy --mux`, and whether the daemon answers. It never starts the daemon.
- Each line is `ok`, `warn` with a `fix:` line, or `skip` with the reason. `sshd -T` and `ufw status` need root; when `sudo -n` needs a password they are reported as `skipped (needs sudo)`, never as passing.
- A Windows machine has no `/bin/sh`, so only the checks on this computer and the login run.
- Exits 1 only when the login fails, after reporting why. `--json` prints `{ machine, ssh_host, reachable, findings: [{ check, status, detail, fix? }] }` with `status` one of `ok`, `warn`, `skipped`, `fail`.

See [Reliable machine connections](reliable-machine-connections.md).
