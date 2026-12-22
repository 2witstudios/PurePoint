# Machines

**Maturity: SPECIFIED** | ID Prefix: MACH | Dependencies: `architecture/ipc-api.md`, `architecture/daemon-engine.md`, `architecture/desktop-app-integration.md`, `product/desktop-app.md`, `product/cli.md`, `product/ipad-app.md`, `product/windows-app.md`

## Purpose

Let one PurePoint app (and the `pu` CLI) work with the PurePoint daemons on the user's other machines. A remote machine is not a new kind of agent or a new execution protocol. It is another place where PurePoint already runs: its daemon owns its projects, worktrees, agents and processes, and the app shows and drives them the same way it shows local ones.

Machines reach each other through the **mesh**: a set of machines that trust one signed policy. How a mesh is made, joined, governed and routed is specified in [daemon-engine.md](../architecture/daemon-engine.md) (DAEMON-013 to DAEMON-016). This page specifies what an app or the CLI does with a machine once it is in the mesh.

## Conceptual Model

- **Machine** = a member of the mesh: its member ID (`m-…`) and its name in the mesh roster. There is no other list of machines. `machineId == nil` means this machine.
- **Daemon endpoint** = the socket an app talks to. This machine's is `~/.pu/daemon.sock`. For every other machine the local daemon serves a virtual socket, `~/.pu/mesh/machines/<member id>/daemon.sock` (on Windows, the named pipe derived from that path). It speaks the same protocol.
- **Project identity** = `(machineId, projectRoot)`. The same path on two machines is two checkouts.
- Everything a remote project does goes through its daemon endpoint: status, spawn, attach, worktrees, files, git.

```
PurePoint app
  ├── ~/.pu/daemon.sock                               → local daemon
  └── ~/.pu/mesh/machines/<member id>/daemon.sock     → local daemon ═ mesh session ═ that machine's daemon

pu CLI
  └── ~/.pu/daemon.sock → local daemon ═ mesh session ═ that machine's daemon
```

A mesh session is TLS 1.3 between the two daemons, each proving its member certificate. It runs over a direct connection when there is one, and otherwise through the mesh's hub, which passes on bytes it cannot read. Apps and the CLI never dial another machine or hold a mesh key.

## Decisions

