# Configuration

PurePoint is configured through `.pu/config.yaml` in your project root. Created by `pu init`.

It can be shared in git, so a clone on another machine works the same way. Your own agent launch settings go in `.pu/config.local.yaml` instead, which stays on your machine (see [Sharing the config](#sharing-the-config)).

## Default config

```yaml
defaultAgent: claude
envFiles:
  - .env
  - .env.local
```

Agents not listed in the config use built-in defaults. The full schema is documented in the [Config Schema Reference](../reference/config-schema.md).

## Agent types

PurePoint ships with four built-in agent types. Each launches with its bare
command: PurePoint adds no permission, sandbox or auto-approve flags of its own.

| Type | CLI tool | Launches as | Description |
|---|---|---|---|
| `claude` | Claude Code | `claude` | Claude Code CLI |
| `codex` | Codex | `codex` | OpenAI Codex CLI |
| `opencode` | OpenCode | `opencode` | OpenCode CLI |
| `terminal` | `shell` (resolves to `$SHELL`) | `$SHELL` | Plain terminal |

PurePoint also knows eighteen other agents, such as `pi`, `gemini` and
`cursor`, and offers each one that is installed. See
[Which agents work](chat-agents.md#which-agents-work).

Each tool then follows its own defaults and settings, so Claude Code and Codex
ask before running commands or editing files unless you configure them not to.
Worktrees isolate git state, not the filesystem or network, so an agent that
skips approvals can reach anything your user account can.

The default agent type is `claude`. Change it with:

```yaml
defaultAgent: codex
```

Or per-spawn with `--agent`:

```sh
pu spawn "fix bug" --agent codex
```

## Sharing the config

To share `.pu/config.yaml` with your team and your other machines, commit it and ignore everything else in `.pu/`:

```gitignore
.pu/*
!.pu/config.yaml
```

Add `!.pu/roles/` to share the project's [roles](roles.md). Each person approves them on their own machine.

Agent settings (`agents:`: commands, launch args, modes) are personal, so PurePoint saves them in `.pu/config.local.yaml`, and an agent there replaces the one of the same name in `config.yaml`. If you had agent settings in a `config.yaml` that git doesn't track, PurePoint moves them to `config.local.yaml` the first time it opens the project. An `agents:` section in a tracked file stays there and applies to everyone.

## Setting up new worktrees

`setup` is a command that makes a new worktree ready to work in. It runs in your login shell, in the worktree, before any agent starts there, on whichever machine the worktree is made:

```yaml
setup: bun install
```

If it fails, or takes more than 10 minutes, the worktree is removed and you see the end of its output. It never runs in your own checkout. Like a package's install script, it runs with your permissions, so read the `config.yaml` of a project you don't trust before you spawn in it.

## Checks before a commit or push

`commitChecks` lists commands that must pass before Git commits or pushes:

```yaml
commitChecks:
  beforeCommit: ["cargo fmt --check"]
  beforePush: [{ run: "cargo clippy", timeout: 10m }]
```

They stay off on each machine until someone turns them on there. See [Commit checks](workflows/commit-checks.md).

## Customizing launch args

`launchArgs` is one free-form string appended to the agent's command. It is
split like a shell command line, so quotes group words. PurePoint does not
interpret the flags, so new or renamed CLI options work without a PurePoint
update.

```yaml
agents:
  claude:
    name: claude
    command: claude
    launchArgs: "--model opus --append-system-prompt 'Keep answers short.'"
```

The older list form (`launchArgs: ["--model", "opus"]`) still loads. When
PurePoint writes the config (for example from Settings), it saves the string
form.

### Your own default for every project (auto mode)

To opt into auto mode yourself without changing any project, set machine-level
launch args in `~/.pu/agent-settings.yaml`, or in the macOS app under
**Settings → Agents → Agents — All Projects**:

```yaml
commands:
  claude: "claude"   # optional; defaults to the agent's name
launchArgs:
  claude: "--dangerously-skip-permissions"
  codex: "--sandbox workspace-write --ask-for-approval on-request"
```

These apply to every project on this machine that doesn't set its own
`command` or `launchArgs`, including projects created later. An agent type under
`commands` that isn't built in (for example `aider: "npx aider"`) adds that agent
to every project. Changes apply to new and resumed
agents without restarting the daemon; restart running agents to apply them.
A malformed file (bad YAML or an unbalanced quote) makes config resolution fail
with an error. PurePoint never falls back to permission-skipping flags.

Precedence, highest first:

1. `pu spawn --no-auto`: the bare command, ignoring all configured launch args (kept on resume)
2. Project `launchArgs` in `.pu/config.yaml`, when set (even to `""`)
3. Machine-level `launchArgs` in `~/.pu/agent-settings.yaml`
4. Nothing: the bare command

`--agent-args` is appended after whichever of these applies.

### Codex full access

PurePoint has no special switch for Codex full access. To run Codex with no
sandbox and no command approvals, add the flag to its launch args, for one
project or for every project on this Mac:

```yaml
# ~/.pu/agent-settings.yaml
launchArgs:
  codex: "--dangerously-bypass-approvals-and-sandbox"
```

### Additional agent config fields

| Field | Type | Default | Description |
|---|---|---|---|
| `name` | string | (required) | Agent type identifier |
| `command` | string | machine command, else built-in, else agent name | CLI to run plus any words before the launch args (`claude`, `scripts/agent-launch.sh codex`); optional |
| `launchArgs` | string (or legacy string[]) | unset | Extra args appended to the command |
| `promptFlag` | string | `"-p"` | Flag used to pass the prompt text to the agent CLI |
| `interactive` | bool | `true` | Whether the agent is interactive (affects PTY allocation) |

### Launching bare in one project

In Settings, an empty project field means "use the value for all projects". To launch the bare command in one project even though you set
machine-level args, set `launchArgs` to an empty string in its config:

```yaml
agents:
  claude:
    name: claude
    command: claude
    launchArgs: ""    # bare `claude`, even if agent-settings.yaml sets args
```

### Per-spawn override

Use `--no-auto` to launch the bare command for a single spawn, ignoring
project and machine launch args:

```sh
pu spawn "careful review" --no-auto
```

Or pass extra args directly:

```sh
pu spawn "review" --agent-args "--model opus --effort high"
```

## Environment files

PurePoint loads environment files into agent processes:

```yaml
envFiles:
  - .env
  - .env.local
```

Files are loaded in order; later files override earlier ones.

### Variables the project needs

List the variables work in this project needs, by name:

```yaml
env:
  - DATABASE_URL
  - STRIPE_SECRET_KEY
```

Values never go in this file, and never travel between machines. Set them once on each machine, in the env files of its checkout or in its login environment. When a new worktree's machine lacks one, `pu spawn` names it and carries on.

## Scope

Configuration is project-level (`.pu/config.yaml`, with your own agent settings in `.pu/config.local.yaml`), apart from the machine settings in `~/.pu/agent-settings.yaml` (launch args for all projects, agent status tracking, and `reviewBots`, the review bots whose comments [pull request triggers](workflows/triggers.md#pull-request-events) may quote). For other cross-project defaults, use global definitions (templates, agent defs, swarms, triggers in `~/.pu/`).

See [Concepts: Scope](concepts.md#scope) for how local and global definitions interact.
