# Config Schema

PurePoint project configuration lives at `.pu/config.yaml`. Created by `pu init` with sensible defaults. Agent settings saved on this machine live beside it in `.pu/config.local.yaml`, which holds only `agents`.

## File format

```yaml
defaultAgent: claude
envFiles:
  - .env
  - .env.local
agents:
  claude:
    name: claude
    command: claude
    launchArgs: "--model opus"
```

## Machine settings (`~/.pu/agent-settings.yaml`)

```yaml
agentStatusTracking: true
agentTools: true
commands:
  aider: "npx aider"
launchArgs:
  claude: "--dangerously-skip-permissions"
```

| Field | Type | Default | Description |
|---|---|---|---|
| `agentStatusTracking` | bool | `true` | Report working/idle/question status through native adapters |
| `agentTools` | bool | `true` | Give every agent that can take them PurePoint's tools over [MCP](../guide/mcp.md) |
| `commands` | map of agent type → string | `{}` | Command for every project that leaves `command` unset; a type that isn't built in adds that agent |
| `launchArgs` | map of agent type → string (or string[]) | `{}` | Launch args for every project that leaves `launchArgs` unset |

The file is read on every config resolution, so spawn and resume pick up changes
without a daemon restart. It is written under a lock with atomic replacement.
Malformed content, including an unbalanced quote in a `launchArgs` string, is a
config error; it never falls back to permission flags. The keys under
`commands` and `launchArgs` are agent types: lowercase letters, digits, `-` and
`_`. A project agent's `command` is optional; when unset it is the machine
command, else the built-in one (`claude`, `codex`, `opencode`), else the agent's
name.

## Machine-wide Codex permissions

There is no dedicated setting. To give Codex full access with no command
approvals in every project, put the flag in its machine-level launch args:

```yaml
launchArgs:
  codex: "--dangerously-bypass-approvals-and-sandbox"
```

A `codexYolo` key left by an older version is ignored and removed the next time
the file is saved.

## Fields

| Field | Type | Default | Description |
|---|---|---|---|
| `defaultAgent` | string | `"claude"` | Agent type used when `--agent` is not specified |
| `envFiles` | string[] | `[".env", ".env.local"]` | Environment files loaded into agent processes |
| `env` | string[] | `[]` | Names of the variables work here needs. A spawn into a new worktree names the ones this machine doesn't set, in an env file or its login environment. Values never go here |
| `setup` | string | unset | Command run in a new worktree before anything starts there, in the login shell, for at most 10 minutes. If it fails, the worktree is removed (`WORKTREE_SETUP_FAILED`) |
| `commitChecks.beforeCommit`, `commitChecks.beforePush` | (string or `{run, timeout}`)[] | `[]` | Commands that must pass before Git commits or pushes, in order. `timeout` is a time such as `90s`, `10m` or `1h`, at most a day (default `5m`). Unknown fields, empty commands and repeated commands are errors. Each check is off until turned on on that machine; `~/.pu/commit-checks.json` keeps which are on. See [Commit checks](../guide/workflows/commit-checks.md) |
| `agents` | map | (built-in defaults) | Per-agent configuration; see below |
| `worktrees.dir` | string | `~/.pu/worktrees/<name>-<hash8>` | Folder that holds this project's worktrees: `~/…`, absolute, or relative to the project root. Every child of it is treated as a worktree, so `/`, the home folder, `~/.pu`, `~/.pu/worktrees`, the project root and its ancestors are refused. Changing it does not move existing worktrees, and PurePoint stops trusting them: remove them first |

## Agent configuration

Each entry in `agents` configures a specific agent type.

| Field | Type | Default | Description |
|---|---|---|---|
| `name` | string | (required) | Agent type identifier |
| `command` | string | machine command, else built-in, else agent name | Program to run plus any words before the launch args; optional |
| `promptFlag` | string | `null` | CLI flag for prompt injection (e.g., `"--prompt"`) |
| `interactive` | bool | `true` | Whether the agent runs in an interactive PTY |
| `launchArgs` | string, string[] or null | `null` | Extra CLI arguments; see resolution logic below |
| `mode` | `chat` or `terminal` | unset | Whether a spawn that does not say opens this agent as a chat or a terminal |
| `driver` | `claude`, `codex` or `acp` | built in per agent | Protocol used to drive a chat |
| `model` | string or null | `null` | Model a chat agent starts on, as the agent itself names it (OpenCode uses `provider/model`, Claude `opus`); a model in `command` or `launchArgs` wins (launch args over the command), and a terminal agent gets no flag for it |

