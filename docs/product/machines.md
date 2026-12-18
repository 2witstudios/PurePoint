# Machines over SSH

**Maturity: SPECIFIED** | ID Prefix: MACH | Dependencies: `architecture/ipc-api.md`, `architecture/daemon-engine.md`, `architecture/desktop-app-integration.md`, `product/desktop-app.md`, `product/cli.md`, `product/ipad-app.md`, `product/windows-app.md`

## Purpose

Let one PurePoint app (and the `pu` CLI) work with PurePoint daemons running on other computers the user can already reach over SSH. A remote machine is not a new kind of agent or a new execution protocol. It is another place where PurePoint already runs: its daemon owns its projects, worktrees, agents and processes, and the app simply shows and drives them the same way it shows local ones.

## Conceptual Model

- **Machine** = a user-chosen name plus an SSH destination (`~/.ssh/config` alias or `user@host[:port]`). Machine id is a UUID. `machineId == nil` means local.
- **Daemon endpoint** = a Unix socket path the app/CLI talks to. Local is `~/.pu/daemon.sock`. On macOS and Linux, a machine's endpoint is a local socket that the system `ssh` forwards to `<remote $HOME>/.pu/daemon.sock`. On Windows, the local endpoint is a private named pipe and a machine has no local endpoint: each daemon connection is an `ssh.exe` exec relay (MACH-012).
- **Project identity** = `(machineId, projectRoot)`. The same path on two machines is two projects.
- Everything a remote project does goes through its daemon endpoint: status, spawn, attach, worktrees, files, git.

```
PurePoint app / pu CLI
  ├── ~/.pu/daemon.sock                      → local daemon
  └── ~/.pu/machines/<id>/daemon.sock  ─ssh -L→ remote ~/.pu/daemon.sock → remote daemon

PurePoint iPad app (no local daemon, no system ssh)
  └── SSH exec channel per daemon connection: `pu daemon proxy` ⇄ remote ~/.pu/daemon.sock
```

On iPad a machine's daemon endpoint is not a local socket. Each daemon connection is an SSH exec channel running `pu daemon proxy` on the machine (MACH-009, `ipad-app.md`). On Windows each daemon connection is one `ssh.exe` process running the same relay (MACH-012).

## Research Notes

