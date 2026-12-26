# Architecture

PurePoint has three components: a CLI, a daemon, and a macOS app. They communicate over a Unix socket using NDJSON.

## System diagram

```
┌──────────┐     NDJSON/Unix Socket     ┌──────────────┐
│  pu CLI  │ <────────────────────────> │  pu-engine   │
└──────────┘                            │  (daemon)    │
                                        │              │
┌──────────┐     NDJSON/Unix Socket     │  PTY Host    │
│  macOS   │ <────────────────────────> │  Sessions    │
│  App     │                            │  Triggers    │
└──────────┘                            │  Reaper      │
                                        └──────────────┘
```

- The CLI auto-starts the daemon if not running
- The macOS app launches the daemon in `--managed` mode (exits when parent dies)
- Protocol version handshake via `Health` request
- See [IPC API Reference](../reference/ipc-api.md) for the full protocol

## Rust crate structure

```
crates/
├── pu-core/       # Shared types library (no async deps)
├── pu-transport/  # Sockets and named pipes to the daemon
├── pu-tools/      # The daemon client, and PurePoint's tools over MCP
├── pu-engine/     # Daemon binary (async, tokio)
└── pu-cli/        # CLI binary (thin client), and `pu mcp`
```

### Dependency graph

```
pu-transport ──> pu-core
pu-tools ──> pu-core, pu-transport
pu-cli ──> pu-core, pu-transport, pu-tools
pu-engine ──> pu-core, pu-transport

pu-cli --dev--> pu-engine  (integration tests)
```

### pu-core

Pure data types, serialization, and file I/O. No async runtime.

| Module | Responsibility |
|---|---|
| `types/` | Domain types: Manifest, AgentEntry, WorktreeEntry, Config, AgentStatus |
| `protocol/` | IPC Request/Response enums (49 Request variants), protocol version, grid types |
| `manifest.rs` | Atomic read/write/update with file locking |
| `config.rs` | Config loading from `.pu/config.yaml` |
| `paths.rs` | All filesystem path conventions |
| `template.rs` | Prompt template parsing, rendering, CRUD |
| `agent_def.rs` | Agent definition YAML format, CRUD |
| `swarm_def.rs` | Swarm composition format, CRUD |
| `trigger_preset.rs` | Trigger preset files |
| `trigger_migration.rs` | Converts the trigger formats of older versions, once |
| `id.rs` | ID generation (wt-/ag- prefixed, UUID sessions) |
| `validation.rs` | Resource name validation (path traversal protection) |
| `serde_defaults.rs` | Default value helpers for serde deserialization |
| `error.rs` | PuError enum with error codes |

### pu-engine

Async daemon. Depends on pu-core + tokio + nix + tracing + libc + indexmap.

| Module | Responsibility |
|---|---|
| `main.rs` | Entry point, arg parsing, server loop |
| `engine/` | Core business logic, request dispatch, state management |
| `ipc_server/` | Unix socket server, NDJSON framing, connection handling |
| `pty_manager.rs` | PTY spawn via fork/setsid/execvp, process monitoring |
| `output_buffer.rs` | 4MB circular buffer with idle detection |
| `agent_monitor.rs` | Effective status computation |
| `attach_handler.rs` | APC escape parsing for terminal resize |
| `git.rs` | Worktree creation, hook installation |
| `gate.rs` | Runs checks: a command with a time limit that stops its whole process tree, and the commit checks of a Git hook |
| `daemon_lifecycle.rs` | PID file management, cleanup |

**`engine/` submodules:** `agent_lifecycle.rs`, `definitions/` (CRUD handlers for templates, agents, swarms, triggers), `helpers.rs`, `pty_operations.rs`, `session_repair.rs`, `spawn.rs`, `status.rs`, `subscriptions.rs`, `triggers.rs` (requests), `trigger_state.rs` (rules), `trigger_executor.rs`, `worktree_ops.rs`

### pu-cli

Thin client. Depends on pu-core + clap + tokio + owo-colors + shell-words + which.

| Module | Responsibility |
|---|---|
| `main.rs` | Clap CLI definitions (21 commands) |
| `client.rs` | NDJSON-over-Unix-socket request sender |
| `daemon_ctrl.rs` | Daemon auto-start with health polling |
| `commands/` | One module per CLI command |
| `output/` | Human-readable and JSON output formatting (agents, definitions, execution, formatters, system) |

## macOS app

SwiftUI + AppKit application.

| Layer | Key files | Responsibility |
|---|---|---|
| Entry | `purepoint_macosApp.swift` | App lifecycle, AppState creation |
| State | `AppState`, `SidebarState`, `GridState` | Observable state management |
| Models | `ManifestModel`, `AgentModel`, `WorkspaceModel` | Data models (Codable for manifest) |
| Services | `WorkspaceService`, `DaemonClient`, `CLIInstaller` | Daemon communication, CLI installation |
| Views | `Views/` (~60 files) | SwiftUI views organized by feature |
| Terminal | `TerminalViewCache`, `ScrollableTerminal` | SwiftTerm integration with LRU caching |

Communication: The app uses `DaemonClient` (NDJSON over Unix socket) mirroring the Rust protocol types.

## Key patterns

### Manifest as source of truth

`.pu/manifest.json` is read/written by both Rust and Swift. Atomic writes (temp + rename), file locking (fs4), camelCase JSON keys for Swift Codable compatibility.

### Three-state agent model

Agents have exactly 3 states: `streaming`, `waiting`, `broken`. Computed from PTY output patterns and process state. Backward-compatible deserialization from legacy 8-state model.

### Local/global scope

Templates, agent defs, swarm defs, and trigger presets all follow the same pattern: `.pu/{type}/` (local) and `~/.pu/{type}/` (global). Local shadows global. See [Concepts: Scope](../guide/concepts.md#scope).

### Engine state

The `Engine` struct holds all runtime state:
- `sessions`: HashMap of agent handles (pid, master_fd, output_buffer)
- `grid_channels` / `status_channels`: Broadcast channels per project
- `registered_projects`: Projects the daemon knows about
- Background tasks: session reaper (30s)

## Data flows

### Spawn flow

1. CLI sends `Spawn` request to daemon
2. Engine loads config, resolves agent type and launch args
3. Engine creates worktree (if needed) via `git worktree add`
4. PTY Manager forks, calls `setsid` + `execvp` to start agent
5. Engine injects prompt via stdin (claude/terminal) or CLI arg (codex/opencode)
6. Manifest updated with new worktree and agent entries
7. macOS app's ManifestWatcher picks up the change

### Output flow

1. Agent writes to PTY
2. OutputBuffer captures bytes in 4MB circular buffer
3. Attach stream sends hex-encoded chunks to connected clients
4. Logs request reads last N bytes from buffer
5. Idle detection: shell prompt patterns or 30s silence

### Trigger flow

1. A chat's turn ends, and its triggers on that event become due (`trigger_state.rs`)
2. While the chat is idle, its task takes one step: send the next message, or run the next check (`trigger_executor.rs`)
3. The request ID is saved before a message is sent; its receipt settles the step
4. A failed check's output is sent back, up to the loop's limit
5. Triggers and their state are in the agent's manifest entry
