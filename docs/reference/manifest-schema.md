# Manifest Schema

The manifest at `.pu/manifest-v2.json` is the source of truth for workspace state. The daemon manages it.

All fields use camelCase JSON serialization. The daemon requires version 2.
Follow the [worktree upgrade guide](../guide/workflows/nested-worktrees.md#upgrade-projects-from-before-v0140)
to upgrade the owning host, retire older writers, and preview and apply the
conversion from version 1. The command leaves the daemon's running state alone.
An already-converted result confirms the manifest format. If startup recovery is
still pending, complete the one-time relaunch after the entire batch. Migration moves
`.pu/manifest.json` to `.pu/manifest.v1.json.bak` before publishing the new file.
Both fresh initialization and migration reserve the legacy pathname with an
inactive link. It resolves to no file, so v1 create and spawn requests refuse
before acting on Git and v1 init cannot recreate the old manifest. Projects
need a filesystem that supports symbolic links on Unix or junctions on Windows.
A retry can finish from the backup after an interrupted conversion.

## Root object

```json
{
  "version": 2,
  "projectRoot": "/path/to/project",
  "worktreesById": {},
  "agents": {},
  "createdAt": "2026-03-08T00:00:00Z",
  "updatedAt": "2026-03-08T12:00:00Z"
}
```

| Field | Type | Description |
|---|---|---|
| `version` | number | Schema version (currently `2`) |
| `projectRoot` | string | Absolute path to the project |
| `worktreesById` | map&lt;string, WorktreeEntry&gt; | Worktrees keyed by worktree ID |
| `agents` | map&lt;string, AgentEntry&gt; | Root-level agents keyed by agent ID |
| `createdAt` | datetime | When the workspace was initialized |
| `updatedAt` | datetime | Last modification timestamp |

## WorktreeEntry

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | string | yes | Format: `wt-{8chars}` |
| `name` | string | yes | Human-readable name (git branch slug) |
| `path` | string | yes | Absolute path to worktree directory |
| `branch` | string | yes | Git branch name, typically `pu/{name}` |
| `baseBranch` | string | no | Base branch (e.g., `"main"`) |
| `parentWorktreeId` | string or null | yes | Same-project parent worktree ID, or null for a top-level worktree |
| `status` | WorktreeStatus | yes | Lifecycle state |
| `agents` | map&lt;string, AgentEntry&gt; | yes | Agents in this worktree |
| `createdAt` | datetime | yes | ISO 8601 |
| `mergedAt` | datetime | no | When the worktree was merged |

### WorktreeStatus

| Value | Description |
|---|---|
| `active` | Worktree is in use |
| `merging` | Merge in progress |
| `merged` | Successfully merged |
| `failed` | Merge or operation failed |
| `cleaned` | Worktree removed and cleaned up |

## AgentEntry

| Field | Type | Required | Description |
|---|---|---|---|
| `id` | string | yes | Format: `ag-{8chars}` |
| `name` | string | yes | Human-readable name |
| `agentType` | string | yes | `claude`, `codex`, `opencode`, or `terminal` |
| `status` | AgentStatus | yes | Current state |
| `prompt` | string | no | Initial prompt text |
| `startedAt` | datetime | yes | When the agent was spawned |
| `startedBy` | string[] | no | Who started it, nearest first: agents (`ag-…`) up to the person, or to the machine or device (`m-…`, `d-…`) that asked, and the machine that passed it on for a device. Absent when the person did |
| `completedAt` | datetime | no | When the agent exited |
| `exitCode` | number | no | Process exit code |
| `error` | string | no | Error message if failed |
| `pid` | number | no | OS process ID |
| `sessionId` | string | no | UUID v4 session identifier (claude agents) |
| `suspended` | bool | no | Whether the agent is suspended |
| `suspendedAt` | datetime | no | When suspended |
| `command` | string | no | Shell command used to spawn |
| `planMode` | bool | no | Whether spawned in plan/architect mode |
| `role` | string | no | The [role](../guide/roles.md) it was started in, unless that is `full`. What it may do is in the daemon's database, not here |
| `triggers` | StoredTrigger[] | no | A chat's triggers, in the order they run |
| `triggerRevision` | number | no | Goes up with every change to `triggers` |
| `triggerTurn` | string | no | The last turn its triggers took into account; empty before the first |

### AgentStatus

| Value | Description |
|---|---|
| `streaming` | Active, producing output |
| `waiting` | Alive but idle, or suspended |
| `broken` | Process exited |

### StoredTrigger

A trigger as in the [IPC reference](ipc-api.md#triggers), and what only the daemon needs to run it:

| Field | Type | Required | Description |
|---|---|---|---|
| `due` | bool | no | Its turn has come in the current pass |
| `sending` | object | no | Its message on the way to the chat: `request_id`, the `outcome` sending it means, and how many of the waiting `events` it covers. Saved before sending; the chat's receipt then says whether the chat has it |
| `sent` | string | no | Request ID of its message whose turn has not ended |
| `waiting` | object[] | no | Events to act on once the chat is idle |
| `taken` | string[] | no | Keys of the events it has taken, so none reaches it twice |

## Persistence

- **Writes**: Atomic via temp file, fsync, rename
- **Locking**: Advisory exclusive lock at `.pu/manifest.json.lock` via `fs4` during updates and migration
- **Watching**: macOS app uses GCD `DispatchSource` with 50ms debounce

## Backward Compatibility

- **Old trigger fields** (`triggerName`, `triggerState`, `triggerSeqIndex`, `triggerTotal`, `triggerCheckpoint`, `gateAttempts`, `noTrigger`): converted to `triggers` once, before the daemon first writes the manifest
- **`suspended` field**: Inferred as `true` when `suspendedAt` is present (supports manifests created before the `suspended` field was added)
- **Old status values**: Automatically mapped to new values during deserialization:
  - `spawning`, `running` → `streaming`
  - `idle`, `suspended` → `waiting`
  - `completed`, `failed`, `killed`, `lost` → `broken`

## Example

```json
{
  "version": 2,
  "projectRoot": "/Users/jono/myproject",
  "worktreesById": {
    "wt-abc12345": {
      "id": "wt-abc12345",
      "name": "fix-auth",
      "path": "/Users/jono/.pu/worktrees/myproject-1a2b3c4d/wt-abc12345",
      "branch": "pu/fix-auth",
      "baseBranch": "main",
      "parentWorktreeId": null,
      "status": "active",
      "agents": {
        "ag-xyz98765": {
          "id": "ag-xyz98765",
          "name": "Claude",
          "agentType": "claude",
          "status": "streaming",
          "prompt": "Fix the authentication bug in login.ts",
          "startedAt": "2026-03-08T12:05:00Z",
          "pid": 12345,
          "sessionId": "550e8400-e29b-41d4-a716-446655440000"
        }
      },
      "createdAt": "2026-03-08T12:00:00Z"
    }
  },
  "agents": {
    "ag-root1111": {
      "id": "ag-root1111",
      "name": "Researcher",
      "agentType": "claude",
      "status": "waiting",
      "prompt": "Research the codebase structure",
      "startedAt": "2026-03-08T11:00:00Z",
      "sessionId": "a1b2c3d4-e5f6-47a8-b9c0-d1e2f3a4b5c6",
      "planMode": true
    }
  },
  "createdAt": "2026-03-01T00:00:00Z",
  "updatedAt": "2026-03-08T12:05:30Z"
}
```
