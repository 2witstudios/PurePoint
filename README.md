# PurePoint

An agent-first coding workspace for macOS and Windows.

[![CI](https://github.com/2witstudios/purepoint/actions/workflows/rust.yml/badge.svg)](https://github.com/2witstudios/purepoint/actions/workflows/rust.yml)
[![macOS](https://github.com/2witstudios/purepoint/actions/workflows/macos.yml/badge.svg)](https://github.com/2witstudios/purepoint/actions/workflows/macos.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)
![Platform: macOS | Windows](https://img.shields.io/badge/platform-macOS%20%7C%20Windows-lightgrey)

![PurePoint — 10 agents streaming across 10 worktrees](docs/images/single-terminal-with-many-worktrees-in-sidebar.jpg)

Your attention is the bottleneck. Other platforms run headless agents in parallel — you get results, but you can't see the work happening, and you can't step in while it's running. PurePoint gives you a terminal command center for your workspace. Terminals, worktrees, agents — all visible, all yours. You call the plays.

## A terminal that runs the whole offense.

**01 — The Point Guard Screen is your command center.**
A terminal at your home directory where you run Claude Code, Codex, or OpenCode — whichever fits the job. Browse your conversation histories in the sidebar, pick up where you left off, and direct the work from one screen. No black boxes, no vendor lock-in — just a real terminal you control.

![Point Guard command center](docs/images/point-guard-dashboard.jpg)

**02 — A terminal built for agents.**
Split panes, isolated worktrees, live output — each agent gets its own terminal session. Jump between them, scroll history, pipe input, kill a run. It feels like a real terminal because it is one.

![Split pane workspace with multiple agents](docs/images/split-pane-workspace.jpg)

Nothing hits your codebase until you say so.

## See every change as it happens.

Diffs update live as agents work — file by file, worktree by worktree. You always know exactly what's changing. Step in when something looks off, or let it ride.

![Diff viewer with PR changes](docs/images/diff-viewer.jpg)

## Everything else you need.

**Scheduling** — Schedule agents. Wake up to work.

![Weekly schedule calendar](docs/images/weekly-cal-schedule.jpg)

**Custom agents & prompts** — Configure how agents approach your codebase.

![Agent definitions in the Agents Hub](docs/images/agents-screen.jpg)

**Swarms** — Fan out across many agents at once.

![Swarm definition with roster and execution config](docs/images/swarm-screen.jpg)

**Hotkeys** — Keyboard-driven everything.

![Customizable hotkeys settings](docs/images/hotkeys-menu.jpg)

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