! [MACH-002] The daemon protocol is reused unchanged on every endpoint. There is no second protocol for remote machines; the mesh session authenticates the calling machine and the target's daemon authorizes each request (IPC-004).
! [MACH-003] Nothing starts a daemon on another machine. A virtual socket never starts one, and a command aimed at another machine never starts a local daemon in its place. Keeping a machine's daemon running is that machine's own job (`pu daemon install`).
! [MACH-004] The remote daemon owns its agents. Disconnecting, quitting the app or losing the network never stops remote work.
! [MACH-005] A checkout's identity is `(machineId, projectRoot)` (`ProjectKey`): it addresses the checkout's daemon and keys its workspace, selection, layout and draft state; local keys keep their existing form. A project's identity is its project ID from the daemon's git identity report (RF-6, MESH-PROJ.2): checkouts reporting the same ID are one project, and project-level state (order, the project row's expansion) is keyed by it. A daemon that reports no identity falls back to the checkout key.
! [MACH-006] The CLI targets a machine only explicitly, since agent IDs can collide across daemons: `--machine <name>`, a `<machine>:<id>` address, or `pu spawn --at <machine>`. Each resolves a name the same way: this machine (`local`, or its own name), then the mesh roster by member ID or exact name (DAEMON-015). There is no implicit fan-out; `pu status --mesh` asks every machine only when asked to. `pu spawn` without `--at` runs here, and a project's default location only seeds the apps' location picker.
! [MACH-007] File and git access for any project goes through a project host abstraction; remote projects use the daemon file/git requests below, confined to registered project roots, their worktrees and agent transcript directories. A registered root that now resolves into a dot-directory of `$HOME` though it was registered elsewhere (its folder replaced by a link) is no root, and a file request never writes a link (MESH-ISSUE.57).
! [MACH-013] A mesh session carries any number of daemon connections as channels of one multiplexed stream (`pu_transport::mux`, below). One connection per machine means a network blip costs one reconnect, not one for every open pane and request.
! [MACH-014] A client's work for a remote machine follows the machine's connection state. While the machine is not connected, its subscriptions, project refresh, file and git requests and attaches make no attempts of their own: only the machine's supervisor probes it. Once it is connected again, they resume with jitter.
! [MACH-015] An attach to an agent that still exists never gives up because a machine is unreachable. Its retry count resets after every successful attach, and a failure while its machine is not connected waits for the machine instead of using up retries. The daemon replays the agent's buffer on every attach (IPC-002), so no output is lost across the gap.
! [MACH-016] Reconnecting reacts to events as well as time. Waking from sleep, a network path change and returning to the foreground reset the reconnect backoff and probe or reconnect every machine at once. Reconnect backoff is 1, 2, 4, 8, then 15 s with equal jitter (a uniformly random delay between half and all of the step) on every client, and on a daemon's link to the hub.
! [MACH-018] A machine that cannot be reached shows why, in the words of the shared mesh error table (`docs/reference/fixtures/mesh-errors`): not granted, revoked, wrong identity, older version, or no route. Each client keeps an in-memory connection log of the last 50 drops and recoveries per machine. "Offline" alone does not tell a user what to fix.
! [MACH-021] (V8) A machine joins a mesh with a code. `pu mesh invite` on any machine in the mesh prints `pu mesh join <code>`, which works once, within 15 minutes; the new machine shows a short code (`m-abc123`) and waits, and an admin approves it after comparing the two (`pu mesh pending`, `pu mesh approve`). The code pins the mesh and the machine that made it and holds no key, so an approval is always needed. The daemon does the waiting, for up to a day and across restarts; `pu mesh leave` cancels it. The new machine dials the other directly or through the hub, so one of them must be reachable that way. Every failure says what happened and what to do. A machine that was removed gets a new key and joins as a new member (after `pu mesh leave`, when it never heard it was removed); one that only left keeps its key and its ID, and comes back as what it was, which the pending list says. Machines are full members: an approval takes a preset only for a phone or tablet.

MACH-001, MACH-008 to MACH-012, MACH-017, MACH-019 and MACH-020 specified machines reached over SSH. They are retired and their numbers are not reused.

## Requirements

- Given a machine in the mesh with a running daemon, should list its registered projects, worktrees and agents under that machine.
- Given a remote daemon with an unsupported protocol version, should show the machine as incompatible and make no other requests.
- Given an unreachable machine, should show it offline and retry with backoff without blocking local projects.
- Given a remote agent, should attach, send input, resize and kill it exactly like a local agent.
- Given a remote terminal, should open clicked web URLs and OSC 8 hyperlinks on the viewing Mac. Text selection and Cmd+C/Cmd+V use that Mac's clipboard; ordinary clicks and drags are not sent to the remote TUI. Option-click/drag opts into remote mouse handling; Command-click stays local. Native selection covers the displayed terminal buffer, so scroll a fullscreen TUI to the desired text before selecting it.
- Given a file dropped on a remote agent's terminal, or an image pasted (Cmd+V) into any agent's terminal, should upload it to the agent's machine and type its path there without submitting, so the agent reads it like a local file. An image paste applies only when the clipboard holds no text.
- Given spawn or new worktree on a remote project, should run on that machine.
- Given a remote project, should browse, preview, edit and save files, show git status/diffs/review and persist workspace layouts on that machine.
- Given a save whose file changed remotely since it was read, should reject the write with a conflict.
- Given a file path outside the registered roots (including via `..` or symlinks), should refuse it.
- Given the same project path on two machines (or local and remote), should keep them as distinct projects.
- Given the app quits or the network drops, should leave remote agents running.
- Given `pu --machine <name> …` with that machine unreachable, should fail with an actionable error and never start a local daemon in its place.
- Given a name that is neither this machine nor in the mesh roster, should fail with `UNKNOWN_MACHINE` and say where it looked.
- Given state left by a version that reached machines over SSH (`~/.pu/machines.json` with its lock and interrupted writes, and `~/.pu/machines/`), should delete it once when the daemon starts, and never touch `~/.ssh` or `~/.pu/mesh/`.

### Connection resilience

- Given a channel whose consumer stops reading, should stop that channel's sender through its window and never buffer without limit, while the session's other channels keep flowing.
- Given a machine that went offline, should make no requests to it except its supervisor's probe, until it reports connected again.
- Given a machine that reconnects, should resubscribe its streams and reattach its panes after a uniformly random delay of 0–1 s each.
- Given an attach that succeeds after retrying, should reset its retry count.
- Given an attach failing while its machine is not connected, should wait until the machine reports connected and reattach, however long the outage lasts.
- Given a wake from sleep, a network path change or the app returning to the foreground, should reset every machine's reconnect backoff and probe or reconnect it at once.
- Given consecutive connect failures, should wait 1, 2, 4, 8, then 15 s, each scaled by a uniformly random factor in [0.5, 1].
- Given no usable network path, should show machines as waiting for the network and make no attempts until a path returns.
- Given a machine with drops, should list in its connection log the time and cause of each of the last 50 drops, and how long each took to recover.

## Sum Sheet

Machine = mesh member. Endpoint = the local daemon's virtual socket for it. Identity = (machine, root). Daemon owns work. Files and git over IPC. CLI targets explicitly.

## Interfaces

### CLI

- `pu --machine <name> <command…>` conflicts with `--socket`. `<name>` is a roster name or member ID. The local daemon carries the request to that machine. Project-scoped commands require `--project <root on that machine>`; agent-targeted commands resolve by ID there. Commands that work with files on this machine refuse it.
- `<machine>:<id>` addresses, `pu status --mesh` and `pu spawn --at` are specified in [DAEMON-015](../architecture/daemon-engine.md) and [cli.md](cli.md).

### Session multiplexing (MACH-013)

The stream inside a mesh session, a hub link and a device session. The implementation, server and client, is `pu_transport::mux`. The **server** is the side whose daemon answers the channels.

**Handshake.** The server first writes the line `PUMUX 1\n`. The client checks it, then writes `PUMUX 1\n` itself, and frames follow in both directions. Any other first line ends the session.

**Frames.** Each frame is a 4-byte big-endian length (of everything after it), a 1-byte type, a 4-byte big-endian channel id and a payload. The length is at least 5 and at most 65 541 (64 KiB of payload). A frame outside those bounds, an unknown type, a payload of the wrong size for its type, a frame sent in the wrong direction, or a frame for a channel id that was never opened is a protocol error: the side that sees it ends the whole session. A frame for a channel that already closed (any type, including an `open_ok` or `open_fail` answering an `open` the client abandoned with `close`) was in flight when it closed and is ignored. Because ids only increase, "never opened" is any id above the highest opened so far, and neither side has to remember closed ids.

| Type | Name | Direction | Channel | Payload |
|---|---|---|---|---|
| 1 | `open` | client → server | new id, nonzero and greater than every id opened before in the session (so never reused) | none |
| 2 | `open_ok` | server → client | the opened id | none |
| 3 | `open_fail` | server → client | the refused id | 1-byte reason (1 = no daemon, 2 = too many channels, 3 = other), then a UTF-8 message |
| 4 | `data` | both | an open channel | 1 – 65 536 bytes |
| 5 | `eof` | both | an open channel | none: the sender writes no more data (half-close) |
| 6 | `close` | both | an open channel | none: the channel is gone; the receiver drops it and replies `close` unless it already sent one |
| 7 | `window` | both | an open channel | 4-byte big-endian credit increase |
| 8 | `ping` | both | 0 | 8 opaque bytes |
| 9 | `pong` | both | 0 | the `ping`'s 8 bytes |

**Channels.** On `open` the server connects the channel to its daemon and answers `open_ok` or `open_fail`. A session holds at most 1024 open channels, the daemon's own connection limit (IPC-001). The daemon closing its side sends `eof`, then `close`. A client `eof` half-closes the daemon connection. A `close` from the client drops it.

**Flow control.** Each side may send at most 256 KiB of `data` on a channel beyond what the other side has granted with `window`. A receiver grants credit only as it delivers bytes onward (to the daemon socket, or to the channel's reader), so a stalled consumer stops only its own channel. Sending beyond the window is a protocol error.

**Liveness.** The client sends `ping` every 5 s. Two pings in a row unanswered within 10 s each mean the session is dead: the client fails every channel and closes it. The server ends a session after 60 s with nothing received, so one left by a vanished client does not keep holding daemon connections. Both sides write `ping`, `pong` and `window` ahead of queued `data` (they carry no channel bytes, so reordering them is safe), so bulk data on a slow link cannot hold a `pong` past its timeout. The rest are written a frame from each channel in turn, each channel's in order, so one channel streaming a full window holds a reply on another back by one frame, not by the window.

### Project registry

Each daemon owns the ordered, persistent registry of its projects. **Remove Project** on any client unregisters the selected project from that daemon. Clients follow the registry on reconnect or when it changes. A partial manifest inventory can supply available rows, while the project registry determines removals. Keep unrelated cached rows when membership cannot be determined.

Removal preserves the checkout, Git data, worktrees, layouts and `.pu/`. Explicit Open Project or `pu projects add` registers the saved project again. **Hide Project** stays a device-local choice. See [Removing and reopening projects](cli.md#removing-and-reopening-projects) for the suspend and retry behavior.

### Daemon file and git requests (protocol version 9)

All paths are absolute paths on the daemon host. Each is canonicalized and must lie inside a registered project root, one of its worktrees (a manifest worktree path counts only if it canonicalizes to a direct child of that project's worktree home, `~/.pu/worktrees/<project>-<hash>/` or its `worktrees.dir`, and never `/` or an ancestor of the root or `$HOME`), or an allowlisted agent transcript directory (`~/.claude/projects`, `~/.codex/sessions`, `~/.local/share/opencode`; read-only: `fs_write` and `fs_delete` refuse them). Git metadata (any path with a `.git` component) is also read-only, so a write cannot plant repository config such as `diff.external` for a later `git_exec`. Otherwise the daemon answers `Error { code: "path_not_allowed" }`. Binary data is standard base64.

| Request (`type`) | Fields | Response (`type`) |
|---|---|---|
| `fs_list` | `path`, `recursive` (default false), `include_hidden` (default true), `max_entries` (default 20000, clamped to 100000) | `fs_list_result { path, entries: [{ name, path, is_dir, is_symlink, size, modified_ms, ignored }], truncated }` |
| `fs_list` with `directories_only: true` (folder browsing, for choosing a project root) | `path` (absolute; `~` or a `~/` prefix names the daemon user's home), `include_hidden`, `max_entries` | `fs_list_result` listing only the directory's subdirectories (symlinks to directories included, `is_symlink` set), non-recursively, with `size`, `modified_ms` 0 and `ignored` false. The only fs request not confined to the roots above — there is no root yet — so it never reports files, contents or ignore state: directory names only, which the socket's owner can already reach. A daemon without it ignores the field and refuses the path (`path_not_allowed`) |
| `fs_stat` | `path` | `fs_stat_result { path, exists, is_dir, size, modified_ms, supports_exclusive_create? }` |
| `fs_read` | `path`, `max_bytes` (default 1048576, clamped to 8 MiB) | `fs_read_result { path, data_base64, size, modified_ms, truncated }`; regular files only, else `Error { code: "not_a_file" }` (`"is_directory"` for a directory) |
| `fs_write` | `path`, `data_base64`, `expected_modified_ms` (optional, `-1` requires a missing destination), `create_dirs` (default false) | `fs_write_result { path, size, modified_ms }` or `Error { code: "conflict" }` |
| `fs_delete` | `path` | `ok`; a root or any ancestor of one (such as a worktree home) is refused |
| `subscribe_fs` | `root`, `recursive` (default true) | `fs_subscribed`, then stream of `fs_event { root, paths: [String] }` (coalesced, ~200 ms). If a native recursive watch cannot be set up (e.g. the Linux inotify watch limit), the daemon polls the tree every 30 s instead |
| `git_exec` | `cwd`, `program` (`git` or `gh`), `args: [String]`, `stdin_base64` (optional), `timeout_ms` (default 30000, clamped to 120000) | `git_exec_result { exit_code, stdout_base64, stderr_base64, truncated }` (each stream capped at 8 MiB) |

`ignored` comes from `git check-ignore` relative to the repository containing `path` (given 10 s; on timeout nothing is reported ignored). `fs_write` creates its temp file with the existing file's mode, so a rewritten file is never more readable than before. `subscribe_fs` ends the stream when a client doesn't take an `fs_event` within 10 s. `Init` refuses `/`, `$HOME` and any ancestor of `$HOME` as a project root (`Error { code: "project_root_not_allowed" }`), refuses every other creating or changing request naming one (only `status`, `subscribe_status`, `read` and `kill` are served, for agents an older version recorded there), and never registers one of them as a project, even when `~/.pu/manifest.json` (left by an older version) makes `$HOME` look initialized. Entries for them in an existing registry are dropped on load, and they are never an fs or git root, since they would expose the whole home directory.

`git_exec` runs the program directly (no shell) with `cwd` confined like any other path, in its own process group (a timeout kills the whole group); `gh` uses the remote user's own auth. git runs with `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1` and `-c core.fsmonitor= -c core.hooksPath=/dev/null` prepended to the arguments, so neither user/system config nor a repository's fsmonitor or hooks run helpers. Arguments outside what the app sends are refused with `Error { code: "args_not_allowed" }`:

- Every git the daemon runs for a client — `git_exec` and `fs_list`'s `check-ignore` alike — runs with `-c safe.bareRepository=explicit` (a planted or cloned bare repository is never used), fsmonitor and hooks disabled, user/system config ignored (except the user's own `core.excludesFile`, passed through with `-c` so globally ignored files stay hidden; it then also takes precedence over a repository-level `core.excludesFile`), and `GIT_CEILING_DIRECTORIES` at the innermost root's parent (it never discovers an enclosing repository). `diff`, `diff-tree` and `log` always get `--no-ext-diff --no-textconv`. Options are a positive allowlist per subcommand — exactly those `GitService.swift` sends (so bundled short flags like `-RO<file>` and `ls-files -X<file>` are refused). Path operands must be `/dev/null` or relative without `..`, every `/`-separated segment must be a real name (no empty segment, so no trailing `/`, and no `.`), and any that exist must resolve inside the roots — for a final symlink to a file only the directories leading to it (git diffs it as its link text); a symlink to a directory must resolve inside, since `diff --no-index` follows it. This rule fails closed: on a remote project, the per-file diff of a tracked symlink to a directory outside the project (e.g. `shared -> ../common-lib`) is refused even inside a repository, where git would only show the link text.
- gh is limited to `pr list` (`--json`, `--limit`, `--head`), `pr diff <number>` and `auth status`, with no other options or arguments; its internal git calls get `safe.bareRepository=explicit` and the same fsmonitor/hook guards via `GIT_CONFIG_PARAMETERS`, plus the ceiling directory.
- `subscribe_fs` never follows symlinks out of the root. `Diff` and `Pulse` run git only in worktrees the daemon itself made (direct children of the project's worktree home, since the manifest is client-writable), and refuse bare repositories and fsmonitor there too.
- `.pu/` definitions that make the daemon run agents or commands — `agents`, `triggers`, `swarms`, `templates` and `config.yaml` (agent commands) — are read-only to `fs_write`/`fs_delete` (writing them is as strong as `Spawn`); the app writes only its layout files under `.pu/`.
- Git metadata is matched as git and macOS see it: any path component equal to `.git` ignoring ASCII case and the zero-width code points HFS+ ignores (`.GIT`, `.g\u200cit`) is read-only.
- git takes a positive allowlist of read-only subcommands, exactly those `GitService.swift` runs: `status`, `diff`, `diff-tree`, `log`, `rev-parse`, `rev-list`, `merge-base`, `ls-files`, `for-each-ref`, and `symbolic-ref` in its read form only (`[--short] <name>`). Every other subcommand — `config`, `grep`, `worktree`, `init`, `bundle`, `format-patch`, `hash-object`, `cat-file`, aliases, … — is refused.
- git global options before the subcommand are limited to `--literal-pathspecs`, `--glob-pathspecs`, `--noglob-pathspecs`, `--icase-pathspecs`, `--no-pager`, `--no-optional-locks`, `--no-replace-objects` and `-c core.quotePath=<value>` (so `-C`, other `-c` keys, `--git-dir`, `--work-tree`, `--exec-path`, `--namespace`, `--config-env` are refused).
- `--no-index` is allowed only as `diff [options] --no-index [options] -- <a> <b>` where each of `<a>`, `<b>` is `/dev/null` or a relative path of plain names.

### Attachments (protocol version 12)

| Request (`type`) | Fields | Response (`type`) |
|---|---|---|
| `attach_file` | `upload_id` (1–64 of `[A-Za-z0-9_-]`), `name`, `offset` (default 0), `data_base64`, `done` (default false) | `attach_file_result { received, path }`; `path` only after the `done` chunk |

A client sends a file to the daemon's machine in order, in chunks small enough for the 1 MB request line (the app sends 512 KiB of raw data per chunk). `offset` must equal the bytes already received for that `upload_id`, or the daemon answers `Error { code: "offset_mismatch" }`; offset 0 starts the upload over. The file is written to `~/.pu/attachments/<upload_id>/<name>` (directory mode 0700), where `name` is reduced to a plain file name: no directory parts, control characters or leading dots, at most 200 bytes, `attachment` if nothing is left. Bytes collect in `.partial` and are renamed to the name on `done`. Uploads are limited to 64 MiB (`Error { code: "too_large" }`, and the upload is discarded). Each new upload first removes upload directories untouched for 7 days. The directory is outside every repository, so attachments never appear in git status or a diff.

The app then types the returned path, shell-escaped, into the agent's terminal with `input` (`submit: false`), the same as a local file drop. The iPad's agent panes do the same for picked photos and files, pasted images and drops (REQ-IPAD-041). The iPhone sends the same `attach_file` chunks over its mesh device session, and adds the returned paths to its agent prompt draft. A request from another machine is authorized by the mesh policy like every other request (DAEMON-013).

## Edge Cases

- **Daemon restarted remotely**: requests reconnect per call and streams resubscribe like local ones.
- **Dropped folder or unreadable file on a remote agent**: the drop is refused with a beep; nothing is uploaded or typed.
- **Large files**: reads over `max_bytes` return `truncated: true`; the editor treats them like local files over the preview limit. Writes are bounded by the 1 MB request line, so saves above ~750 KB of content are refused with a clear error.
- **Agent/worktree id collision across machines**: ids are 8 random base36 characters (~2.8×10¹² space), so the app's terminal cache and pane surfaces key agents by id alone. A collision would only arise from copying a daemon's `.pu` state between machines; the CLI is unaffected because `--machine` scopes every request to one daemon.
- **Remote layout changed elsewhere** (another Mac, for example one applying an agent's `pu pane` or `pu tab` command; the daemon hands it to one app showing the project, the one subscribed longest, and others pick up the saved layout): layout saves are conditional on the document's modification time; on a conflict the app adopts the machine's document instead of overwriting it, and quitting only writes layouts with unsaved changes.
- **Remote files the editor cannot save** (over the ~750 KB request limit) open read-only; files over the 1 MB read limit show why they cannot open. Local copies for other apps are limited to 8 MB, quarantined (Gatekeeper checks them before anything runs), and removed when the app quits.
- **Slow or stalled links**: every remote file and git call runs off Swift's shared concurrency pool (a dedicated queue per git service and for host I/O), so a degraded machine cannot stall local projects.
- **Older remote daemon**: a protocol the app does not support shows the machine as incompatible; the user upgrades PurePoint on that machine.
- **Network change under a live connection**: TCP cannot follow an address change, so the connection dies. The path-change probe (MACH-016) replaces it at once instead of after two missed pings. A WireGuard overlay such as Tailscale gives each machine a stable address, so short roams do not drop the connection at all (`docs/guide/reliable-machine-connections.md`).
- **This machine's own daemon stopped**: every other machine is reached through it, so all of them show that this machine's daemon is not running, not that they are offline.

## Home sessions

The desktop sidebar ([desktop-app.md](desktop-app.md) APP-020) lists each machine by name above the projects; machines are not a level of the project tree. A machine's row holds the sessions running at its root, and its **+** opens that machine's launcher. Each machine's row in Settings › Devices (this machine and the other machines of its mesh) has **Home**, which opens that machine's newest Home session, else the terminal and agent launcher at the signed-in account's home directory. Project and worktree rows keep their own launch targets.

**Add Project…** in the machine launcher asks for a folder on that machine. An existing repository keeps its current history. A newly initialized Git repository gets an empty first commit so its first worktree can open without automatically staging files from the chosen folder. The registered folder appears as a checkout under its project (or as a new project) after Git and PurePoint initialization succeed.

Home agent IDs, receipts and layouts belong to the authenticated daemon account and live in its private state beside the project registry. They are separate from the home directory used as the process's working directory. Registering or removing a project does not affect Home sessions. Restarting a client can reattach to a live terminal. Restarting the daemon preserves the agent records and provider-native chat session identifiers. A machine that cannot report its Home workspace must never fall back to the machine running the UI.

Paired Apple clients receive Home sessions only after the owner grants the specific machine account under that device's access settings. Existing terminal and workspace permissions still determine what the device can do. Revoking the Home grant closes its terminal streams and fences pending Home requests. A saved grant belongs to the account workspace it was given for.
