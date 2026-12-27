# PurePoint (`pu`) — CLI Reference

Spawn parallel AI coding agents in isolated git worktrees. Each agent gets its own branch, terminal, and working directory.

## What a command covers

```bash
pu status --json                                 # every project on every machine
pu projects list --json                          # known projects
pu agents list --state running --json            # flat live-agent records
pu worktrees list --json                         # flat worktrees with owning project
pu status --agent ag-xxx --json                  # an ID is found on whichever machine has it
pu --project /absolute/project spawn "fix bug" --name fix
pu --project /absolute/project init              # initialize/register, including existing projects
pu skills                                        # the skills every agent gets (PurePoint's, yours, the project's)
```

`status`, `projects list`, `agents list`, `worktrees list`, `pulse`, `diff` and `watch` cover every project on every machine in the mesh, from any directory. The same repository on two machines is one project, and rows name their machine. `--project` narrows to one project on every machine, `--machine` to one machine (`local` is this one). A machine that can't be asked is listed in `unanswered` with the reason, and never fails the command; they wait 1 second for the others, or `--timeout` seconds.

Commands that take an agent or worktree ID need no machine or folder. This machine is asked first, then the others. A command that changes something refuses an ID that is on two machines and lists both: name one with `<machine>:<id>`. `MACHINES_UNANSWERED` means no machine that answered has the ID, and names the ones that didn't.

`spawn` runs here unless `--at` names a machine. `clean --all`, `kill --all` and `bench --all` act on one machine, this one or `--machine`'s, and say what the project still has on the others (`left_elsewhere` in `kill` and `bench` JSON, stderr with `clean --json`).

Commands that act on a project resolve --project first, then PU_PROJECT_ROOT, then cwd. `pu agent` manages saved definitions; `pu agents` queries instances. `--socket PATH` selects another daemon.

Inventory responses contain a compact summary plus projects and the requested flat records. Check `complete` and per-project errors before treating totals as exhaustive. `running` counts daemon-owned live processes; `running_ai_agents` excludes terminals and `running_terminals` counts them separately. Suspended, broken and unknown states are separate. Unknown means persisted state has no matching owned session and has not been reconciled. Agent-state filters only filter records; summary counts cover the entire scope. Standalone shells have null project_root and support status/logs/send/attach/kill. Queries omit full prompts and logs and perform no git diff scans. No manifest discovery is required by callers.

## Other machines in the mesh

```bash
pu mesh status                                    # this machine's mesh, if it is in one
pu send ag-xxx "continue"                         # an agent, on whichever machine it is
pu send studio:ag-xxx "continue"                  # the one on studio
pu --machine studio agents list --json            # any daemon command, on that machine alone
pu --machine studio --project /root/there spawn "fix bug" --name fix
pu spawn "fix bug" --name fix --at studio         # this project's checkout there, from the same base commit
```

A machine is named by its mesh name or member ID; `local` is this one. Requests go through this machine's daemon, and grants decide what is allowed there. With `--machine` (conflicts with `--socket`), project commands need `--project <root on that machine>`; cwd and PU_PROJECT_ROOT are ignored. `init`, `gate` and `mesh` reject `--machine`.

Add a machine to the mesh (its machines then reach each other without SSH):

```bash
pu mesh invite                                    # on a machine in the mesh: prints `pu mesh join <code>`, good once, for 15 minutes
pu mesh join <code>                               # on the new machine: shows a short code, waits for an admin
pu mesh pending                                   # on an admin: what is waiting
pu mesh approve m-abc123                          # or refuse; compare the short code first
```

Only the person can make a mesh, join one, approve a phone or machine, or make an admin: give them the command to run in a terminal outside PurePoint, or point them to Settings › Machines & devices.

## Status Model

Agents have two observable states:

| Status | Meaning |
|---|---|
| `running` | Process alive — agent is working or awaiting input |
| `broken` | Process exited or gone. `exit_code` says how: `0` is done (`pu status` shows `done`), another code failed (`failed (exit N)`), none means it ended without one (`broken`: lost with a daemon) |

## Agent Lifecycle Rules

**When operating as an agent, follow these rules:**

1. **Never clean up existing agents or worktrees unless the user explicitly asks.** When given a task, spawn ADDITIONAL agents/worktrees. Do not remove existing ones first.
2. **Never run `pu kill` preemptively.** Only kill agents the user specifically asks you to stop.
3. **Prefer targeted kills.** Use `pu kill --agent <id>` or `pu kill --worktree <id>` for specific cleanup. Avoid `pu kill --all`.
4. **`pu kill --all` preserves root agents** (point guards/conductors). Use `--include-root` only if the user explicitly requests it.
5. **Check status before spawning.** Run `pu status --json` to see what exists. Add alongside it — don't replace it.
6. **You cannot kill yourself.** The CLI refuses to kill the calling agent's own process.

