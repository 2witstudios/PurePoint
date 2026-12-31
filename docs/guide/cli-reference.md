# CLI Reference

`pu` is the command-line interface to PurePoint. All commands support `--json` for machine-readable output.

## What a command covers

If your machines are in a [mesh](#mesh), `pu` treats them as one.

- **Commands that look** (`status`, `projects list`, `agents list`, `worktrees list`, `pulse`, `diff`, `watch`) cover every project on every machine, from any directory. The same repository on two machines is one project, and each row names its machine. `--project <root>` narrows to one project, on every machine that has it.
- **An agent or worktree ID works from anywhere**, with no machine or folder: `pu read ag-xxx`. This machine is asked first. If a command that changes something finds the ID on two machines, it does nothing and lists both; name one as `<machine>:<id>`. If the ID isn't found and a machine didn't answer, the error (`MACHINES_UNANSWERED`) names that machine.
- **`pu spawn` runs here**, unless `--at` names a machine.
- **`clean --all`, `kill --all` and `bench --all` act on one machine**: this one, or the one `--machine` names. Afterwards they say what the project still has on the others.
- **`--machine <name>` narrows any of these to one machine.** `local` is this one.

A machine that is offline, too old or refuses is named with the reason, and the rest is shown as usual. Commands that look wait 1 second for the other machines. `--timeout <1-30>` waits longer.

With `--json`, every row has `machine` (`{member_id, name, local}`) and machines that couldn't be asked are in `unanswered` (`[{machine, state, error}]`). The fields are the same with no mesh: `member_id` is `null`, `local` is `true` and `unanswered` is empty. Each project has `checkouts`, one for each machine that has it, with the folder there.

## Commands

| Command | Description |
|---|---|
| [`pu init`](#init) | Initialize a PurePoint workspace |
| [`pu spawn`](#spawn) | Spawn an agent in a new worktree |
| [`pu status`](#status) | Show every project's agents and worktrees, on every machine |
| [`pu bench`](#bench) | Suspend agents |
| [`pu play`](#play) | Resume a suspended agent |
| [`pu kill`](#kill) | Kill agents |
| [`pu attach`](#attach) | Attach to an agent's terminal |
| [`pu read`](#read) | Read native agent conversations |
| [`pu chat`, `wait`, `stop`, `approve`, `deny`, `answer`](chat-agents.md) | Work with chat agents |
| [`pu logs`](#logs) | Deprecated raw terminal diagnostics |
| [`pu send`](#send) | Send text or keys to an agent |
| [`pu mcp`](mcp.md) | Serve PurePoint's tools to a coding agent over MCP |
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
| [`pu skills`](#skills) | List the skills every agent gets, and settle conflicting copies |
| [`pu swarm`](#swarm) | Manage and run swarm compositions |
| [`pu workspace`](#workspace-pane-tab) | See your workspace in the app |
| [`pu pane`](#workspace-pane-tab) / [`pu tab`](#workspace-pane-tab) | Arrange panes and tabs in your workspace |
| [`pu sim`](#sim) | Show and drive a phone simulator |
| [`pu browser`](#browser) | Drive the project's tabs in the machine's browser |
| [`pu trigger`](#trigger) | Make a chat react when its turn ends or its pull request changes |
| [`pu gate`](#gate) | List, switch and run commit checks |
| [`pu push`](#push) | List, test and remove the devices this machine sends push notifications to |
| [`pu doctor`](#doctor) | Check each agent is installed, signed in and can chat, and warn about JS lockfiles above the project |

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

For a project on another machine in your mesh, name
it and its root there. That machine's daemon (v0.14 or newer) runs the same
conversion, and says when its startup recovery skipped any of the project's
agents. `--all` and `--parent` run on the owning host only.

```sh
pu --machine NAME --project PATH migrate-worktrees
pu --machine NAME --project PATH migrate-worktrees --apply
```

In the apps, a project that needs this conversion offers **Convert…** in its
context menu, on any machine.

## spawn

Spawn a supported agent as a chat in the project root or a worktree.

```sh
pu spawn [prompt] [options]
```

| Flag | Description |
|---|---|
| `prompt` | The prompt text (optional if `--template` or `--file` provided) |
| `-a, --agent <type>` | Agent type: claude, codex, opencode, terminal, or [another known agent](chat-agents.md#which-agents-work) that is installed. Without it: the agent the template or prompt file names, else `defaultAgent` in [config.yaml](configuration.md) (claude unless you change it) on the machine it runs on |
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
| `--trigger <preset>` | Add a [trigger preset](workflows/triggers.md#presets) to the new chat |
| `--at <machine>` | Where to run: `local`, or a machine in the mesh (its name or ID) (conflicts with `--machine`) |
| `--op-id <id>` | Repeat an earlier `--at` or `--machine` spawn by its operation ID: its answer comes back and nothing launches twice |
| `--no-publish` | With `--at <machine>`: don't put a base commit no remote branch contains into the hub's mirror first |
| `--json` | Machine-readable output |

With `--at <machine>` the agent runs on that machine, in its own checkout of this project (found by project ID), and needs a `spawn` grant there for this project. If it doesn't have the project yet, it is cloned there first, with that machine's own git sign-in, which needs the Manage grant. A new worktree starts at exactly the commit the base names here (`--base`, else the branch of the worktree you are in, else the main checkout's current branch), so the remote run sees what you see; `--base` may also be a full commit ID, the start itself. `--fetch` and `--allow-local-base` don't apply: that machine never starts from a branch tip it fetches by name. That machine uses the commit if it has it, else fetches it from its own copy of the project's remote, then from the hub's mirror. A commit that no remote branch here contains is first put into the hub's mirror, when the mesh has a hub (see [Mesh hub](mesh-hub.md#project-mirror)), so a mesh with no internet still works; `--no-publish` keeps it on this machine. If no source has it, the spawn is refused with `SOURCE_UNAVAILABLE` and nothing is created: push the commit first. It never falls back to a branch tip. Run from inside the checkout, `--at` needs no `--project`. If that machine is a Mac and keeps the project in a folder macOS guards (Desktop, Documents, Downloads, iCloud Drive or a removable volume), the CLI warns that its daemon may need access to it. A spawn whose connection drops, or whose machine is busy or unreachable, is retried once; one still running there is waited for (up to 10 minutes). If it still gets no answer, the CLI prints the flags to repeat it with (`--op-id <id> --base <commit>`): the machine answers a repeat from its record, and starts nothing twice, even if the branch here has moved since. Without `--at`, `pu spawn` runs here; the project's default location (see [`pu projects location`](#projects-location)) is what the apps' location picker starts from.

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
pu projects location <local|machine>       # set the default location
```

Lists this machine first, then each machine in the mesh, with its state, its checkout of this project (by project ID), and whether this machine's grants let it spawn there. The default is the project's last location, kept by the mesh hub for every machine and app in the mesh (the location New worktree last used, or the one set here by its key or name). A default that is no longer listed reads as `local`.

## status

Show every registered project's agents and worktrees, on every machine, from
any directory.

```sh
pu status [--project <root>] [--machine <name>] [--agent <id>] [--timeout <1-30>] [--json]
```

A totals line, then one section per project with its agents and worktrees. Pass
`--project <root>` for one project or `--agent <id>` for a single agent.
`--json` emits `{ "type": "machine_status", "machines": [...], "projects": [...],
"unanswered": [...] }` with each project's `checkouts`, `worktrees` and `agents`.

`pu --project <root> status` names the machine: its machine ID (`machine_id`
in JSON) and, on this machine, where its key is kept (`machine_key_backend`:
`secure-enclave`, `tpm` or `file`). A daemon whose identity needs re-enrolment
reports `machine_identity_error` instead.

In JSON, each agent also carries its current run, when the daemon keeps one:
`run_id`, `lifecycle` (`accepted`, `starting`, `running`, `exited`, `failed`,
`interrupted` or `unknown`), `control_epoch`, `session_revision` and
`lifetime_mechanism` (how the run is kept from outliving the daemon: `job` on
Windows; on Linux `cgroup` when the daemon's cgroup is delegated, otherwise
`tree-sweep`; `tree-sweep` on macOS). An `unknown` run is one a restarted
daemon could not confirm had stopped; it keeps its place against the run limit.

### The machines

With more than one machine, `pu status` first lists them, this one first.

Each row shows the machine's state (`self`, `ok`, `unreachable`, `timeout`,
`not_granted`, …), its operating system, agent count, protocol, load and member
ID. Run in a project with a git remote, it also shows whether each machine has it
(`cloned` or `not cloned`; `pu spawn --at` clones it when needed). The load
column reads `load 2.1/10 · mem 61% · 212 GB free · 3 agents`, adding
`on battery` and `building` (a heavy build holds its lock) when they apply. A
machine whose daemon is too old to report its load shows `—`. Each machine
is asked for its health, agents and load at the same time, within one deadline
(1 s, or `--timeout`).

In `--json`, each of `machines` has its full `stats` (MESH-LOAD): `cpu_count`,
`load_1m`, `mem_total_bytes`, `mem_used_bytes`, `disk_free_bytes`,
`disk_total_bytes` (the volume holding worktrees), `agents_running`,
`agents_resumable` and `agents_ending` (how many of those can be resumed after
the machine restarts, and how many end for good; absent from v0.19 and earlier, and while a
registered project there can't be read),
`heavy_builds_running`, `on_battery` (absent without a battery),
`agent_clis` (`[{name, installed}]`), `os` (`macos`, `linux` or `windows`) and
`sampled_at`. A machine that didn't report has no `stats`. In a project, each
machine also has `project_root`: the project's path there, or `null` when it is
not cloned (absent when the machine can't say). Agents read this to choose where to run heavy work,
then `pu spawn --at <machine>`; see the `pu` skill.

## bench

Suspend (bench) agents. Pauses the agent process.

```sh
pu bench [agent_id] [--all] [--json]
```

`--all` suspends the project's agents on this machine, or on the one `--machine` names, except the agent that runs it. Use `pu play` to resume.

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
| `--all` | Kill all the project's worktree agents on this machine, or on the one `--machine` names |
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

Retained native sources can be read after an agent stops. A terminal whose command has ended keeps its output (the last 1 MiB) readable until the agent or its worktree is removed, across a daemon restart too.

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
| `--steer` | Ask the adapter for explicit steering. On Claude chats this interrupts and sends next, but only for you: from an agent, or in a terminal that PurePoint runs, it is the same as an ordinary send. |
| `--no-enter` | Don't append Enter after text in terminals |
| `--keys <seq>` | Send control key sequence (e.g., `C-c`, `C-d`) |

Chat sends with `--json` print a durable receipt. Use `pu wait <agent_id> --request-id <id> --json` or `pu wait <agent_id> --turn <turn_id> --json` to follow that submission through the queue and check its outcome.

For Claude agents running in a terminal, delivery is confirmed against the agent’s screen: `pu send` (and the prompt given to `pu spawn`) returns success only once the complete text was submitted as one turn. If the input box never appears, the text does not fully arrive, or it is not submitted, the command fails with a non-zero exit and a `DELIVERY_FAILED` / `PROMPT_DELIVERY_FAILED` error. If Enter cleared the input box but the submitted turn was not seen on screen, `pu send` fails with `DELIVERY_UNCONFIRMED` instead: the prompt was probably submitted, so check the agent before sending it again. If the input box could not be read at all after Enter (the agent was redrawing), or it ended up empty while someone else was typing into the agent, it fails with `DELIVERY_UNKNOWN`: the prompt may have been submitted or may still be in the input box, so check the agent before doing anything else. No follow-up "nudge" (an empty `pu send`) is needed; sending one can submit a duplicate.

## wait

Wait for a chat's turn, or for the command a terminal was started with.

```sh
pu wait <agent_id> [--request-id <id> | --turn <id>] [--timeout <seconds>] [--json]
```

For a chat, the exit code says how the turn ended: see [Chat agents](chat-agents.md). For a terminal started with `pu spawn --command`, it is the command's own exit code, or:

| `state` with `--json` | Exit code | Meaning |
|---|---|---|
| `exited` | the command's | The command ended; `exit_code` has its code |
| `stopped` | 2 | The terminal was killed or suspended first |
| `uncertain` | 4 | The command ended, but no exit code was recorded |
| `timeout` | 124 | The command is still running |

A command can itself exit with 2, 4 or 124, so scripts that need to tell them apart should read `state`. A terminal without a command has no end to wait for, so `pu wait` refuses it. `--request-id` and `--turn` are for chats only.

## health

Check daemon health.

```sh
pu health [--json]
```

## audit

See what your agents did with PurePoint, and what other machines and devices did here.

```sh
pu audit                          # the newest 100 entries, oldest first
pu audit --about ag-1a2b3c4d      # what this agent did, and what was done to it
pu audit --since 12h --limit 500  # also 30m, 7d
pu audit --json
```

Each entry has the time, the agent, what it did and to what, and how it went. `--json` adds who started the agent, its run, the tool it called and how long it took. Your own commands aren't recorded, and neither is any message, path or output. An agent that looks at the same thing again and again is recorded once a minute.

PurePoint tells who is calling from the process, not from what it says. If a command is refused with `CALLER_REFUSED`, the agent it comes from has ended: open a new terminal.

## recover

Release an agent's runs that a daemon left `unknown` when it died: their processes could not be confirmed gone, so they still hold capacity. Each run is swept again; one the sweep confirms gone is marked `interrupted` and frees its capacity. `--mark-interrupted` releases every one of them whatever the sweep finds. Local only; a daemon too old to know the request says so.

```sh
pu recover <agent-id> [--mark-interrupted] [--json]
```

## mesh

A mesh is your machines and devices, admitted by one root key. `pu mesh create` makes the root on this machine, makes it the first admin, and prints a paper recovery key once: write it down and keep it offline. Admins sign the mesh policy with their own machine's key; the recovery key decides who the admins are. A machine joins with a code from a machine already in the mesh, and an admin approves it. A machine belongs to one mesh at a time.

```sh
pu mesh create [--name <mesh name>] [--json]
pu mesh status [--json]
pu mesh invite [--phone] [--json]        # a code for another machine to join with; --phone: a QR for a phone or tablet
pu mesh join <code> [--json]             # on the new machine: join, and wait for an admin
pu mesh pending [--json]                 # the machines, phones and tablets waiting for an admin
pu mesh approve <code shown|member> [--admin [--anyway]] [--json]
                                         # a phone or tablet also takes [--preset view|control|manage | --ops <list>] [--to <member>]
pu mesh refuse <code shown|member> [--json]
pu mesh confirm [<member ID>…] [--all] [--json]   # these may answer for you on this machine; without any: who can't yet
pu mesh unconfirm <member ID>… [--json]  # they may not, or not any more; they stay in the mesh
pu mesh leave [--forget-root]            # also cancels a join that is waiting
pu mesh grant --from <member|*computers|*devices> --to <member|*computers> --ops spawn,kill [--projects p-…] [--expires-at <unix seconds>]
pu mesh revoke <member> [--reason <text>] [--keep <members>] [--drop <members>] [--json]
pu mesh admin add <member> [--anyway] [--json]   # make another machine an admin
pu mesh admin remove <member> [--json]           # stop one being an admin; it stays in the mesh
pu mesh rename <member> <name> [--json]   # on an admin: the name every machine shows
pu mesh recover [--keep <members>] [--drop <members>] [--json]
                                         # make this machine an admin; reads the recovery key, not echoed
pu mesh restart <member> [--json]        # restart its daemon (an admin)
pu mesh update <member> [--version <v>] [--json]   # update it and wait; exits 1 if it fails
pu mesh wake <member> [--via <member>] [--json]
```

**Add a machine.** On any machine in the mesh, run `pu mesh invite`. It prints the whole command to run on the new machine, `pu mesh join <code>`. The code works once, for 15 minutes, and making another replaces it. It holds no key: what it proves is which mesh the new machine is joining, so nobody can send it to another one. The new machine then shows a short code such as `m-abc123` and waits. On an admin, `pu mesh pending` lists what is waiting: compare the short code, then `pu mesh approve m-abc123` or `pu mesh refuse m-abc123`. The join waits up to a day in the daemon, so you can stop the command or restart the machine. `pu mesh status` shows where it stands.

The two machines need to reach each other: on one network, or through the mesh's hub. A machine is a full member: it can use every machine in the mesh, and they can use it. `--preset`, `--ops` and `--to` are for phones and tablets, and `pu mesh approve` refuses them for a machine. A refused join says why, for example that the code expired, was used already, or was replaced by a newer one.

To add back a machine you removed with `pu mesh revoke`, use a new code. A removed machine's key is refused for good, so it makes a new one by itself and joins as a new member. If it never heard it was removed, `pu mesh join` says it is already in a mesh: run `pu mesh leave` on it first, then join with the code. A machine that only left keeps its key and its member ID, and comes back as what it was: `pu mesh pending` says so, and says when that is an admin.

**These are yours alone.** `pu mesh create`, `join`, `approve`, `admin add` and `recover` are refused to agents, and in PurePoint's own terminals, where an agent could type them too. A phone you let in can answer for you. Use the app, or a terminal outside PurePoint. While [Never ask me](your-tools.md#never-be-asked) is on, an agent without a role may do `join`, `approve` and `admin add` for you, though not from one of those terminals. `pu mesh status` and Settings › Machines & devices then show whom it let in, on the machine where it did.

**Say which are yours.** A phone or machine that you didn't let in on this machine can't answer the questions here that only you can answer, or turn on Never ask me. `pu mesh confirm` lists those, and `pu mesh confirm <ID>` confirms one. Nor can it add or change your tools and skills here. Confirming a machine covers its agents, and whatever others tell them there. `--all` shows the list and asks once for all of them; it leaves out those that an agent let in. After `pu mesh join` it asks by itself. `pu mesh unconfirm <ID>` takes it back, for a phone you gave away, say, and leaves it in the mesh; it isn't offered beside a question then either. Both are yours alone too: agents and PurePoint's terminals are refused, also while Never ask me is on.

**Make a machine an admin.** On the machine that made the mesh, or one where you used the recovery key, run `pu mesh admin add <member>`, or `pu mesh approve <code> --admin` when it joins. The new admin can approve, change and remove machines and devices, but can't make another admin. `pu mesh status` shows how each admin became one. It can approve joins once it has got a key from another admin, which happens by itself when one is in reach.

Update every machine, phone and tablet first. PurePoint asks the machines, and names those that are out of date or don't answer. `--anyway` goes ahead without the ones that don't answer. A machine whose PurePoint is out of date misses later changes, including removals, until you update it, and so does a phone or tablet, which isn't asked.

`pu mesh admin remove <member>`, on any admin, ends the role of an admin made that way. The machine stays in the mesh. Only the recovery key ends the role of the others.

**Use the recovery key.** `pu mesh recover` makes the machine you run it on an admin that can make others. It first lists the other admins and asks whether they stay admins. To decide for each, name them with `--keep` and `--drop` (IDs or names, comma-separated); it asks about any you leave out. A machine you drop stays in the mesh. `pu mesh revoke` with the recovery key asks the same.

**Add a phone or tablet.** `pu mesh invite --phone` shows a QR code to scan in the app within 5 minutes. Approve it the same way; without `--preset` it gets `manage`.

`pu status` shows a session's route as `direct` or `hub`. Just after a join, a machine that has not got the new mesh policy yet shows `not_listed`: it doesn't know the new machine yet, and will once the policy reaches it.

A change you sign on an admin (a grant, a new name, a revocation) spreads to the other machines by itself, with or without a hub. Each machine passes it on to every other it can reach, so the admin doesn't need to reach them all. One that is offline catches up when it reconnects.

If two admins make a change at the same moment, the two policies conflict. `pu mesh status` then shows a `policy conflict` line on the machines that have seen both. Machines that either admin revoked are refused there straight away. To settle it, make the missing change again on one admin machine. If nothing is missing, run the `pu mesh rename` command the line gives. That signs one policy with both admins' revocations, and it replaces the other two.

Only revocations are kept from both sides. A grant, a name or an `ungrant` signed from an older policy can be replaced by another admin's newer one without a conflict being shown, so check that they are still there after two admins have worked at once.

Machines may read each other's status, output and logs by default; every other operation needs a grant. Revoking a member stops it at once on every machine that has the new policy: its queued commands are refused, and the agents it controlled are released (they keep running). Revoke by member ID, or by a name only one member has (names are unique within a mesh). Revoking an admin that holds its role from the recovery key needs that key: `pu mesh revoke` asks for it, and the machine you type it on is an admin after. An admin that another admin made goes like any other member. The last admin can't be revoked. `pu mesh rename` gives a member (by ID or name) a new name: one word, without `:`, not `local`, and no other member's in any case. Every machine shows it once the new policy reaches it, and `<name>:<id>` addresses that use the old name stop resolving. A machine refuses a policy that drops a revocation it already has, so an admin's change made from an old copy never undoes one. The mesh is named after the machine that created it unless `--name` is given.

## daemon

Start, stop or supervise the daemon. Other commands start it automatically when needed. Started that way, it runs detached in its own session and outlives the terminal or SSH session that started it.

```sh
pu daemon start          # start if not running (through the service when installed)
pu daemon stop           # stop; running agents are suspended and resume on next start
pu daemon status         # health and service state
pu daemon install [--now]  # run as a user service (systemd on Linux, launchd on macOS); --now also starts it
pu daemon uninstall      # remove that service
```

`install` supervises the default socket (`~/.pu/daemon.sock`) only, so it can't be combined with `--socket`. The service restarts the daemon after a crash, but not after `pu daemon stop`. On Linux, also run `sudo loginctl enable-linger $USER` so it runs without a login session. See [Run PurePoint on a Linux server](linux-server.md).

## pulse

Each project's agent runtimes and git stats, on every machine.

```sh
pu pulse [--project <root>] [--timeout <1-30>] [--json]
```

Plain `pu pulse` covers every registered project from any directory (one
section each, totals first). `--project` narrows to one project's pulse.

## diff

Show git diffs across agent worktrees, for every project on every machine by default.

```sh
pu diff [--project <root>] [--worktree <id>] [--stat] [--timeout <1-30>] [--json]
```

| Flag | Description |
|---|---|
| `--project <root>` | Narrow to one project |
| `--worktree <id>` | Diff a specific worktree |
| `--stat` | Show file summary instead of full diff |

## watch

Live TUI dashboard across every project on every machine by default.

```sh
pu watch [--project <root>] [--interval <ms>] [--timeout <1-30>]
```

Default refresh: 800ms for one project, 2000ms for all. Each machine is read at
its own pace: one that stops answering keeps its last rows, marked as old,
while it is asked again. Alt-screen mode. Press `Ctrl+C` to exit.

Shows a summary bar, then per project: root agents and worktree lanes
with status, elapsed time, and prompt preview.

## clean

Remove worktrees, kill their agents, and delete branches.

```sh
pu clean [--worktree <id>] [--all] [--json]
```

`--all` removes the project's worktrees on this machine, or on the one `--machine` names, then says which ones the project still has on other machines and the command that removes them.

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

## role

Limit what an agent may do. See [Roles](roles.md).

```sh
pu role list                # built in, the project's and this machine's
pu role show reviewer       # what it allows
pu role approve fixer       # allow it as its file is now; shows what changed
pu computer                 # what agents may do with the apps on this computer
pu computer ask             # or: off, full; only on Linux, outside PurePoint
pu computer never-ask on    # agents send, pay, publish and submit without asking you; or: off
pu computer rule never delete       # a rule for every agent; also with --app or --site
pu computer remove cr-7k2m9x1a      # take a rule back, also an Always or a Never
pu whose                    # agents that PurePoint doesn't know who is behind
pu whose --not-mine ag-1a2b # these aren't yours: don't ask about them again
pu spawn "review PR 42" --role reviewer
```

Each change to a role's file has to be approved again. Only you can do that: `approve` is refused from an agent, another machine, and a terminal inside PurePoint.

**Which agents are yours?** PurePoint notes who started each agent and told it something. Where it has no note, or lost it, the agent works as before, but can't act for you while Never ask me is on, or add or change your tools and skills. `pu whose` lists these agents, and `pu status` says when there are any. With `--not-mine` you say that some aren't yours: they stay as they are, and you aren't asked about them again, but you can change it where you say which are yours. That one is yours, no command can say, because an agent could run it too. Say it in the app under Settings › Computer use, or on your iPhone or iPad once it is confirmed on that machine: under Devices, or on the machine's page. For a Linux machine that is the only way. Without one of them, start a new agent there. Only you can answer, never an agent.

**On a Mac or a Windows PC, use the app** to approve a role or change `pu computer`: a terminal is refused, because an agent can start a program that looks as if you had. Looking works everywhere, and so does `pu computer rule never …` without `--until`, which only takes away.

## tool

MCP servers and programs of your own that every agent gets. See [Your own tools](your-tools.md).

```sh
pu tool list                                        # on every machine
pu tool show <name>                                 # with its guide and what it offers
pu tool add <name> --url <address> [--header NAME]  # a server on the web
pu tool add <name> [--env NAME] -- <command...>     # a server started here
pu tool add <name> --program -- <command...>        # any program
pu tool change <name> [--rename <name>] [...]       # what you don't give stays
pu tool fetch <name> <SECRET> -- <command...>       # a command prints it at each start; asks first (--yes: not); --stop ends that
pu tool on|off|remove|try <name>
pu tool import [<name>...]                          # from Claude Code, Codex and OpenCode
pu tool sign-in <name> [--no-browser]
pu tool sign-out <name>
pu tool call <name>__<tool> '<json>'                # or: <program> -- <args...>
```

`add` and `change` also take `--guide <file>`, `--time-limit <seconds>`, `--per-chat` and `--bound`. Values of the named variables and headers are taken from your environment or asked for, never from the command line. `list`, `show`, `import` and `call` take `--json`. `--machine <name>` before `tool` picks the machine; without it, a new server on the web goes to the mesh's hub and anything else stays here.

## agent

Manage saved agent definitions.

```sh
pu agent list [--project <root>] [--json]
pu agent show <name> [--project <root>] [--json]
pu agent create <name> [--agent-type <type>] [--template <name>] [--inline-prompt <text>] [--command <cmd>] [--role <name>] [--tags <csv>] [--scope local|global] [--json]
pu agent delete <name> [--scope local|global] [--json]
```

`list` is machine-wide by default (globals once, locals per project);
`--scope global` on `create`/`delete` needs no project.

## skills

The skills every agent gets, whatever its harness: PurePoint's built-ins, yours in `~/.agents/skills`, and the current project's in `.agents/skills` ([Skills](../product/skills.md)).

```sh
pu skills [list] [--json]
pu skills conflicts [--json]
pu skills resolve <id> <current|source|purepoint> [--json]
```

`conflicts` lists skills whose copies differed when the harness folders were merged: the copy agents use now (`current`) and each parked copy by where it was found (`agents`, `claude`, `codex`), or your skill holding a built-in's name (`purepoint`). `resolve` keeps the one you name and deletes the others.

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

Drive the headless browser on the daemon's machine. All its projects share one browser and its sign-ins; each sees only its own tabs, which it shares with browser panes in the app. See [Browser](../product/browser.md).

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

`sign-in` reopens the machine's browser as a visible window, on the same profile, for sites the headless browser can't sign in to: Google, passkeys and password managers. With `--tab`, that tab's page moves to the window; without an address, it opens the page that needs the sign-in (for Google, the site page that led there), else the tab's own page. The person signs in there and clicks Done in the pane, or you run `sign-in --done` from the same project. Closing the window ends the sign-in too, but on Windows and Linux it can lose a session cookie set in the last second. Every project's tabs then come back with the same ids and the same sign-ins, so a person signs in once per machine. While the window is open, every project's `pu browser` commands fail with `BROWSER_SIGNING_IN`: retry when the person has finished. Only `tabs` and `sign-in` still work. A tab you tried to close closes when the sign-in ends, unless it is used again before. On a machine without a display it fails with `BROWSER_NO_WINDOW`. If the browser does not close or start again when the sign-in ends, `--done` fails and says so, and every project's tabs are closed: open them again.

When a page needs that window, `open`, `show`, `tabs` and `snapshot` say so. Agents: show the person the page and ask them to click **Sign In…** in its pane, on the machine the project runs on (panes on other machines, iPhones and iPads don't have the button). Never ask for a password or a code.

While a person drives the tab from a pane (`control human`, or Take Control in the app), page actions fail with `BROWSER_HUMAN_DRIVING`; `snapshot`, `screenshot` and `console` still work.

The browser is Chrome, Chromium, Edge or Brave on the daemon's machine; set `PU_BROWSER` in the daemon's environment to choose one. Screenshots are saved on the daemon's machine (default `~/.pu/browser/screenshots/`). With `--machine`, pass `--project` and an absolute screenshot path.

## sim

Show and drive a phone simulator on the daemon's machine: an iOS simulator (a Mac with Xcode) or an Android emulator (an Android SDK with an emulator and a phone image). See [Simulator](../product/simulator.md).

```bash
pu sim list
pu sim open [<name>] [--platform ios|android] [--no-show]
pu sim snapshot
pu sim tap <ref|label|x,y> [--hold <ms>]
pu sim type <ref|label|x,y|focused> <text|-> [--submit]
pu sim swipe <x,y> <x,y> [--duration <ms>]
pu sim scroll up|down|left|right [<0-1>]
pu sim press <key>                          # Enter, Backspace, Tab, ArrowDown, a
pu sim button home|back|app-switcher|lock|volume-up|volume-down|shake   # back and volume are Android only
pu sim wait <text> [--gone] [--timeout <ms>]
pu sim screenshot [<path>]
pu sim record start [<path>] | record stop
pu sim install <.app|.ipa|.apk>
pu sim apps | launch <app> [--relaunch] | terminate <app>
pu sim open-url <address>
pu sim logs [<app>] [-n <lines>]
pu sim rotate [--left | portrait|portrait-upside-down|landscape-left|landscape-right]
pu sim appearance light|dark
pu sim text-size small|default|large|extra-large|accessibility
pu sim location <latitude,longitude>|clear
pu sim permission grant|revoke|reset <permission> <app>
pu sim push <app> <file|->                  # iOS only
pu sim control human|agent
pu sim close | shutdown
```

`open` without a name gives PurePoint's own simulator, made the first time. One agent has it until it closes it, exits or leaves it unused for ten minutes. Another command without `--sim` means the one this agent opened. The first open on a Mac downloads about 200 MB, and a first boot can take minutes; the pane shows how far it is.

`snapshot` prints the screen as an outline. Act on the refs in it (`e5`), and take another after the screen changes. Where Android does not say whether a field's text is typed or its hint, the value is marked `(maybe its hint)`. Points are those of the upright screen.

`type <target> -` reads the text from standard input, less the last line break, so it is in no process list or shell history. Nothing prints it. The screen's outline may still show it, as the app does. `wait --gone` returns once the text is no longer on the screen.

A permission is `camera`, `microphone`, `photos`, `contacts`, `calendar`, `location` or `notifications`. `revoke` answers no for good, and `reset` makes the app ask again. The phone may end a running app whose permission changes. A notification is a JSON file such as `{"aps":{"alert":"Hello"}}`; what an app does with it depends on its permission for notifications.

While a person drives, actions fail with `SIM_HUMAN_DRIVING`; `snapshot`, `screenshot` and `logs` still work. Files are saved on the daemon's machine and never replace one that is there.

## trigger

Make a chat react when its turn ends or its pull request changes. How they work is in [Triggers](workflows/triggers.md).

```sh
pu trigger list [<agent>] [--json]
pu trigger add <agent> --on <event> (--send <text> | --prompt <name> | --run <command>) [options] [--json]
pu trigger add <agent> --preset <name> [--json]
pu trigger pause|resume|remove <agent> <trigger> [--json]
pu trigger subscribe|dismiss [<agent>] [--json]
pu trigger done [--json]
pu trigger stuck "<reason>" [--json]
```

`list` shows your own chat's triggers when an agent runs it without one, headed by its pull request. `subscribe` accepts the offer to follow that pull request: the daemon makes sure Checks fail, Review or comment and Merge conflict each have a trigger that is on, switching on its own or adding them (each every time), so running it twice changes nothing. `dismiss` declines it. An agent runs `done` and `stuck` about the loop running in its own chat (`PU_AGENT_ID`).

| Flag of `add` | Description |
|---|---|
| `--on <event>` | `turn-finished`, or a [pull request event](workflows/triggers.md#pull-request-events): `checks-failed`, `checks-passed`, `review`, `conflict`, `closed` |
| `--send <text>` | Send this text |
| `--prompt <name>` | Send a saved prompt, copied now. Fill it in with `--var KEY=VALUE` (repeatable) |
| `--run <command>` | Run a command; its output is sent if it fails |
| `--on-fail-prompt <name>` | With `--run`: a saved prompt to send above the output |
| `--timeout <time>` | With `--run`: `90s`, `15m` or `1h` (default 10 minutes) |
| `--repeat <how>` | `once` (default), `every`, `until-passes` (with `--run`) or `until-done` (with a message) |
| `--limit <n>` | The most rounds of a loop, 1 to 100 (default 3 for `until-passes`, 20 for `until-done`) |
| `--preset <name>` | Add a preset's triggers instead |

### trigger preset

```sh
pu trigger preset list [--json]
pu trigger preset show <name> [--json]
pu trigger preset create <name> --on <event> … [--description <text>] [--scope local|global] [--json]
pu trigger preset delete <name> [--scope local|global] [--json]
```

`create` takes the flags of `add` and saves one trigger; edit the file to add more. `list` includes files with a mistake, and says what it is.

## gate

List a project's [commit checks](workflows/commit-checks.md), turn them on or off on this machine, or run them.

```sh
pu gate list [--json]
pu gate on|off <before-commit|before-push> <command> [--json]
pu gate pre-commit|pre-push [--project-root <path>]
```

`pre-commit` and `pre-push` run the checks that are on and exit 1 if one fails. The Git hooks PurePoint installs call them.

## Working on another machine

An agent or worktree ID needs nothing more: `pu send ag-xxx "continue"` finds its machine. To run any daemon command on one machine, use the global `--machine <name>` flag (not combinable with `--socket`). It takes the same names as a `<machine>:<id>` address: `local` for this machine, or a mesh machine's name or member ID.

```sh
pu --machine studio agents list --json
pu --machine studio --project /Users/me/code/app spawn "fix the build" --name fix
pu --machine studio attach ag-xxx
```

- Your own daemon carries the request to that machine, and that machine decides whether the mesh policy allows it.
- It never starts a daemon on the other machine.
- Project commands need `--project` with the project's path on that machine; your current directory is not used. `spawn` and `swarm run` start a new worktree at the commit that machine's checkout is at. To start `spawn` from another commit, pass `--base` with a full commit ID. `spawn --template` uses that machine's template and needs a `get_template` or `conversation_submit` grant there (Control and Manage include it). Agent commands find the agent by ID on that machine.
- Commands that work with files on this machine, such as `init`, `gate pre-commit` and `mesh`, cannot be used with `--machine`.

See [Reliable machine connections](reliable-machine-connections.md) if a machine keeps going offline.

## push

The iPhones and iPads this machine's daemon sends [push notifications](push-notifications.md) to. Apps register themselves; these commands list, test and remove them. Needs daemon protocol 22 or later.

```sh
pu push devices [--json]              # devices, the events each wants, previews, last result
pu push test <device-id> [--json]     # one test push now, no retries: sent, gone, retry or failed
pu push remove <device-id> [--json]   # stop pushing to a device
```

To send with your own APNs key instead of the relay, see [Send with your own APNs key](push-notifications.md#send-with-your-own-apns-key).

## doctor

List each configured agent: whether it is installed, its version, whether it is signed in, and whether it can open as a chat. It runs only quick, passive commands such as `--version`, and never a command set in the project's own `.pu/config.yaml`, which it only looks up on `PATH`. See [Chat agents](chat-agents.md).

```sh
pu doctor [--json]
```

It then looks for a JS lockfile (`pnpm-lock.yaml`, `package-lock.json`, `yarn.lock`, `bun.lock`, `bun.lockb`) in every folder above the project and above each of its worktrees, up to and including your home folder. Next.js takes the highest folder holding one as its root and Turbopack watches that whole tree, so a stray `~/pnpm-lock.yaml` can make a dev server index your entire home folder. A lockfile inside the checkout is fine.

- A lockfile above the project is a `warn` naming the folder and file, reported once. Fix: remove it, or pin `turbopack.root` (and `outputFileTracingRoot`) to the app folder in `next.config`.
- Worktrees live outside the project (`~/.pu/worktrees/<project>-<hash>/<id>`), so no lockfile of the main checkout is above them. When `worktrees.dir` puts them inside the checkout, the main checkout's lockfile is above every worktree; that is reported once as a `note`: set `worktrees.dir` to a folder outside the checkout, or pin `turbopack.root` in each Next.js app you run from a worktree.
- `--json` adds `lockfiles: [{ check, status, detail, fix? }]` with `status` one of `ok`, `warn`, `note`. It does not run with `--machine`, since it reads this machine's folders.