**Researched: 2026-10-12.** The daemon protocol is newline-delimited JSON over a Unix stream socket with no client handshake beyond `Health` (`crates/pu-engine/src/ipc_server/mod.rs`). The socket is 0600 and the daemon accepts only peers with its own uid. OpenSSH Unix-socket forwarding (`ssh -L local.sock:remote.sock`, `StreamLocalBindUnlink`) carries it unchanged; sshd opens the remote socket as the authenticated SSH user, so the remote socket's permissions and the daemon's peer-uid check are the authorization boundary. Source: [ssh(1) -L](https://man.openbsd.org/ssh#L), [ssh_config(5) StreamLocalBindUnlink, ControlMaster](https://man.openbsd.org/ssh_config).

The CLI auto-starts a local daemon when its socket does not answer (`daemon_ctrl::ensure_daemon`). Pointed at a forwarded path that would delete the forward and bind a local daemon in its place, so remote endpoints must never auto-start.

The macOS app reads project files, runs `git`/`gh`, watches files and persists workspace layouts directly on the local filesystem. For remote parity those operations need daemon requests.

Alternative considered: a dedicated mTLS worker protocol with enrollment, ledgers and guardians (PR #218, LAN mesh). Rejected for this scope: it creates a second execution protocol and a special "remote run" concept, while SSH already supplies identity, encryption and reachability and each daemon already owns its agents.

## Decisions

! [MACH-001] On macOS, transport is the system `/usr/bin/ssh` with Unix-socket forwarding and the user's own ssh config, agent and Keychain — PurePoint stores no keys or passwords. (iPad: MACH-009, MACH-010.)
! [MACH-002] The existing daemon protocol is reused unchanged over the forward — no second protocol; IPC-004 is answered for this transport by SSH authentication plus remote socket permissions.
! [MACH-003] Remote endpoints never auto-start a daemon. Starting a remote daemon is an explicit user action run over ssh on the remote machine.
! [MACH-004] The remote daemon owns its agents. Disconnecting, quitting the app or losing the network never stops remote work.
! [MACH-005] A checkout's identity is `(machineId, projectRoot)` (`ProjectKey`): it addresses the checkout's daemon and keys its workspace, selection, layout and draft state; local keys keep their existing form. A project's identity is its project ID from the daemon's git identity report (RF-6, MESH-PROJ.2): checkouts reporting the same ID are one project, and project-level state (order, the project row's expansion) is keyed by it. A daemon that reports no identity falls back to the checkout key.
! [MACH-006] The CLI targets a machine only through an explicit `--machine <name>` — agent ids can collide across daemons, so there is no implicit fan-out. Hub mesh P3 (MESH-ADDR) adds two more explicit forms and no implicit one: a `<machine>:<id>` address (a mesh computer through the local daemon's mesh session, or, for a name registered only here, the same SSH path as `--machine <name>`; a name that is both goes to the mesh and says so once), and `pu status --mesh`, which asks every computer in the mesh roster only when asked to. See [DAEMON-015](../architecture/daemon-engine.md). Hub mesh P7 (MESH-PLACE) adds `pu spawn --at <location>`: `local`, a mesh computer, or a registered SSH machine. It is always explicit: `pu spawn` without `--at` runs here, and the project's default location only seeds the apps' location picker.
! [MACH-007] File and git access for any project goes through a project host abstraction; remote projects use the daemon file/git requests below, confined to registered project roots, their worktrees and agent transcript directories. A registered root that now resolves into a dot-directory of `$HOME` though it was registered elsewhere (its folder replaced by a link) is no root, and a file request never writes a link (MESH-ISSUE.57).
! [MACH-008] On macOS, machines are registered in `~/.pu/machines.json`, shared by the app and the CLI. (iPad: MACH-011.)
! [MACH-009] On iPad, each daemon connection is an SSH exec channel running `pu daemon proxy`, a stdio-to-socket relay to the machine's `~/.pu/daemon.sock`. All channels share the machine's one primary SSH connection, and an overflow connection is added only when the server refuses a session channel (`MaxSessions`) — iOS has no system ssh, and SwiftNIO SSH cannot open `direct-streamlocal` forwards (`docs/research/ipad-ssh-transport.md`); the daemon protocol is unchanged (MACH-002) and the relay never starts a daemon (MACH-003).
! [MACH-010] On iPad, PurePoint stores one device SSH identity: an Ed25519 private key in the Keychain, device-only and never synchronized, generated on first launch or imported from an OpenSSH key. It also pins each machine's host key on first use, after explicit confirmation, and refuses a changed key until the pin is deliberately reset — iOS has no ssh agent, `~/.ssh` or `known_hosts`, so the app must hold the key and the trust MACH-001 leaves to the system.
! [MACH-011] On iPad, machines are registered in the app container's own `Application Support/PurePoint/machines.json` with the same schema, not synced with any Mac and without flock or `~/.ssh/config` — there is no shared home or CLI on iOS, and a Mac entry's ssh alias and key would not work from the iPad.
! [MACH-012] On Windows, a machine's daemon connection is one system `ssh.exe` (Win32-OpenSSH, or `PU_SSH`) per connection, running `pu daemon proxy` on the machine — Win32-OpenSSH has no `ControlMaster`, and a Unix-socket `-L` forward has no Windows endpoint to bind. The relay is the iPad's (MACH-009), and it still uses the user's own ssh config, agent and keys (MACH-001). The registry is `%USERPROFILE%\.pu\machines.json`, with the same schema, shared by the app and the CLI (MACH-008). See [windows-app.md](windows-app.md) WINAPP-013.
! [MACH-013] On Windows, the app carries all of a machine's daemon connections as channels of one multiplexed relay, `pu daemon proxy --mux`, over one long-lived `ssh.exe` per machine. A Windows client otherwise logs in over SSH for every probe, request and stream, and on a network blip every stream logs in again at once, tripping sshd `MaxStartups`, fail2ban, sshguard and `ufw limit`. The CLI keeps the per-connection relay (MACH-012), since each invocation is short-lived. A machine whose `pu` predates `--mux` falls back to the per-connection relay.
! [MACH-014] A client's work for a remote machine follows the machine's connection state. While the machine is not connected, its subscriptions, project refresh, file and git requests and attaches make no SSH attempts of their own: only the machine's supervisor reconnects. Once it is connected again, they resume with jitter. Independent retries multiply logins exactly when the server is most likely to refuse them.
! [MACH-015] An attach to an agent that still exists never gives up because a machine is unreachable. Its retry count resets after every successful attach, and a failure while its machine is not connected waits for the machine instead of using up retries. The daemon replays the agent's buffer on every attach (IPC-002), so no output is lost across the gap.
! [MACH-016] Reconnecting reacts to events as well as time. Waking from sleep, a network path change and returning to the foreground reset the reconnect backoff and probe or reconnect every machine at once. Reconnect backoff is 1, 2, 4, 8, then 15 s with equal jitter (a uniformly random delay between half and all of the step) on every client.
! [MACH-017] Every ssh command PurePoint runs passes `-o ConnectTimeout=10 -o TCPKeepAlive=yes`, and every long-lived one also passes `-o ServerAliveInterval=15 -o ServerAliveCountMax=3`. A dial to an unreachable host fails within 10 s, and a dead path is noticed even when ssh's own keepalive is blocked.
! [MACH-018] Every failed connection attempt is classified by cause (server refused the login, network, authentication, host key, `pu` missing, daemon stopped, other) from ssh's exit status and stderr. The machine shows that cause, and each client keeps an in-memory connection log of the last 50 drops and recoveries per machine. "Offline" alone does not tell a user whether to fix their network or their server.
! [MACH-019] `pu doctor --machine <name>` checks a machine for settings that cause drops and names the exact fix, changing nothing. Most remaining disconnects are caused by the server or the network, not by PurePoint.
! [MACH-020] (MESH-SSH, D-H5, R14) An SSH machine is reached through the mesh unless it is marked trusted. `pu mesh join --ssh <name>` (and Enrol in Devices) run on an admin and enrol the machine into the mesh, the SSH login standing as proof of control; the machine records the `member_id` it joined as, and from then on it is that mesh computer: `--machine` and the desktop apps use mesh sessions, whose routes include SSH itself (`ssh <host> pu mesh relay`, end-to-end TLS to that computer's edge). A raw forward of the remote daemon's owner socket runs every request with full authority, so it is used only for a machine with `trusted` set (`pu machine trust <name>`). A machine that is neither is refused with `NOT_ENROLLED`. The iPad, which runs no daemon and is a mesh device rather than a computer, keeps its exec relay (MACH-009).

## Requirements

- Given a new machine with a reachable SSH alias and a running daemon, should list its registered projects, worktrees and agents under that machine in the sidebar.
- Given a reachable machine whose daemon is stopped, should show it as connected with the daemon stopped and offer Start daemon; should not start it automatically.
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
- Given `pu --machine <name> …` with the daemon down or the tunnel unavailable, should fail with an actionable error and never start a local daemon.

### iPad (MACH-009 – MACH-011)

- Given `pu daemon proxy` with the daemon running, should copy stdin to `~/.pu/daemon.sock` and the socket's output to stdout, byte for byte, until either side closes.
- Given `pu daemon proxy` with no daemon answering, should exit 69 without starting one, and write its diagnostics to stderr only.
- Given an iPad daemon connection to a machine, should open one SSH exec channel running the relay command on that machine's SSH connection, multiplexed with the machine's other channels.
- Given a session channel refused by the server, should carry the connection on an overflow SSH connection to the same machine, and close that connection once it is idle.
- Given a relay that reports no daemon, should show Daemon stopped and offer Start daemon, which runs the start command over SSH.
- Given a missing `pu` on the machine (exit 127), should report an actionable error naming the machine.
- Given first launch on iPad, should generate an Ed25519 device identity in the Keychain (device-only, not synchronizable), and show its OpenSSH public key for copying.
- Given an imported OpenSSH Ed25519 private key, should store it in the Keychain in place of the generated identity, and never store its passphrase.
- Given a first connection from an iPad, should require explicit confirmation of the host key's SHA256 fingerprint, then pin it for that machine.
- Given a pinned machine presenting a different host key, should refuse before authentication until the pin is deliberately reset.
- Given the iPad machine registry, should read and write the `machines.json` schema in the app container, with atomic replacement, no flock, no `~/.ssh/config` and no sync.
- Given Add Machine on iPad, should store `ssh_host` as `user@host` or `user@host:port`, since there are no ssh config aliases.

### Connection resilience (MACH-013 – MACH-019)

- Given a Windows app connected to a machine whose `pu` supports `--mux`, should hold exactly one `ssh.exe` for that machine, however many projects, panes and requests are open.
- Given no `pong` within 10 s for two pings in a row on a multiplexed relay, should end that `ssh.exe` and reconnect, without waiting for ssh's own keepalive.
- Given a machine whose `pu` predates `--mux`, should fall back to one `ssh.exe` per connection and say on the machine that upgrading PurePoint there improves reliability.
- Given a channel whose consumer stops reading, should stop that channel's sender through its window and never buffer without limit, while the session's other channels keep flowing.
- Given a machine that went offline, should start no SSH logins for it except its supervisor's, until it reports connected again.
- Given a machine that reconnects, should resubscribe its streams and reattach its panes after a uniformly random delay of 0–1 s each.
- Given an attach that succeeds after retrying, should reset its retry count.
- Given an attach failing while its machine is not connected, should wait until the machine reports connected and reattach, however long the outage lasts.
- Given a wake from sleep, a network path change or the app returning to the foreground, should reset every machine's reconnect backoff and probe or reconnect it at once.
- Given no usable network path, should show machines as waiting for the network and make no SSH attempts until a path returns.
- Given consecutive connect failures, should wait 1, 2, 4, 8, then 15 s, each scaled by a uniformly random factor in [0.5, 1].
- Given a reconnect on macOS or Linux, should reuse the remote home directory resolved on the first connect.
- Given ssh failing before authentication with `kex_exchange_identification`, `Connection closed by remote host` or `Connection reset by peer`, should report that the server refused the login (rate limit or `MaxStartups`), not merely offline.
- Given a machine with drops, should list in its connection log the time, cause and ssh message of each of the last 50 drops, and how long each took to recover.
- Given `pu doctor --machine <name>`, should report what it found, a fix for each problem, and every check it skipped, and change nothing on either machine.

## Sum Sheet

Machine = SSH destination. Endpoint = forwarded socket (Mac, Linux) or exec relay per connection (iPad, Windows). Identity = (machine, root). Daemon owns work. Files and git over IPC. CLI targets explicitly. iPad keys and host pins live in the Keychain, and its registry lives in the container.

## Interfaces

### Machine registry `~/.pu/machines.json`

```json
{ "version": 1, "machines": [ { "id": "UUID", "name": "studio", "ssh_host": "studio-mac", "member_id": "m-…", "trusted": true } ] }
```

`name` is unique (case-insensitive) and is what `--machine` matches; `local` is reserved for this computer. `member_id` (absent until enrolled) is the mesh member the machine is, unique across machines; `trusted` (absent when off) is trusted SSH (MACH-020). The local forwarded socket for a machine is `~/.pu/machines/<id>/daemon.sock`; `~/.pu/machines` and each `<id>` directory are mode 0700 (Unix). Windows creates no forward sockets, and `machines.json` is a private file (owner-only DACL) written by atomic replace under an `fs4` lock on `machines.json.lock` (REQ-WINAPP-056).

### SSH forward (macOS and Linux)

```
/usr/bin/ssh -N -T -o BatchMode=yes -o ExitOnForwardFailure=yes \
  -o ConnectTimeout=10 -o TCPKeepAlive=yes \
  -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o StreamLocalBindUnlink=yes \
  -o ControlMaster=no -o ControlPath=none \
  -L <local sock>:<remote home>/.pu/daemon.sock <ssh_host>
```

Remote home is resolved once per connection with `ssh -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none <ssh_host> 'printf %s "$HOME"'`. Start daemon runs `ssh -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none <ssh_host> '<start command>'`, where the start command (one argument) is exactly `/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu health'`: `/bin/sh` makes it work whatever the remote login shell is (fish and csh can't parse the assignment), and the `PATH` prefix lets `pu` resolve (non-interactive SSH has a minimal `PATH`); `pu` then starts the `pu-engine` beside itself or in `~/.pu/bin`, never one found on `PATH`. It is given 60 s. The spawned daemon detaches into its own session with null stdio, so the SSH command returns and the daemon outlives it. `-o ControlMaster=no -o ControlPath=none` (on every ssh command) keeps a user's multiplexing config from routing a command through, or parking the forward on, a shared master that outlives it.

### iPad relay (MACH-009)

`pu daemon proxy [--socket <path>]` connects to the daemon socket and copies bytes in both directions until either side closes. It performs no handshake and never starts a daemon. It exits 0 after a normal close, 69 (`EX_UNAVAILABLE`) when no daemon answers, and 1 on any other failure. Diagnostics go to stderr only.

The iPad runs it as one SSH exec string, wrapped like the start command:

```
/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu daemon proxy'
```

Keychain items, registry location and the overflow-connection rule are specified in `ipad-app.md` (Interfaces).

### Windows relay (MACH-012)

The Windows app and `pu --machine` run `ssh.exe -T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 <ssh_host> <relay>` per daemon connection (the app only when the machine lacks the multiplexed relay, MACH-013) (`pu --machine` also passes `-o ControlMaster=no -o ControlPath=none`, which matter only when `PU_SSH` or `PATH` names a non-Win32 ssh that multiplexes), where `<relay>` is the iPad relay command above for a Unix machine, or `pu daemon proxy` for a Windows machine. No `-L` forward, `forward.lock`, `cli-<pid>.sock` or stale-forward sweep exists on Windows. Exit codes are the relay's (0, 69, 1), plus 127 or 9009 when `pu` is missing. Full contract: [windows-app.md](windows-app.md) (Interfaces, Remote relay).

### Multiplexed relay (MACH-013)

`pu daemon proxy --mux [--socket <path>]` carries any number of daemon connections over stdin and stdout. On a Unix machine it runs inside the same `/bin/sh` wrapper as the plain relay, with `exec pu daemon proxy --mux`. It never starts a daemon, writes diagnostics to stderr only and exits 0 when stdin closes. The implementation, server and client, is `pu_transport::mux`.

**Handshake.** The relay first writes the line `PUMUX 1\n`. The client checks it, then writes `PUMUX 1\n` itself, and frames follow in both directions. A `pu` without `--mux` exits 2 before writing anything (clap usage error), and the client treats that, or any first line other than `PUMUX <n>`, as no mux support and falls back to the per-connection relay. A relay that reads a client version other than `1` exits 1. Future versions bump `<n>`, and a client may offer only a version the relay announced.

**Frames.** Each frame is a 4-byte big-endian length (of everything after it), a 1-byte type, a 4-byte big-endian channel id and a payload. The length is at least 5 and at most 65 541 (64 KiB of payload). A frame outside those bounds, an unknown type, a payload of the wrong size for its type, a frame sent in the wrong direction, or a frame for a channel id that was never opened is a protocol error: the side that sees it ends the whole session. A frame for a channel that already closed (any type, including an `open_ok` or `open_fail` answering an `open` the client abandoned with `close`) was in flight when it closed and is ignored. Because ids only increase, "never opened" is any id above the highest opened so far, and neither side has to remember closed ids.

| Type | Name | Direction | Channel | Payload |
|---|---|---|---|---|
| 1 | `open` | client → relay | new id, nonzero and greater than every id opened before in the session (so never reused) | none |
| 2 | `open_ok` | relay → client | the opened id | none |
| 3 | `open_fail` | relay → client | the refused id | 1-byte reason (1 = no daemon, 2 = too many channels, 3 = other), then a UTF-8 message |
| 4 | `data` | both | an open channel | 1 – 65 536 bytes |
| 5 | `eof` | both | an open channel | none: the sender writes no more data (half-close) |
| 6 | `close` | both | an open channel | none: the channel is gone; the receiver drops it and replies `close` unless it already sent one |
| 7 | `window` | both | an open channel | 4-byte big-endian credit increase |
| 8 | `ping` | both | 0 | 8 opaque bytes |
| 9 | `pong` | both | 0 | the `ping`'s 8 bytes |

**Channels.** On `open` the relay connects to the daemon socket and answers `open_ok` or `open_fail`. Reason 1 matches the plain relay's exit 69, and the client reports it the same way (daemon stopped). A session holds at most 1024 open channels, the daemon's own connection limit (IPC-001). The daemon closing its side sends `eof`, then `close`. A client `eof` half-closes the daemon socket. A `close` from the client drops the daemon connection.

**Flow control.** Each side may send at most 256 KiB of `data` on a channel beyond what the other side has granted with `window`. A receiver grants credit only as it delivers bytes onward (to the daemon socket, or to the channel's reader), so a stalled consumer stops only its own channel. Sending beyond the window is a protocol error.

**Liveness.** The client sends `ping` every 5 s. Two pings in a row unanswered within 10 s each mean the session is dead: the client ends `ssh.exe`, fails every channel and reconnects through the supervisor. The relay exits (status 1) after 60 s with nothing received on stdin, so a relay left by a vanished client does not keep holding daemon connections. Both sides write `ping`, `pong` and `window` ahead of queued `data` (they carry no channel bytes, so reordering them is safe), so bulk data on a slow link cannot hold a `pong` past its timeout. The rest are written a frame from each channel in turn, each channel's in order, so one channel streaming a full window holds a reply on another back by one frame, not by the window.

**Windows client.** The app's per-machine session runs `ssh.exe -T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -o ControlMaster=no -o ControlPath=none <ssh_host> <mux relay>`, where `<mux relay>` is the wrapped command above for a Unix machine and `pu daemon proxy --mux` for a Windows machine. Every probe, request, subscription and attach for the machine is a channel. Opening a channel while the session is down waits for it, up to the request's own timeout.

### Project registry

Protocol 18 clients can connect to a protocol 17 remote daemon and fall back to `init` when that daemon rejects the new picker request. Durable removal and stale-init protection require the protocol 18 daemon.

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

`ignored` comes from `git check-ignore` relative to the repository containing `path` (given 10 s; on timeout nothing is reported ignored). `fs_write` creates its temp file with the existing file's mode, so a rewritten file is never more readable than before. `subscribe_fs` ends the stream when a client doesn't take an `fs_event` within 10 s. `Init` refuses `/`, `$HOME` and any ancestor of `$HOME` as a project root (`Error { code: "project_root_not_allowed" }`), refuses every other creating or changing request naming one (only `status`, `subscribe_status`, `read`, `channel_read` and `kill` are served, for agents an older version recorded there), and never registers one of them as a project, even when `~/.pu/manifest.json` (left by an older version) makes `$HOME` look initialized. Entries for them in an existing registry are dropped on load, and they are never an fs or git root, since they would expose the whole home directory.

`git_exec` runs the program directly (no shell) with `cwd` confined like any other path, in its own process group (a timeout kills the whole group); `gh` uses the remote user's own auth. git runs with `GIT_CONFIG_GLOBAL=/dev/null`, `GIT_CONFIG_NOSYSTEM=1` and `-c core.fsmonitor= -c core.hooksPath=/dev/null` prepended to the arguments, so neither user/system config nor a repository's fsmonitor or hooks run helpers. Arguments outside what the app sends are refused with `Error { code: "args_not_allowed" }`:

- Every git the daemon runs for a client — `git_exec` and `fs_list`'s `check-ignore` alike — runs with `-c safe.bareRepository=explicit` (a planted or cloned bare repository is never used), fsmonitor and hooks disabled, user/system config ignored (except the user's own `core.excludesFile`, passed through with `-c` so globally ignored files stay hidden; it then also takes precedence over a repository-level `core.excludesFile`), and `GIT_CEILING_DIRECTORIES` at the innermost root's parent (it never discovers an enclosing repository). `diff`, `diff-tree` and `log` always get `--no-ext-diff --no-textconv`. Options are a positive allowlist per subcommand — exactly those `GitService.swift` sends (so bundled short flags like `-RO<file>` and `ls-files -X<file>` are refused). Path operands must be `/dev/null` or relative without `..`, every `/`-separated segment must be a real name (no empty segment, so no trailing `/`, and no `.`), and any that exist must resolve inside the roots — for a final symlink to a file only the directories leading to it (git diffs it as its link text); a symlink to a directory must resolve inside, since `diff --no-index` follows it. This rule fails closed: on a remote project, the per-file diff of a tracked symlink to a directory outside the project (e.g. `shared -> ../common-lib`) is refused even inside a repository, where git would only show the link text.
- gh is limited to `pr list` (`--json`, `--limit`, `--head`), `pr diff <number>` and `auth status`, with no other options or arguments; its internal git calls get `safe.bareRepository=explicit` and the same fsmonitor/hook guards via `GIT_CONFIG_PARAMETERS`, plus the ceiling directory.
- `subscribe_fs` never follows symlinks out of the root. `Diff` and `Pulse` run git only in worktrees the daemon itself made (direct children of the project's worktree home, since the manifest is client-writable), and refuse bare repositories and fsmonitor there too.
- `.pu/` definitions that make the daemon run agents or commands — `agents`, `schedules`, `triggers`, `swarms`, `templates` and `config.yaml` (agent commands) — are read-only to `fs_write`/`fs_delete` (writing them is as strong as `Spawn`); the app writes only its layout files under `.pu/`.
- Git metadata is matched as git and macOS see it: any path component equal to `.git` ignoring ASCII case and the zero-width code points HFS+ ignores (`.GIT`, `.g\u200cit`) is read-only.
- git takes a positive allowlist of read-only subcommands, exactly those `GitService.swift` runs: `status`, `diff`, `diff-tree`, `log`, `rev-parse`, `rev-list`, `merge-base`, `ls-files`, `for-each-ref`, and `symbolic-ref` in its read form only (`[--short] <name>`). Every other subcommand — `config`, `grep`, `worktree`, `init`, `bundle`, `format-patch`, `hash-object`, `cat-file`, aliases, … — is refused.
- git global options before the subcommand are limited to `--literal-pathspecs`, `--glob-pathspecs`, `--noglob-pathspecs`, `--icase-pathspecs`, `--no-pager`, `--no-optional-locks`, `--no-replace-objects` and `-c core.quotePath=<value>` (so `-C`, other `-c` keys, `--git-dir`, `--work-tree`, `--exec-path`, `--namespace`, `--config-env` are refused).
- `--no-index` is allowed only as `diff [options] --no-index [options] -- <a> <b>` where each of `<a>`, `<b>` is `/dev/null` or a relative path of plain names.

### Attachments (protocol version 12)

| Request (`type`) | Fields | Response (`type`) |
|---|---|---|
| `attach_file` | `upload_id` (1–64 of `[A-Za-z0-9_-]`), `name`, `offset` (default 0), `data_base64`, `done` (default false) | `attach_file_result { received, path }`; `path` only after the `done` chunk |

A client sends a file to the daemon's machine in order, in chunks small enough for the 1 MB request line (the app sends 512 KiB of raw data per chunk). `offset` must equal the bytes already received for that `upload_id`, or the daemon answers `Error { code: "offset_mismatch" }`; offset 0 starts the upload over. The file is written to `~/.pu/attachments/<upload_id>/<name>` (directory mode 0700), where `name` is reduced to a plain file name: no directory parts, control characters or leading dots, at most 200 bytes, `attachment` if nothing is left. Bytes collect in `.partial` and are renamed to the name on `done`. Uploads are limited to 64 MiB (`Error { code: "too_large" }`, and the upload is discarded). Each new upload first removes upload directories untouched for 7 days. The directory is outside every repository, so attachments never appear in git status or a diff.

The app then types the returned path, shell-escaped, into the agent's terminal with `input` (`submit: false`), the same as a local file drop. The iPad's agent panes do the same for picked photos and files, pasted images and drops (REQ-IPAD-041). The iPhone has no daemon connection: the Point Guard bridge relays its chunks with `agent.attach` (`apps/purepoint-mobile/docs/contract.md`), and the phone adds the returned paths to its agent prompt draft. Socket permissions (or the SSH forward) are the only auth, as for every other request.

### CLI

- `pu --machine <name> <command…>` — conflicts with `--socket`. On macOS and Linux it uses the app's live forward when its socket answers; otherwise opens a private `ssh -N -L` forward on `cli-<pid>.sock` for the invocation, records the ssh pid in `cli-<pid>.sock.pid`, and closes both on exit. SIGTERM, SIGHUP and SIGINT also close it before the CLI exits. Before opening one it sweeps files whose CLI pid is dead, sending SIGTERM to a recorded pid only if it is still an `ssh` process whose arguments contain `-L <machine dir>/cli-<pid>.sock:`. Never starts a daemon. Project-scoped commands require `--project <remote root>`; agent-targeted commands resolve by id on that machine. On Windows it runs the Windows relay per connection instead, with no forward or sweep (MACH-012).
- `pu machine list|add <name> <ssh_host>|remove <name>|status [<name>]|start <name>`.
- `pu doctor --machine <name> [--json]` — the readiness check below (MACH-019). It opens no forward or relay; it exits 1 only when the login fails.
- A failed ssh command reports ssh's message followed by its cause's summary (MACH-018), e.g. `machine studio (me@studio) is unreachable over ssh: kex_exchange_identification: Connection closed by remote host — The server refused the login (rate limit or MaxStartups). …`.

### Readiness check (MACH-019)

`pu doctor --machine <name>` runs, from any client OS (the CLI's ssh, `PU_SSH` included):

1. `ssh -G <ssh_host>`: the client's effective `serveraliveinterval`, `serveralivecountmax`, `connecttimeout`, `tcpkeepalive`, `controlmaster`, `controlpersist` (and `hostname`, `port`, `user`). It never connects, so it gets no connect options.
2. `ssh -T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ControlMaster=no -o ControlPath=none <ssh_host> true`, timed. Any exit but 255 counts as a login (`true` is not a command on Windows). Over 3 s is a warning; a failure is reported with its cause and ends the check.
3. The same options with the remote command `/bin/sh -s` and the check script on stdin, so no quoting has to survive the login shell. The script runs inside a function with stdin from `/dev/null`, puts `$HOME/.pu/bin:$HOME/.cargo/bin` before `PATH` (as the start command does) and `/usr/sbin:/sbin` after it, and prints `key=value` lines: `doctor=1`, `os` (`uname -s`), `client_addr` (from `SSH_CLIENT`), `sshd_t` (`plain`, `sudo` or `unavailable`: `sshd -T`, then `sudo -n sshd -T`) with `sshd.port|maxstartups|maxsessions|clientaliveinterval|clientalivecountmax|tcpkeepalive`, `fail2ban` and `sshguard` (`active`, `inactive` or `unknown`, from `systemctl is-active` or `pgrep`), on Linux `ufw` (`absent`, `inactive`, `active` or `needs_sudo`, from `sudo -n ufw status`) with one `ufw.limit=<rule>` per LIMIT rule, `sleep.pmset` (macOS `pmset -g` sleep minutes) or `sleep.target=<target> <systemctl is-enabled state>` for `sleep`, `suspend`, `hibernate` and `hybrid-sleep`, `pu` (its path or `missing`), `pu.mux` (`yes` when `pu daemon proxy --help` mentions `--mux`), `daemon` (`running`, `busy`, `stopped` or `unknown`, from `pu --socket ~/.pu/daemon.sock daemon status`, which never starts a daemon, unlike `pu health`), and `done=1`. Output without `doctor=1` from a command that did not fail with 255 means a Windows machine, and the machine checks are skipped with that reason.

Findings name the exact change: `MaxStartups` below 30 → `MaxStartups 30:<rate>:<full ≥ 100>` (not on macOS, whose launchd starts one sshd per connection); `ClientAliveInterval` 0 or above 60 → `ClientAliveInterval 15` and `ClientAliveCountMax 4`; `MaxSessions` below 10 → `MaxSessions 10`; `TCPKeepAlive no` → `yes`; fail2ban → the client's address in `ignoreip` in `/etc/fail2ban/jail.local`; sshguard → its whitelist; a `ufw` LIMIT rule on the ssh port, `ssh` or `OpenSSH` → `ufw allow` it, then delete the limit; macOS sleep → `sudo pmset -a sleep 0`; Linux sleep targets not masked → `sudo systemctl mask sleep.target suspend.target hibernate.target hybrid-sleep.target`; `pu` missing → install it; no `--mux` → upgrade PurePoint on that machine; daemon stopped → `pu machine start <name>`. A check needing root that `sudo -n` could not run is `skipped (needs sudo)`, never passing. The user guide is `docs/guide/reliable-machine-connections.md`.

## Edge Cases

- **Two forwards for one machine** (app and CLI, macOS and Linux): the CLI reuses a live app socket and otherwise uses a per-invocation socket, so they never unlink each other's socket.
- **Remote home with spaces**: the remote socket path is passed as a single argv element.
- **Daemon restarted remotely**: the forward stays up; requests reconnect per call and streams resubscribe like local ones.
- **Dropped folder or unreadable file on a remote agent**: the drop is refused with a beep; nothing is uploaded or typed.
- **Large files**: reads over `max_bytes` return `truncated: true`; the editor treats them like local files over the preview limit. Writes are bounded by the 1 MB request line, so saves above ~750 KB of content are refused with a clear error.
- **Old remote daemon (protocol 8)**: shown as incompatible; the user upgrades PurePoint on that machine.
- **Agent/worktree id collision across machines**: ids are 8 random base36 characters (~2.8×10¹² space), so the app's terminal cache and pane surfaces key agents by id alone. A collision would only arise from copying a daemon's `.pu` state between machines; the CLI is unaffected because `--machine` scopes every request to one daemon.
- **iPad and Mac on one machine**: each is an independent client of the machine's daemon (an exec relay and an `ssh -L` forward respectively), with its own registry entry. Neither sees the other's registry.
- **Two app instances, one machine** (macOS): the instance holding `~/.pu/machines/<id>/forward.lock` (flock) owns the forward; another instance follows that forward and never launches or ends one of its own.
- **Remote layout changed elsewhere** (another Mac, for example one applying an agent's `pu pane` or `pu tab` command; the daemon hands it to one app showing the project, the one subscribed longest, and others pick up the saved layout): layout saves are conditional on the document's modification time; on a conflict the app adopts the machine's document instead of overwriting it, and quitting only writes layouts with unsaved changes.
- **Remote files the editor cannot save** (over the ~750 KB request limit) open read-only; files over the 1 MB read limit show why they cannot open. Local copies for other apps are limited to 8 MB, quarantined (Gatekeeper checks them before anything runs), and removed when the app quits.
- **Network change under a live connection**: TCP cannot follow an address change, so the connection dies even if ssh has not noticed yet. The path-change probe (MACH-016) replaces it at once instead of after keepalive (up to 45 s). A WireGuard overlay such as Tailscale gives each device a stable address, so short roams do not drop the connection at all (`docs/guide/reliable-machine-connections.md`).
- **Server refusing logins**: sshd `MaxStartups` (default `10:30:100`) randomly drops unauthenticated connections once 10 are in progress, and fail2ban, sshguard and `ufw limit` (6 connections per 30 s) ban the client. ssh then fails before authentication; PurePoint reports it as such (MACH-018) and `pu doctor --machine` names the setting.
- **Mux relay outlives its client**: a client that vanished without closing stdin (a killed `ssh.exe` whose sshd has not noticed yet) leaves the relay with no input; the 60 s input timeout ends it and its daemon connections.
- **Slow or stalled links**: every remote file and git call runs off Swift's shared concurrency pool (a dedicated queue per git service and for host I/O), so a degraded machine cannot stall local projects.

## Home sessions

The desktop sidebar ([desktop-app.md](desktop-app.md) APP-020) lists each computer by name above the projects; machines are not a level of the project tree. A computer's row holds the sessions running at its root, and its **+** opens that computer's launcher. Each computer's row in Settings › Devices (this computer, SSH machines, mesh computers) has **Home**, which opens that computer's newest Home session, else the terminal and agent launcher at the signed-in account's home directory. Project and worktree rows keep their own launch targets.

**Add Project…** in the machine launcher asks for a folder on that machine. An existing repository keeps its current history. A newly initialized Git repository gets an empty first commit so its first worktree can open without automatically staging files from the chosen folder. The registered folder appears as a checkout under its project (or as a new project) after Git and PurePoint initialization succeed.

Home agent IDs, receipts and layouts belong to the authenticated daemon account and live in its private state beside the project registry. They are separate from the home directory used as the process's working directory. Registering or removing a project does not affect Home sessions. Restarting a client can reattach to a live terminal. Restarting the daemon preserves the agent records and provider-native chat session identifiers. A machine that cannot report its Home workspace must never fall back to the computer running the UI.

Paired Apple clients receive Home sessions only after the owner grants the specific machine account under that device's access settings. Existing terminal and workspace permissions still determine what the device can do. Revoking the Home grant closes its terminal streams and fences pending Home requests. A saved grant belongs to the original account workspace even if the SSH entry is later pointed at a different host.