## Commands

### Spawn agents

Chat is the default for supported agents, including swarm agents. Use `--terminal` for a terminal or `--chat` to override an agent’s terminal setting. `--command` runs in a terminal.
```bash
pu spawn "fix the auth bug" --name fix-auth              # worktree + agent
pu spawn "refactor tests" --name refactor --agent codex   # use codex
pu spawn "run the dev server" --root                      # root agent (no worktree)
pu spawn --root --agent terminal                          # plain terminal
pu spawn --template code-review --var BRANCH=main         # from saved prompt
pu spawn --file path/to/prompt.md --name task1            # from file
pu spawn "prompt" --name fix-auth --json                  # machine output
pu spawn "prompt" --name task --plan                      # agent starts in plan mode
pu spawn "prompt" --name check --role reviewer             # limited to what the role allows (`pu role list`)
```

### Check status
```bash
pu status                          # every machine: state, load, agents and worktrees
pu status --agent ag-xxx           # single agent
pu status --json                   # machine-readable, with each machine's full `stats`
pu status --machine local          # this machine alone
```

With more than one machine, `pu status` shows a load column such as `load 2.1/10 · mem 61% · 212 GB free · 3 agents` (plus `on battery`, `building`), or `—` for a machine too old to report it. In `--json`, each of `machines` has `stats`, which holds `cpu_count`, `load_1m` (load average in CPUs; on Windows, CPU busy fraction × cores), `mem_total_bytes`, `mem_used_bytes`, `disk_free_bytes`, `disk_total_bytes` (the volume holding worktrees), `agents_running`, `heavy_builds_running` (0 or 1), `on_battery` (absent without a battery), `agent_clis` (`[{name, installed}]`), `os` (`macos`, `linux` or `windows`) and `sampled_at`. Run in a project, each machine also has `project_root`: its path there, or `null` when that machine has yet to clone it (absent when it can't say). Use it to pick a machine for heavy work, then `pu spawn --at <machine>` (see "Choosing a machine for heavy work" in SKILL.md).

### The person's own tools
```bash
pu tool list                                              # MCP servers and programs every agent gets, on every machine
pu tool show <name>                                       # its guide and what it offers
pu tool call <name>__<tool> '{"key": "value"}'            # or: pu tool call <program> -- <args>
pu tool add <name> --url https://… [--header NAME]        # a server on the web
pu tool add <name> [--env NAME] [--guide FILE] -- <cmd>   # a server started here; with --program, any program
pu tool try <name>                                        # start it again and see whether it works
```

`change`, `on`, `off` and `remove` do what they say. Values of `--env` and `--header` names, `import` and `sign-in` are the person's to give.

### Read agent output
```bash
pu read <agent_id>                         # latest 50 conversation records
pu read <agent_id> --limit 100 --json      # bounded page (1–200), source and next_cursor
pu read <agent_id> --since CURSOR --json   # next records; retain the returned next_cursor
pu read <agent_id> --session EXACT_ID     # explicitly bind a known native session
pu logs <agent_id> --tail 2000            # deprecated raw PTY diagnostics only
```

Use `pu read` for conversation monitoring. Claude, Codex, OpenCode and configured Pi use native records; terminal workers return explicitly labeled terminal text. Preserve `source_kind` and error metadata when interpreting JSON. If a cursor is stale, start a fresh read without `--since`. A pending source may not have written a complete record yet; retry later. Missing identity, unavailable sources and unsupported schemas are errors, not an invitation to select the newest transcript or treat raw PTY bytes as conversation history. Use `--session` only with a verified exact native ID; it persists the binding for that agent.

Use `pu read <agent_id> --follow` for live chat activity. After `pu send <agent_id> "message" --json --request-id <id>`, use `pu wait <agent_id> --request-id <id> --json` to monitor that exact submission, even when other work is queued. For a lost reply, repeat the identical send with the same ID. An uncertain receipt calls for checking the conversation before a fresh send. Reserve `pu logs` for raw PTY diagnostics.

### Send input to agents
```bash
pu send <agent_id> "fix the auth bug too"   # follows up in a chat or submits terminal text
pu send <agent_id> "run this after" --queue # wait for a distinct next chat turn
pu send <agent_id> "text" --no-enter        # type without Enter in terminals
pu send <agent_id> --keys "C-c"             # interrupt a chat turn or send Ctrl+C
```

Chat accepts only `--keys C-c`. Use `pu read` to see the conversation, `pu wait` to wait for the turn, and `pu status --agent <id>` to see its activity.

### Wait for a command
```bash
pu spawn --root --agent terminal --command "cargo test -p api" --json   # prints the agent_id
pu wait <agent_id> --timeout 1800 --json    # {"state": "exited", "exit_code": 0}
pu read <agent_id>                          # its output
```

`pu wait` exits with the command's own exit code. It exits 2 if the terminal was stopped first, 4 if the command ended without a recorded code and 124 on a timeout; `state` in the JSON (`exited`, `stopped`, `uncertain`, `timeout`) tells those from a command that exits with the same number. A terminal without a command has no end to wait for, so `pu wait` refuses it.

### Kill agents
```bash
pu kill --agent <agent_id>                    # kill one agent
pu kill --worktree <wt_id>                    # kill all agents in worktree
pu kill --all                                 # kill worktree agents (preserves root/point guard agents)
pu kill --all --include-root                  # kill everything including root agents
pu kill --agent <agent_id> --json             # machine output
```

### Clean up worktrees
```bash
pu clean --worktree <wt_id>              # remove worktree, kill its agents, delete branch
pu clean --all                           # remove all worktrees
pu clean --all --json                    # machine output
```

### Bench and play (suspend/resume)
```bash
pu bench <agent_id>                # suspend one agent
pu bench --all                     # suspend active project agents, excluding the managed caller
pu play <agent_id>                 # resume a benched agent
```

### Workspace overview
```bash
pu pulse                           # agents, runtimes, git stats at a glance
pu pulse --json                    # machine-readable
pu watch                           # live dashboard (refreshes every 800ms)
pu watch --interval 2000           # custom refresh interval
```

### Diffs
```bash
pu diff                            # git diff across all agent worktrees
pu diff --worktree <wt_id>         # diff a specific worktree
pu diff --stat                     # file summary instead of full diff
pu diff --json                     # machine-readable
```

### Triggers

A trigger makes one chat act when its turn finishes: send a message, or run a check and send its output back if it fails.

```bash
pu trigger add <agent-id> --on turn-finished --send "/simplify"
pu trigger add <agent-id> --on turn-finished --run "cargo test" --repeat until-passes --limit 5
pu trigger add <agent-id> --on turn-finished --prompt <name> --var KEY=VALUE --repeat until-done
pu trigger list [<agent-id>]                 # yours without an ID
pu trigger pause|resume|remove <agent-id> <trigger-id>
```

`--repeat`: `once` (default), `every`, `until-passes` (3 rounds) or `until-done` (20 rounds); `--limit` changes the rounds. Triggers run in list order, one turn at a time, and a loop holds the ones below it. A check has 10 minutes unless you set `--timeout`.

**In a loop yourself?** Its messages say so. Run `pu trigger done` when all of the work is finished, or `pu trigger stuck "<reason>"` if you can't go on: that pauses the loop and notifies the person. `done` can't end an `until-passes` loop; its check does.

**Presets** are saved lists of triggers in `.pu/triggers/` (`--scope local`, default) or `~/.pu/triggers/` (`--scope global`):

```yaml
# .pu/triggers/ship-it.yaml
name: ship-it
triggers:
  - on: turn_finished
    send: { text: "/simplify" }
  - on: turn_finished
    run: "cargo test"
    timeout: 15m
    repeat: until_passes
```

```bash
pu trigger preset list                       # invalid files are listed with the reason
pu trigger add <agent-id> --preset ship-it
pu spawn "Build the login page" --chat --trigger ship-it
```

### Commit checks

Commands that must pass before Git commits or pushes, listed in the project's `.pu/config.yaml`:

```yaml
commitChecks:
  beforeCommit: ["cargo fmt --check"]
  beforePush: [{ run: "cargo clippy", timeout: 10m }]
```

Each is off on a machine until the person turns it on there. Don't turn one on or off unless they ask.

```bash
pu gate list                                    # the checks, and which are on
pu gate on|off before-commit "cargo fmt --check"
pu gate pre-commit                              # run those that are on (or pre-push)
```

If a commit or push is refused, fix what the output shows and try again.

### Agent and swarm definitions
```bash
pu agent list                      # list agent definitions
pu agent show <name>               # show agent definition
pu agent create <name> --agent-type claude --template review  # create
pu agent delete <name>             # delete agent definition
pu swarm list                      # list swarm definitions
pu swarm show <name>               # show swarm definition
pu swarm create <name> --worktrees 3 --roster "reviewer:review:3"  # create
pu swarm delete <name>             # delete swarm definition
pu swarm run <name>                # run a swarm
```

### Browser
The project has one headless browser on this machine, shared with the person's browser pane in the app. Use it to check pages you build (`localhost` is this machine) and for web tasks.
```bash
pu browser open localhost:3000          # open a page off screen, for your own checks
pu browser snapshot                     # page outline; interactive elements carry [ref=eN]
pu browser click e3                     # click by ref from the latest snapshot
pu browser type e5 "hello" --submit     # replace a field's text, then press Enter
pu browser press Escape                 # keys and chords: Enter, Tab, Shift+Tab, Control+a
pu browser scroll down 800
pu browser wait --text "Saved"          # wait for text (default 10 s)
pu browser screenshot                   # PNG path on this machine; read it to see the page
pu browser console                      # console messages, exceptions and dialogs
pu browser eval "document.title"        # run JavaScript, print the value
pu browser goto /path | back | forward | reload
pu browser tabs                         # --tab <id> targets a tab; default is the last used
```
Re-run `snapshot` after the page changes: refs do not survive navigation. `BROWSER_HUMAN_DRIVING` means the person took control of the tab in their pane; wait and retry rather than working around it.

### Simulator
A phone simulator on this machine, shared with the person's simulator pane. One agent has it at a time.
```
pu sim list                            # simulators, and which kinds this machine can run
pu sim open                            # start PurePoint's own, take it and show it (--platform android, --no-show)
pu sim snapshot                        # screen outline; each line carries [ref=eN]
pu sim tap e3                          # or a label ("Sign in") or a point (120,400); --hold 800
pu sim type e5 "hello" --submit        # replace a field's text, then press Return
pu sim type e5 - < secret.txt          # text from standard input; it is never printed
pu sim scroll down                     # also: swipe 200,600 200,200
pu sim button home                     # app-switcher, lock, shake; on Android also back, volume-up, volume-down
pu sim wait "Saved"                    # wait for text (default 10 s); --gone until it is no longer there
pu sim install build/App.app           # .app or .ipa on iOS, .apk on Android
pu sim launch com.example.app --relaunch
pu sim logs com.example.app -n 100     # default: the app in front
pu sim screenshot                      # PNG path on this machine; read it to see the screen
pu sim record start | record stop      # an MP4
pu sim rotate [--left]                 # a quarter turn; or name one: landscape-left
pu sim appearance dark | open-url <address>
pu sim text-size accessibility         # small, default, large, extra-large, accessibility
pu sim location -33.861,151.209        # or clear
pu sim permission grant camera com.example.app   # or revoke, reset; microphone, photos, contacts, calendar, location, notifications
pu sim push com.example.app push.json  # {"aps":{"alert":"Hello"}}, or - for standard input (iOS only)
pu sim close                           # let go of it; it turns off by itself once idle
```
Take a new `snapshot` after the screen changes. `SIM_HUMAN_DRIVING` means the person took over; wait and retry. `SIM_IN_USE` means another agent has it. Name one of the person's own simulators only when they ask for it.

### Showing work in the app
```bash
pu workspace                            # your workspace: panes p1.., tabs t1.., who opened them, where the person is
pu workspace --all                      # also list the project's other workspaces
pu browser show localhost:3000          # show a page to the person (also ./file.html); reuses one you have open
pu pane split p1 [--below]              # new empty pane; refused when panes would get too narrow
pu pane close p2 | pu pane focus p1 | pu pane focus --direction left
pu tab open --in p2 --agent <id>        # or --new-pane right|below
pu tab select t3 | pu tab close t3
pu tab move t3 --to p1 [--index 1]      # or --new-pane right|below
```
Each command acts on your own workspace (`--workspace <id>` for another) and answers with what changed and the workspace afterwards; `--json` gives the structured answer.

### Other
```bash
pu health                          # daemon status
pu health --json                   # machine-readable
pu prompt list                     # list saved prompt templates
pu prompt list --json              # machine-readable
pu init                            # initialize workspace
pu attach <agent_id>               # interactive terminal attach
```

## Saved Prompt Templates

Templates live in `.pu/templates/*.md` (project) and `~/.pu/templates/*.md` (global).

Format:
```markdown
---
name: code-review
description: Review code for quality
agent: codex
---
Review the code on branch {{BRANCH}} for quality and security.
{{CONTEXT}}
```

Use with: `pu spawn --template code-review --var BRANCH=main`

## Reading Conversation History

Use `pu read <agent_id> --json` for the bound native conversation across supported agents, including stopped agents with retained native sources. Legacy unbound agents need a verified exact `--session ID`; do not guess from cwd or timestamps. Codex requires `--no-daemon` support for automatic process-owned binding. Terminal text depends on the retained capture and is unavailable after it is reaped.

## `--json` Flag

All commands support `--json` for machine-readable output. Always use this when parsing output programmatically.
