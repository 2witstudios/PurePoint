---
description: "PurePoint CLI reference — spawn, status, logs, kill, triggers, swarms"
---

# PurePoint (`pu`) — CLI Reference

Spawn parallel AI coding agents in isolated git worktrees. Each agent gets its own branch, terminal, and working directory.

## Global inventory and project routing

```bash
pu status --global --json                         # compact daemon-wide summary
pu projects list --json                          # durable known-project inventory
pu agents list --global --state running --json    # flat live-agent records
pu worktrees list --json                         # flat worktrees with owning project
pu status --agent ag-xxx --json                   # daemon resolves project by ID
pu --project /absolute/project spawn "fix bug" --name fix
pu --project /absolute/project init              # initialize/register, including existing projects
```

The three list commands are global by default and ignore cwd and PU_PROJECT_ROOT. --project narrows them to one project. Project commands resolve --project first, then PU_PROJECT_ROOT, then cwd. Targeted status, kill, bench, play and trigger assign resolve IDs globally unless --project is supplied; logs/send/attach already address daemon sessions globally, and --project constrains them. `pu agent` manages saved definitions; `pu agents` queries instances. `--socket PATH` selects another daemon.

Inventory responses contain a compact summary plus projects and the requested flat records. Check `complete` and per-project errors before treating totals as exhaustive. `running` counts daemon-owned live processes; `running_ai_agents` excludes terminals and `running_terminals` counts them separately. Suspended, broken and unknown states are separate. Unknown means persisted state has no matching owned session and has not been reconciled. Agent-state filters only filter records; summary counts cover the entire scope. Standalone shells have null project_root and support status/logs/send/attach/kill. Queries omit full prompts and logs and perform no git diff scans. No manifest discovery is required by callers.

## Machines over SSH

```bash
pu machine add studio studio-mac                  # name + ~/.ssh/config alias or user@host[:port]
pu machine list --json                            # first entry {"local": true, "machine_id": "m-…"}: this computer
pu machine status --json                          # running|busy|stopped|incompatible|unreachable; never starts a daemon
pu machine start studio                           # runs `pu health` on studio over ssh
pu --machine studio agents list --global --json   # any daemon command, on that machine
pu --machine studio --project /remote/root spawn "fix bug" --name fix
pu --machine studio send ag-xxx "continue"        # agent ids resolve on that machine only
```

`--machine` (conflicts with `--socket`) reuses the app's forward or opens a private `ssh -L` forward for the command. It never auto-starts the remote daemon or a local one. Project commands need `--project <root on that machine>`; cwd and PU_PROJECT_ROOT are ignored. `init`, `channel` and `gate` reject `--machine`. There is no fan-out: agent ids can collide across machines, so always name the machine.

## Status Model

Agents have two observable states:

| Status | Meaning |
|---|---|
| `running` | Process alive — agent is working or awaiting input |
| `broken` | Process exited or gone — check exit_code for details |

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

Chat is the default for supported agents, including swarm and scheduled agents. Use `--terminal` for a terminal or `--chat` to override an agent’s terminal setting. `--command` runs in a terminal.
```bash
pu spawn "fix the auth bug" --name fix-auth              # worktree + agent
pu spawn "refactor tests" --name refactor --agent codex   # use codex
pu spawn "run the dev server" --root                      # root agent (no worktree)
pu spawn --root --agent terminal                          # plain terminal
pu spawn --template code-review --var BRANCH=main         # from saved prompt
pu spawn --file path/to/prompt.md --name task1            # from file
pu spawn "prompt" --name fix-auth --json                  # machine output
pu spawn "prompt" --name task --plan                      # agent starts in plan mode
```

### Check status
```bash
pu status                          # all agents and worktrees
pu status --agent ag-xxx           # single agent
pu status --json                   # machine-readable
```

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

### Schedule agents
```bash
pu schedule list                   # list all schedules
pu schedule list --json            # machine-readable
pu schedule show <name>            # show schedule details
pu schedule show <name> --json     # machine-readable

# Worktree spawn (default) — needs --name
pu schedule create overnight-build \
  --start-at "2026-03-07T22:30:00" \
  --name overnight-build \
  --trigger inline-prompt \
  --trigger-prompt "build a feature"   # spawns in worktree pu/overnight-build

# Root spawn — for read-only/cross-project tasks
pu schedule create morning-status \
  --start-at "2026-03-07T08:00:00" \
  --root \
  --trigger inline-prompt \
  --trigger-prompt "scan commits"      # spawns in project root

# Recurring with agent def
pu schedule create nightly-review \
  --start-at "2026-03-07T03:00:00" \
  --recurrence daily \
  --root \
  --trigger agent-def \
  --trigger-name security-review       # recurring root agent from saved def

pu schedule enable <name>          # enable a disabled schedule
pu schedule disable <name>         # disable without deleting
pu schedule delete <name>          # remove a schedule
```

**Recurrence options**: `none` (one-shot), `hourly`, `daily`, `weekdays`, `weekly`, `monthly`.

**Trigger types**: `inline-prompt` (with `--trigger-prompt`), `agent-def` (with `--trigger-name`), `swarm-def` (with `--trigger-name`).

**Spawn mode**: By default, scheduled agents spawn into a worktree (requires `--name`). Use `--root` to spawn in the project root instead (for read-only or cross-project tasks).

**Scope**: `--scope local` (default, project-level) or `--scope global`.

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

### Triggers and gates

Triggers fire actions when events occur. Each trigger has an ordered sequence of inject/gate actions.

`agent_idle` runs on a chat’s turn completion or after terminal output goes idle. Chat injections are conversation messages. Git hooks run the `pre_commit` and `pre_push` events.

```bash
# Inject commands when agent finishes work
pu trigger create post-task \
  --on agent_idle \
  --inject "/simplify" \
  --inject "/review" \
  --inject "/commit-push-pr"

# Block commits unless tests pass
pu trigger create quality-gate \
  --on pre_commit \
  --gate "cargo test" \
  --gate "cargo clippy -- -D warnings"

# Manage triggers
pu trigger list                              # list all triggers
pu trigger show <name>                       # show trigger details
pu trigger delete <name> --scope local       # delete (local or global)
```

**Scope**: `--scope local` (default, `.pu/triggers/`) or `--scope global` (`~/.pu/triggers/`).

For complex triggers with gates + retries + variables, write YAML directly:

```yaml
# .pu/triggers/gated-flow.yaml
name: gated-flow
description: Review, gate on tests, then commit
on: agent_idle
sequence:
  - inject: "/simplify"
  - inject: "/review"
    gate:
      run: "cargo test"
      expect_exit: 0
    max_retries: 3
  - inject: "/commit-push-pr"
variables:
  BRANCH: main
```

**Gate timeouts**: 60s per command, 5 minutes total. Gates run first; inject follows on success.

**Disable per agent**: `pu spawn "quick fix" --no-trigger --name hotfix`

**Manual gate evaluation** (usually called by auto-installed git hooks):
```bash
pu gate pre-commit
pu gate pre-push
```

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
