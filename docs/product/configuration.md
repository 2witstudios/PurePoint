# Configuration

**Maturity: DECIDED** | ID Prefix: CFG | Dependencies: none

## Purpose

User and project configuration: settings, defaults, agent templates, environment detection, and config file management.

## Conceptual Model

```
Config hierarchy (highest priority wins):
  Built-in defaults (agents launch bare: no launch args)
    Global config (~/.pu/, incl. machine launch args in agent-settings.yaml)
      Project config (.pu/)
        Command-line flags

Config domains:
  daemon: connection, logging, performance
  agent: default type, default prompt, timeout
  worktree: location, branch prefix
  ui: refresh, appearance
```

## Decisions

! [CFG-001] Store machine settings (launch args for all projects, agent status tracking, PurePoint tools for agents) in `~/.pu/agent-settings.yaml`, separate from project configuration — they cover CLI and future projects and survive repository merges. There is no Codex-specific permission policy: Codex full access is a launch arg the user writes (`--dangerously-bypass-approvals-and-sandbox`), like any other flag (CFG-004). The former `codexYolo` key is ignored when loading and dropped on the next save.

! [CFG-002] Read the machine settings on each config resolution — future spawn and resume operations apply changes without a daemon restart or project sync. Existing agent processes must restart to pick them up. Save the file under a lock with atomic replacement; malformed settings return an error rather than being silently replaced.

! [CFG-003] Launch agents safely by default. With no configured launch args, every agent type launches its bare base command (`claude`, `codex`, `opencode`, `$SHELL`) with no permission, sandbox or auto-approve flags. Worktrees isolate git state, not the OS, so bypassing approvals must be an explicit user choice. PurePoint never adds a flag that changes what an agent may do. What it adds in spawn, resume and swarm launches is only what the agent needs to work here: its session's ID, the workspace note and PurePoint's tools.

! [CFG-004] Launch args are a free-form string the user owns. PurePoint knows only each agent's base command and appends the user's string, split shell-style, without interpreting flags — so CLI flag changes in Claude Code, Codex or OpenCode need no PurePoint change. Settings shows a base command and one text field per agent, with no per-flag controls.

! [CFG-005] Machine-level launch args in `~/.pu/agent-settings.yaml` let the owner set a personal default (e.g. auto mode) for every project without making it the product default. Precedence: `pu spawn --no-auto` (bare) > project `launchArgs` when set > machine `launchArgs.<agent>` > none. They are read on each config resolution like CFG-002.

! [CFG-006] Commit checks (`commitChecks` in `.pu/config.yaml`) travel with the project, but which are on is kept per machine in `~/.pu/commit-checks.json`, by project, phase and exact command. A command that arrives or changes with a pull is off until a person turns it on, so a repository can't run commands by itself. The one exception is an update: a check converted from an old trigger file stays on where this machine was already enforcing it. PurePoint reads the project checkout's file, never a worktree's copy. An invalid check can't be turned on; one that is on and becomes invalid refuses the commit or push.

## Requirements and Interfaces

- Given old `pre_commit` or `pre_push` trigger files, daemon start should add
  their commands to `commitChecks`, turned off, keep every other line of
  `config.yaml` as written, and delete the files. A file that can't be
  converted stays in place. Files in `~/.pu/triggers/` are never converted;
  they are listed as invalid presets that say where commit checks live now.
- Given at least one check on for this machine, PurePoint's Git hooks should be
  in the project; turning the last one off should remove the hooks it wrote.
  With none on, `core.hooksPath` is never changed. A hook whose `pu` is gone
  should say so and let Git continue.
- Given `core.hooksPath` naming the default hooks folder, relative or through
  symlinks, the hooks should be installed there and run in
  linked worktrees. Given any other folder, it is left alone and
  `commit_checks` reports `custom_hooks_path`.

- Given no project or machine launch args, Claude, Codex, OpenCode and the
  terminal should spawn and resume with their bare command and no extra flags.
- Given `launchArgs: "--model opus --append-system-prompt 'be terse'"`, the
  agent should launch with the four arguments `--model`, `opus`,
  `--append-system-prompt`, `be terse` appended to its command.
- Given legacy YAML `launchArgs: [..]` or `launchArgs: []`, the config should
  load with the same arguments as before; PurePoint writes the string form back.
- Given an unbalanced quote in a project or machine launch args string, config
  resolution should fail with an error and never fall back to permission flags.
- Given machine `launchArgs.claude` and no project `launchArgs`, Claude should
  launch with the machine args in every project, including new ones.
- Given a project `launchArgs` (including `""`), it should take precedence over
  the machine args for that agent.
- Given `pu spawn --no-auto`, the agent should launch its bare command,
  ignoring project and machine launch args; `--agent-args` still apply.
- Given a Codex `--full-auto` or `--approval-mode=full-auto` the user wrote, it
  should be rewritten to `--sandbox workspace-write --ask-for-approval
  on-request`; no flags the user did not write are added.
- YAML: `launchArgs: {<agent type>: string}` in `~/.pu/agent-settings.yaml`,
  default empty. IPC: `update_global_agent_settings` takes optional
  `launch_args` (agent type → string; blank removes), and
  `global_agent_settings_report` returns `launch_args`. `config_report` agents
  add `project_launch_args`, `machine_launch_args` and `resolved_command`.

