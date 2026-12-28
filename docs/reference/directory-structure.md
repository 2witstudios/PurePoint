# Directory Structure

PurePoint uses two directory trees: a project-level `.pu/` directory and a global `~/.pu/` directory.

## Project directory (`.pu/`)

Created by `pu init` in your project root.

```
.pu/
├── manifest.json          # Workspace state (source of truth)
├── config.yaml            # Project configuration, can be shared in git
├── config.local.yaml      # This machine's agent settings, not shared
├── agent-context/         # Written by the daemon for every agent launch
│   └── {agent-id}.md      # Workspace context note (path in PU_AGENT_CONTEXT)
├── workspaces.json        # Workspaces, panes and tabs (with who opened each), saved by the app
├── prompts/               # Per-agent prompt files
│   └── {agent-id}.md     # Prompt used for a specific agent
├── templates/             # Saved prompt templates (local scope)
│   └── {name}.md         # Markdown with YAML frontmatter
├── agents/                # Saved agent definitions (local scope)
│   └── {name}.yaml       # Agent def YAML
├── roles/                 # What agents may do, approved by the person
│   └── {name}.yaml       # Role YAML
├── swarms/                # Saved swarm definitions (local scope)
│   └── {name}.yaml       # Swarm def YAML
└── triggers/              # Trigger presets (local scope)
    └── {name}.yaml       # Trigger preset YAML
```

### Key files

| File | Format | Managed by | Editable |
|---|---|---|---|
| `manifest.json` | JSON | Daemon | No (daemon-managed) |
| `config.yaml` | YAML | User / `pu init` | Yes |
| `config.local.yaml` | YAML | User / PurePoint's settings | Yes |
| `agent-context/` | Markdown | Daemon | No (rewritten at each launch) |
| `workspaces.json` | JSON | PurePoint app | No (app-managed) |

### Definition directories

Templates, agent defs, swarm defs, and trigger presets are all user-editable. You can create them via CLI commands or by writing YAML/Markdown files directly. See the corresponding docs for file formats:

- Templates: [Templates and Definitions](../guide/workflows/templates-and-definitions.md)
- Config: [Configuration](../guide/configuration.md)
- Triggers: [Triggers](../guide/workflows/triggers.md)

## Global directory (`~/.pu/`)

Created automatically. Holds daemon runtime files and global-scope definitions.

```
~/.pu/
├── bin/
│   └── pu                 # CLI binary (installed by macOS app)
├── daemon.sock.lock            # Single-instance lock held by the running daemon
├── daemon.sock.pid             # Daemon process ID
├── daemon.sock            # Unix domain socket for IPC
├── daemon.log             # Daemon stderr log
├── worktrees/             # Worktree homes, one per project (see worktrees.dir)
│   └── {name}-{hash8}/    # A project's home: .pu-project.json, .trash/
│       └── wt-{id}/      # Individual worktree checkout
├── templates/             # Global prompt templates
├── agents/                # Global agent definitions
├── roles/                 # This machine's roles
├── state/daemon.sock/own-tools/  # The person's own tools: tools.json, secrets.json, offers.json, computer.json, computer-kept.json (private)
├── swarms/                # Global swarm definitions
└── triggers/              # Global trigger presets
```

### Runtime files

| File | Purpose | When present |
|---|---|---|
| `daemon.sock.lock` | Exclusive `flock` that makes one daemon the owner of the socket; released by the kernel when the daemon exits | Always (the lock, not the file, marks a live daemon) |
| `daemon.sock.pid` | PID of the running daemon, so the app can stop one it cannot reach | While daemon is running (both modes) |
| `daemon.sock` | Unix socket for CLI-to-daemon communication | While daemon is running |
| `daemon.log` | Daemon stderr output for debugging. Only its owner can read it. The first start of this version empties what older ones wrote | Until you delete it |
| `daemon.log.renewed` | Says that `daemon.log` was emptied that once | Keep it: without it the log is emptied again |

### CLI binary

The macOS app installs `pu` and `pu-engine` to `~/.pu/bin` on launch (copied to a temporary file, then renamed into place, so a running daemon is never modified). Add it to your PATH:

```sh
export PATH="$HOME/.pu/bin:$PATH"
```

## ID formats

| Entity | Format | Example |
|---|---|---|
| Worktree | `wt-{8 alphanumeric}` | `wt-abc12def` |
| Agent | `ag-{8 alphanumeric}` | `ag-xyz98765` |
| Session | UUID v4 | `550e8400-e29b-41d4-a716-446655440000` |

Character set: `[a-z0-9]` (36 characters).
