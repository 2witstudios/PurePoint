# PurePoint

**The multiplexer for coding agents.**

Agents, terminals, files and a browser in one workspace. Orchestrate them from the `pu` CLI, steer them from your phone, and bring the agents you already pay for: Claude Code, Codex, OpenCode, Pi, any ACP agent or any CLI.

Free and open source. No account needed. Runs on macOS, Windows and Linux servers, with iPad and iPhone apps.

[![CI](https://github.com/2witstudios/purepoint/actions/workflows/rust.yml/badge.svg)](https://github.com/2witstudios/purepoint/actions/workflows/rust.yml)
[![macOS](https://github.com/2witstudios/purepoint/actions/workflows/macos.yml/badge.svg)](https://github.com/2witstudios/purepoint/actions/workflows/macos.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
![Platform: macOS | Windows | Linux](https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey)

![PurePoint on a Mac: a Claude chat in the middle pane, a browser pane showing a site on localhost, the Files tree on the right, and the sidebar of projects with nested worktrees](docs/images/workspace.png)

## One workspace per task.

Split the window into panes and stack tabs in each one. Any tab can hold an agent, a terminal, a file, a diff or a browser page, so everything a task needs sits on one screen.

- **Chat agents.** Claude Code, Codex, OpenCode, Pi or any ACP agent as a conversation, with replies, tool output, edits as diffs, plans, approvals and questions. An agent that can't run as a chat opens in a terminal.
- **Terminals.** Real shells for dev servers, builds and log tails, and for agents you'd rather run in their own interface. Type into any of them and take over mid-run.
- **Files and diffs.** Open the file an agent just changed in the editor beside its chat, and see what its branch changed, all at once or commit by commit.
- **Browser.** The same browser agents drive with `pu browser`. Watch the page an agent is testing, and take control of its tab when you want to drive.

## Worktrees shaped like the work.

Big changes break into smaller ones. PurePoint gives each piece its own branch and checkout, nested under the task it belongs to.

<img align="right" width="240" src="docs/images/sidebar-worktrees.png" alt="The PurePoint sidebar: worktrees such as gh-issue-triage hold child worktrees like triage-cli-reliability and triage-macos-views, each with its own agent and status">

- **A worktree per task.** Each task gets its own git worktree and branch, so agents never edit the same checkout.
- **Child worktrees for subtasks.** A task can spawn children that start at its branch. The sidebar shows the tree: parent, children and the agents in each.
- **PRs that stack.** A child's pull request targets its parent branch, so each piece gets its own review before the whole lands on main.
- **Work that runs for days.** Chat agents keep their conversations across daemon restarts, and post handoffs, commits and PR numbers to the project channel for the next agent or for you.

<br clear="right">

## An orchestration CLI for you and your agents.

`pu` drives the same agents, worktrees, panes and browser you see in the app. Every command can print JSON, and sends come back with a durable receipt you can wait on. Agents run the same commands to hand subtasks to other agents, check on them, and put their work on your screen.

```console
$ pu spawn "Add the pricing table" --parent-worktree wt-landing --agent codex
Spawned agent ag-k3x9 (running)
$ pu send ag-k3x9 "Reuse the existing card styles" --json
receipt req-5d1: queued for the next turn
$ pu channel send "Pricing table ready for review" --pr 42
$ pu browser show http://localhost:3000/pricing
```

## Run anywhere, steer from anywhere.

Add a Mac, Windows PC or Linux box over SSH and its projects, worktrees, agents, terminals, files and git changes appear in your sidebar next to your local ones. Agents run on the machine that holds the code, so they keep working when you close the laptop and leave.

- **Where you work:** Mac, Windows PC, iPad, iPhone and the `pu` command line.
- **How they connect:** over the SSH access you already have, with no hosted relay. Phones pair with a one-time code.
- **Where agents run:** this computer, your other Macs and Windows PCs, and Linux servers that keep going while your laptop sleeps.
- **While you're away:** schedules and triggers start agents overnight. Watch, approve and answer them from your phone.

<p align="center">
  <img height="420" src="docs/images/ipad-workspace.webp" alt="PurePoint on iPad: a sidebar of nested worktrees, an OpenCode chat with the new-tab picker, and a browser pane">
  &nbsp;
  <img height="420" src="docs/images/iphone-point-guard.webp" alt="Point Guard on iPhone asking what play you want to run">
</p>

## Stay as far in the loop as you want.

Pair with one agent on a tricky bug while a swarm audits another repo overnight. Each agent sits wherever you put it on this scale, and you can move it at any time from any device.

- **Hands on.** Read its diff, fix the code yourself in the built-in editor, or type into its terminal and take over mid-run. No second app needed.
- **Watching.** Keep live output and status for every agent on screen, on your Mac, Windows PC, iPad or a view-only phone.
- **On call.** Walk away. Your phone buzzes when an agent needs permission, asks a question, finishes or fails, and you answer from there.
- **Hands off.** Schedule swarms on a server, let Point Guard run them, and read what they did when you're back.

## Bring your own agents.

PurePoint has no hosted model and no account to create. Each agent runs its own program under the plan you're already signed into. `pu doctor` shows which agents are installed, their versions, whether they're signed in and whether they can open as a chat.

PurePoint's chat layer is open source as a Rust crate, [BYO Agent Kit](https://github.com/2witstudios/byo-agent-kit). It gives your app one conversation model for Claude Code, Codex and OpenCode: streaming replies, tool activity, edits and approvals.

## Getting Started

Three steps. That's it.

1. **Download** the latest `.dmg` from [Releases](https://github.com/2witstudios/purepoint/releases) and drag it to Applications. On Windows, run `PurePoint_<version>_x64-setup.exe` instead (see [PurePoint on Windows](docs/guide/windows.md)).
2. **Add to PATH** — the app installs the `pu` CLI to `~/.pu/bin/` on first launch (on Windows it adds `%USERPROFILE%\.pu\bin` to your user PATH for you):
   ```sh
   export PATH="$HOME/.pu/bin:$PATH"
   ```
3. **Init + spawn** — in any git project:
   ```sh
   pu init
   pu spawn "fix the typo in README"
   ```

**On a Linux server**, for agents that keep working while your laptop sleeps:

```sh
curl -fsSL https://raw.githubusercontent.com/2witstudios/PurePoint/main/scripts/install.sh | sh
pu daemon install --now
```

Then add it from your Mac or PC with `pu machine add server me@server.example.com`, or from the sidebar. See [Run PurePoint on a Linux server](docs/guide/linux-server.md).

<details>
<summary>Build from source</summary>

Prerequisites: macOS, Rust 1.91+, Xcode, [just](https://github.com/casey/just). For Windows, see [Build from source on Windows](docs/guide/windows.md#install).

```sh
git clone https://github.com/2witstudios/purepoint.git
cd purepoint
just setup
just build-app
```

</details>

<a id="cli"></a>

## The `pu` CLI

`pu` is the command-line interface to PurePoint. All commands support `--json` for structured output.

| Command | Description |
|---|---|
| `pu init` | Initialize a PurePoint workspace |
| `pu spawn <prompt>` | Spawn an agent in a new worktree |
| `pu status` | Show workspace status |
| `pu bench [agent]` | Suspend agents (pull them off the court) |
| `pu play <agent>` | Resume a benched agent |
| `pu kill` | Kill agents (by agent, worktree, or all) |
| `pu clean` | Remove worktrees, kill agents, delete branches |
| `pu attach <agent>` | Attach to an agent's terminal |
| `pu read <agent>` | Read native agent conversation records |
| `pu logs <agent>` | Deprecated raw terminal diagnostics |
| `pu send <agent> <text> --json` | Submit chat text with a receipt or send terminal text |
| `pu wait <agent> --turn <id>` | Follow the exact chat submission until it settles or needs input |
| `pu health` | Check daemon health |
| `pu pulse` | Workspace pulse — agents, runtimes, git stats |
| `pu diff` | Show git diffs across agent worktrees |
| `pu watch` | Live dashboard showing all agents in real-time |
| `pu prompt list\|show\|create\|delete` | Manage saved prompt templates |
| `pu agent list\|show\|create\|delete` | Manage saved agent definitions |
| `pu swarm list\|show\|create\|delete\|run` | Manage and run swarm compositions |
| `pu workspace` | See your workspace in the app: panes, tabs, who opened them |
| `pu pane split\|close\|focus`, `pu tab open\|select\|move\|close` | Arrange your workspace |
| `pu browser show <url>` | Show a page to the person beside your chat |
| `pu schedule list\|show\|create\|delete\|enable\|disable` | Manage scheduled tasks |
| `pu trigger list\|show\|create\|delete` | Manage event-driven triggers |
| `pu gate <event>` | Evaluate git hook gates |

### Spawn options

```sh
pu spawn "fix the auth bug" --name fix-auth              # worktree + agent
pu spawn "refactor tests" --agent codex                   # use codex instead of claude
pu spawn "review the PR" --worktree wt-existing           # add to existing worktree
pu spawn --root "run the dev server"                      # root agent (no worktree)
pu spawn --root --agent terminal                          # plain terminal
pu spawn --template code-review --var BRANCH=main         # from saved prompt
pu spawn --file path/to/prompt.md --name task1            # from file
```

Run `pu --help` for full usage.

## Documentation

| | |
|---|---|
| [Getting Started](https://purepoint.dev/docs/guide/getting-started) | Install, first agent, cleanup |
| [CLI Reference](https://purepoint.dev/docs/guide/cli-reference) | All 21 commands with examples |
| [Configuration](https://purepoint.dev/docs/guide/configuration) | Agent types, launch args, config.yaml |
| [Concepts](https://purepoint.dev/docs/guide/concepts) | Mental model: worktrees, agents, swarms, scope |
| [Templates & Definitions](https://purepoint.dev/docs/guide/workflows/templates-and-definitions) | Prompts, agent defs, swarm defs |
| [Scheduling & Triggers](https://purepoint.dev/docs/guide/workflows/scheduling-and-triggers) | Schedules, triggers, git hooks |
| [Linux Server](https://purepoint.dev/docs/guide/linux-server) | Run the daemon on a headless Linux server |
| [Reliable Machine Connections](docs/guide/reliable-machine-connections.md) | Stable addresses, sshd and firewall settings, `pu doctor --machine` |
| [Windows](docs/guide/windows.md) | Install, daemon autostart, agents and troubleshooting on Windows |
| [Troubleshooting](https://purepoint.dev/docs/guide/troubleshooting) | Common issues and solutions |
| [Contributing](https://purepoint.dev/docs/contributing/overview) | Build, test, code style, architecture |

## Current Status

The desktop app runs on macOS and Windows 11, with a companion iPhone/iPad app for watching and steering agents remotely. On Windows the daemon and CLI run natively, with no WSL needed; see [PurePoint on Windows](docs/guide/windows.md). The daemon and CLI also run on Linux servers; see [Run PurePoint on a Linux server](docs/guide/linux-server.md).

PurePoint is early and under active development — the core works, but some features are still in design. See [`docs/`](docs/) for specs and architecture.

## License

MIT — [2wit Studios](https://github.com/2witstudios)