- Given a machine settings file that still has `codexYolo` from an older
  version, it should load without error, the key should have no effect, and
  the next save should drop it.
- Given a save fails, Settings should show the error and retain the last
  confirmed state. Settings should be available without an open project.
- Daemon IPC: `get_global_agent_settings`, `update_global_agent_settings`
  (optional `agent_status_tracking: bool` and `agent_tools: bool`; an omitted field keeps its stored
  value; a `codex_yolo` field from older clients is ignored), response
  `global_agent_settings_report` (`agent_status_tracking`, `agent_tools`,
  `launch_args`).
- YAML: `agentStatusTracking: bool`, default `true`. When `false`, new and
  resumed agents launch without status adapters, so they report no status.
  Tracking works with any version of Claude Code, Codex, OpenCode or Pi;
  adapters record the observed version but never gate on it.
- YAML: `agentTools: bool`, default `true`. Each time an agent's process
  starts, the daemon gives it PurePoint's tools (`pu mcp`, the one beside the
  running daemon) as an MCP server named `purepoint`, beside the person's own
  servers. When `false`, it doesn't, and the workspace note teaches the `pu`
  commands instead. A chat whose tools can't be given still opens and says why.
- An agent in a terminal gets them for that one launch, and no file of the
  person's changes: Claude Code by `--mcp-config`, Codex by a `-c` override, pi
  by `--extension`, Gemini by a file of system defaults
  (`GEMINI_CLI_SYSTEM_DEFAULTS_PATH`, unless there is one already), Copilot by
  `--additional-mcp-config` and OpenCode 2 by `OPENCODE_CONFIG_CONTENT`, added to
  what the person has there. If the person has a server named `purepoint` in
  Codex, pi, Gemini, Copilot or OpenCode, PurePoint's is `purepoint-2`. Cursor
  has no such way in a terminal, and a wrapper command may not pass it on:
  these launch without, and their note teaches the `pu` commands.
- An OpenCode 2 agent in a terminal has a server of its own, whether or not it
  is given the tools (`pu-engine/src/engine/opencode_server.rs`): the daemon
  starts `opencode serve --stdio --port 0` with the agent's environment and a
  new password, and the terminal shows it with `--server`. Both end together,
  and a resume starts another for the same session. If the server can't start,
  the launch fails and says why. With `--server` or `--standalone` in the
  agent's arguments, the daemon starts none and changes nothing.

## Inspecting managed workspace context

PurePoint writes the per-agent note to `.pu/agent-context/<agent-id>.md` in the primary project on the daemon's host. Agent processes get the absolute path in `PU_AGENT_CONTEXT`, alongside `PU_AGENT_ID` and `PU_PROJECT_ROOT`. Open the note directly to inspect it or point an adapter at it when automatic exposure is unavailable. A worktree reads the note from the primary project, including when both are hosted on another machine.

The note carries the workspace guidance every agent shares (`crates/pu-core/assets/guidance/workspace.md`, also in the `pu` skill) and names PurePoint's [skills](skills.md) (`pu`, `pu-orchestrate`, `pu-design`), which every harness finds in `~/.agents/skills`. A terminal launch the note cannot reach through launch flags (a wrapper command, or an agent with no instruction flag) gets a closing line in its prompt asking it to read the file in `PU_AGENT_CONTEXT`. An agent that was given PurePoint's tools reads about those in its note instead of the `pu` commands that do the same. Nothing requires a change to project instructions or provider configuration files.

On macOS and Linux, agent processes never inherit `NO_COLOR` or `CLAUDECODE` from the daemon's environment (the PTY child unsets them, and chat agents start from a cleared environment): a daemon started inside a Claude Code shell would otherwise pass on Claude's `NO_COLOR=1`, which strips the dim placeholder the screen heuristics read, and its nesting marker. Terminal sessions keep both, and `CLAUDE_CODE_*` provider settings reach agents unchanged. Windows removes all of these from agents and terminals alike (WINAPP-007).

## Research Notes

### [CFG-001] Storage and cross-project agent permissions
**Researched: 2026-10-09** | **Revised: 2026-10-21** — the Codex YOLO policy
below was removed once machine-level launch args (CFG-005) existed; a user who
wants Codex full access everywhere writes the flag in `launchArgs.codex`.

`pu-core/src/config.rs` already reads project YAML; agent Settings writes it via
daemon IPC. Codex's built-in launch flags override the user's Codex defaults,
and repository merges or GitHub Desktop stashes can restore old project flags.

- Copying a YOLO preset into every project uses the existing update API, but
  needs a sync action for new projects and can be undone by repository changes.
- App UserDefaults avoids repository changes, but CLI, swarms and daemon
  resume cannot read the preference through the existing config loader.
- Machine-level YAML in `~/.pu/` is readable by all launch paths and survives
  project changes. An explicit cross-project YOLO policy can override permission
  flags at config resolution without rewriting project files.

Recommendation: machine-level YAML for the opt-in Codex YOLO policy; retain
project YAML for agent commands and other launch options.

### [CFG-002] Applying changes
All spawn, resume and config-report paths call `load_config_strict`; per-command
resolution makes changes available without restarting the PurePoint daemon.
A startup snapshot would require a daemon restart, and copying changes into
projects would require synchronization and partial-failure reporting.

Recommendation: resolve the machine settings on each config read. Existing
Codex processes keep their startup permissions and must be restarted.