### Built-in agent defaults

These defaults apply when an agent type is not defined in `config.yaml`. No
agent gets launch args by default:

| Agent | Command | Default `launchArgs` |
|---|---|---|
| `claude` | `claude` | none |
| `codex` | `codex` | none |
| `opencode` | `opencode` | none |
| `terminal` | `shell` (resolved to `$SHELL`) | none |

### Launch args format

`launchArgs` is a free-form string split shell-style: whitespace separates
arguments, and single quotes, double quotes and backslashes group them, e.g.
`--append-system-prompt "be terse"` is two arguments. Nothing is expanded
(no variables, globs or command substitution). An unbalanced quote is a config
error. The legacy list form (`["--model", "opus"]`) is still accepted;
PurePoint writes the string form when it saves the config. For Codex, a legacy
`--full-auto` or `--approval-mode=full-auto` that you wrote is rewritten to
`--sandbox workspace-write --ask-for-approval on-request`; no other flags are
added.

### Launch args resolution

| Project `launchArgs` | Machine `launchArgs.<agent>` | Launched with |
|---|---|---|
| `null` (omitted) | unset | the bare command |
| `null` (omitted) | `"--flag ..."` | the machine args |
| `""` or `[]` | any | the bare command (project opts out) |
| `"--flag ..."` | any | exactly the project args |

`pu spawn --no-auto` ignores both and launches the bare command, including when the agent is later resumed.

On spawn and resume, launch args are appended after arguments in `command`.
Resume keeps the configured executable and wrapper prefix, then adds the agent's
resume arguments (`--resume SESSION_ID`, `resume --last`, or `--continue`).
On spawn, launch args are followed by
`--agent-args` and the startup prompt. For a wrapper, use e.g.
`command: scripts/agent-launch.sh codex` and keep agent flags in `launchArgs`.
Arguments retain their order and repeated values; avoid defining the same CLI
option in both `command` and `launchArgs`.

### Example: customize Claude flags

```yaml
agents:
  claude:
    name: claude
    command: claude
    launchArgs: "--model opus --append-system-prompt 'Keep answers short.'"
```

### Example: opt into auto mode for all your projects

```yaml
# ~/.pu/agent-settings.yaml
launchArgs:
  claude: "--dangerously-skip-permissions"
```

### Example: ignore the machine default in one project

```yaml
agents:
  claude:
    name: claude
    command: claude
    launchArgs: ""    # bare `claude`
```

## Config merging

Configuration is resolved in this order (later overrides earlier):

1. **Built-in defaults** (compiled into `pu`; no launch args)
2. **Machine settings** (`~/.pu/agent-settings.yaml` `launchArgs`)
3. **Project config** (`.pu/config.yaml`)
4. **This machine's agents for the project** (`.pu/config.local.yaml`): each one replaces the agent of the same name
5. **CLI flags** (`--agent`, `--no-auto`, `--agent-args`)

Agent types not defined in the config file are filled in from built-in defaults. If your config only defines `codex`, the `claude`, `opencode`, and `terminal` types still work with their default settings.

## Available agent flags

These are the tools' own flags, listed for convenience; PurePoint passes whatever you write and does not validate them. Check each tool's `--help` for its current options. The default config written by `pu init` includes commented-out examples:

### Claude

```
--dangerously-skip-permissions    # Skip permission prompts
--permission-mode <mode>          # default, acceptEdits, plan, bypassPermissions
--model <model>                   # sonnet, opus, haiku
--effort <level>                  # low, medium, high
--allowedTools <tools...>         # Restrict available tools
--append-system-prompt <prompt>   # Add to system prompt
--max-budget-usd <amount>         # Spending limit
```

### Codex

```
-s <mode>                         # Sandbox: read-only, workspace-write, danger-full-access
-a <mode>                         # Approval: untrusted, on-request, never
--model <model>                   # Model to use
--search                          # Enable live web search
```

### OpenCode

```
--model <provider/model>          # Model to use
--variant <effort>                # Effort level
```
