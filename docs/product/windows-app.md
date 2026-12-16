# Windows App

**Maturity: SPECIFIED** | ID Prefix: WINAPP | Dependencies: `product/desktop-app.md`, `product/machines.md`, `product/ipad-app.md`, `architecture/daemon-engine.md`, `architecture/ipc-api.md`, `architecture/distribution.md`, `architecture/desktop-app-integration.md`, `research/windows-conpty.md`, `research/windows-ipc.md`, `reference/windows-parity-matrix.md`

## Purpose

The Windows app is the macOS app on Windows. It has the Mac app's full feature set on Windows 11 (22H2 or later, x64 and arm64), and it runs against a native local daemon: `pu-engine.exe` and `pu.exe` built for Windows, with no WSL. Parity covers:

- sidebar outline, pane grid and tabs;
- interactive terminals, editor, file tree, diffs and review;
- command palette, hotkeys and menus;
- Schedule, Agents hub, Triggers, Channels and Settings;
- remote machines over SSH;
- Point Guard, notifications, CLI install and in-place updates.

It also covers everything the app depends on in the engine and CLI: ConPTY agent hosting, a private named-pipe daemon endpoint, Windows shells and environments, owner-only files, autostart, the install layout, Windows path rules and worktree removal while files are open.

The Windows app is a separate app (`apps/purepoint-windows`, Tauri 2 + React + TypeScript), not a target of the Xcode project. Behaviour parity is tracked file by file in `docs/reference/windows-parity-matrix.md`. The daemon protocol is the same on every platform, so a Windows app, a Mac app, an iPad and the CLI are interchangeable clients of any daemon.

## Conceptual Model

```
PurePoint for Windows (apps/purepoint-windows)
  Tauri 2 shell          one native window per workspace window; WebView2
  ui/  (React + TS)      views, Zustand stores mirroring the Swift state classes,
                         xterm.js terminals, generated protocol types (ts-rs)
  src-tauri/ (Rust)      daemon client, attach and subscription streams, watchers,
                         git, conversation indexes, secrets, CLI installer
    └─ pu-transport ──→ \\.\pipe\purepoint-<hash16>-daemon ──→ pu-engine.exe (local)
    └─ ssh.exe <host> pu daemon proxy --mux  (one process per machine; every daemon connection a channel) ──→ remote daemon

pu-engine.exe (native Windows daemon, %USERPROFILE%\.pu\bin)
  IPC server             private named pipe, same NDJSON protocol as the Unix socket
  PTY host               ConPTY + suspended spawn + Job Object per agent
  Files                  private_fs: protected owner-only DACL
  Lifecycle              daemon.sock.lock (fs4), daemon.sock.pid, HKCU Run autostart
```

- **Socket path stays the stem.** `%USERPROFILE%\.pu\daemon.sock` is never created as a socket on Windows, but it still names the daemon. The pipe name is derived from it (WINAPP-003). The `daemon.sock.pid`, `daemon.sock.lock` and `daemon.sock.projects.json` files sit beside it exactly as on Unix.
- **Agent = ConPTY + Job Object.** Each agent is a pseudoconsole, a root process created suspended, and a kill-on-close Job Object that holds the root's whole tree. The Job Object replaces the Unix session and process group. Closing it kills the tree, even when the daemon crashes.
- **Seam, not fork.** The engine keeps one implementation. Windows bodies sit behind `#[cfg(windows)]`, behind the `PtyHandle` trait (`write`, `resize`, `size`, `reader`, `pid`), behind `pu-transport` and behind `pu-core::private_fs`. Unix behaviour and the wire format do not change.
- **Port, not re-design.** Pure Swift logic (models, reconcilers, state classes, view models) is ported to TypeScript one file to one file. Anything that touches the OS, git, history files or the daemon goes into the Rust backend.

## Research Notes

**Researched: 2026-11-25** on Windows 11 build 26300, unelevated. The full spikes are in `docs/research/windows-conpty.md` (WIN-1.1, `spikes/conpty`) and `docs/research/windows-ipc.md` (WIN-1.2, `spikes/pipes`). The transport and private-file rules are already implemented in `crates/pu-transport` and `crates/pu-core/src/private_fs.rs`.

ConPTY (WIN-1.1):

- The spawn sequence works: pipes, `CreatePseudoConsole`, attribute list, `CREATE_SUSPENDED`, Job Object, `ResumeThread`. Claude, Codex, pwsh and cmd render correctly through the vendored `vt100`, and the delivery heuristics (`input_phase`, `find_input_box`, `squash`) work unchanged on the parsed screens.
- The MSIX (Store) build of pwsh creates its children outside the job unless `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY = PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE` is set. With the attribute set, `TerminateJobObject` left 0 survivors. Without it, all 3 grandchildren survived.
- Graceful stop: Claude exits 0 on `\x03`, 300 ms, `\x03`. Codex exits on a single `\x03`. A second `\x03` while a `.cmd` wrapper is in the tree leaves cmd alive at a prompt, and a console Ctrl-C event shows `Terminate batch job (Y/N)?`. `ClosePseudoConsole` stopped every case within 2 s.
- `.cmd`/`.bat` shims need `cmd.exe /d /s /c "<quoted line>"` with the quoting rules in the spike. CRT-style `\"` escaping is injectable. A simple forwarder shim (`@"<exe>" %*`) can be resolved to its target exe, which keeps cmd out of the tree.
- ConPTY has no `TIOCGWINSZ`. The host must remember the size it set and resize its vt100 parser at the moment of the resize.
- `NO_COLOR=1` in the daemon's environment strips Claude's dim placeholder, so `input_phase` misreads an empty box as a draft. The daemon must remove it from agent environments.
- Claude's session registry on Windows uses `pidDomain = "win32:" + lowercase(COMPUTERNAME)`. Claude hooks in exec form (`command` + `args`) run with no shell, while shell-form hooks run under Git Bash or pwsh depending on the machine.
- Passthrough mode (`0x8`) brings no benefit on 26300. Nothing may depend on it.

Named pipes (WIN-1.2):

- A protected DACL (`O:<me>D:P(A;;GA;;;<me>)(A;;GA;;;SY)`), `FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS` make the pipe private. A second first-instance create fails with error 5.
- Pipe names are global, so clients must verify the server. The SID check stops other users. A same-user impostor passes the SID check, and the PID in `daemon.sock.pid` catches it.
- The daemon's NDJSON limits port unchanged: 1100 clients gave 1024 accepted and 76 `BUSY`, once the `BUSY` line was written with an awaited `write_all`. `PeekNamedPipe` sees a disconnect 31 ms after it happens. Node's `net.createConnection('\\\\.\\pipe\\…')` works.
- Autostart: `schtasks /SC ONLOGON` is denied unelevated. A COM per-user logon task works, and the HKCU `Run` value works.
- Normalizing the path, then hashing it, gives one name for every spelling of a home (case, `/`, `\\?\`, `..`, junction, 8.3) and different names for different homes.

Alternatives considered:

- **WSL-hosted daemon.** Rejected by the owner (2026-11-25). Agents must run in the user's Windows session, with Windows `claude.exe` and `codex.exe`, and WSL is an install dependency.
- **`portable-pty`.** Rejected (plan DEC-1). It cannot spawn suspended, so children spawned before the job assignment escape `pu kill`.
- **A loopback TCP listener.** Rejected. It needs a credential in the protocol, while a named pipe gives an OS-enforced ACL and a peer identity for free.
- **GPUI, WinUI 3 or Electron for the UI.** Rejected by the owner in favour of Tauri 2. It is a smaller runtime than Electron (it uses the system WebView2), it uses web skills the team already has, and its backend is Rust, so it can share `pu-core` and `pu-transport`.
- **A Windows service for the daemon.** Rejected. Services run in session 0, outside the user's interactive session and environment, where agent CLIs and their credentials are not available.

Not proven, and owned by later leaves: Codex hooks on Windows (source only, WIN-3.9), graceful stop mid-turn (WIN-3.3), whether autostart fires at a real logon (WIN-4.3), and other-user or elevated clients (WIN-3.4). Each is covered by a requirement below whose test settles it.

## Decisions

! [WINAPP-001] Scope is the macOS app's full feature set on Windows 11 22H2+ (x64 and arm64) with a native local daemon — the owner chose a native port with full parity and no WSL (2026-11-25). Windows 10 is not supported, which keeps ConPTY behaviour predictable (plan DEC-12).

! [WINAPP-002] Host agents in ConPTY directly on `windows-sys`, with a suspended spawn into a kill-on-close Job Object — `portable-pty` cannot spawn suspended, and a child that runs before the job assignment can escape it (plan DEC-1, WIN-1.1 check 1).

! [WINAPP-003] The daemon endpoint is `\\.\pipe\purepoint-<hash16>-daemon`, where `<hash16>` is the first 8 bytes of SHA-256 over the normalized socket path, in lowercase hex. The path is not lowercased — hashing the socket path, not just `~/.pu`, gives every home, test home and custom `--socket` its own pipe with no `PU_HOME` variable, and canonical casing is already stable, while lowercasing would merge distinct folders in case-sensitive directories (plan DEC-2 as amended, `pu-transport/src/naming.rs`).

! [WINAPP-004] Privacy is enforced at both ends of the pipe. The pipe has an owner-only protected DACL, a first-instance create and remote clients rejected. The server checks each client's user SID. The client checks that the server's user SID equals its own and that the server's PID equals a live PID in `<socket>.pid` — pipe names are global, so this replaces the 0700 directory that protects a Unix socket. The PID check stops a same-user impostor that the SID check cannot (WIN-1.2 criterion 7).

! [WINAPP-005] Stop agents gracefully and per agent, then fall back to the pseudoconsole, then to the job. Claude gets `\x03`, 300 ms, `\x03`. Codex gets one `\x03`. Every agent then gets `ClosePseudoConsole`, and finally `TerminateJobObject` — these are the only methods WIN-1.1 measured to exit cleanly. A second `\x03` or a console control event is unsafe while a `.cmd` wrapper is in the tree. `ClosePseudoConsole` stopped every case in under 2 s.

! [WINAPP-006] The default shell is `pwsh.exe`, then `powershell.exe`, then `%COMSPEC%`. A `.cmd`/`.bat` agent shim whose body is a single forwarder line is launched as its target exe. Any other shim goes through `cmd.exe /d /s /c` with the WIN-1.1 quoting — pwsh is the modern default, and keeping cmd out of the tree keeps Ctrl-C stops reliable (WIN-1.1 section 6). The quoting rules are the only ones the spike proved injection-safe (plan DEC-4).

! [WINAPP-007] Agent environments start from the daemon's environment. The current `HKCU\Environment` and system `PATH` are merged in, and the Windows tool directories are added. `NO_COLOR`, `CLAUDECODE`, `CLAUDE_CODE_*` and `WT_*` are removed, and `TERM=xterm-256color` and `COLORTERM=truecolor` are set — Windows has no login shell to replay, so PATH edits made since logon must come from the registry, and `NO_COLOR` breaks the screen heuristics (WIN-1.1 section 1).

! [WINAPP-008] Private files and directories get a protected DACL with no inherited entries. It grants full control to the current user and to SYSTEM, and read to Administrators. `check_private` rejects any other allow entry and any owner other than the user, SYSTEM or Administrators, and it refuses reparse points where a private file is expected — this is the Windows meaning of 0600/0700 plus `O_NOFOLLOW`. SYSTEM and Administrators already control the machine (`pu-core/src/private_fs.rs`, `win_security.rs`).

! [WINAPP-009] Single instance comes from an exclusive `fs4` lock on `daemon.sock.lock`, and the PID file is `daemon.sock.pid` on every platform. The CLI spawns the daemon detached (`DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW`, breaking away from an inherited job when the job allows it). `--managed --parent-pid <pid>` makes the daemon exit when its parent's process handle signals — `flock`, `setsid` and the `parent_id()` poll have no Windows meaning. These are their direct equivalents.

! [WINAPP-010] `pu-engine.exe` is built for the Windows GUI subsystem. It has no console, and its stderr goes to `~/.pu/daemon.log` through handles its launcher passes — a console-subsystem daemon started from a `Run` value or by the app would open a console window. The daemon reads no input from a console and needs none.

! [WINAPP-011] Autostart is an `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value. A per-user COM logon task is used only if restart-on-failure or a start delay is needed. There is no Windows service — `schtasks /SC ONLOGON` is denied unelevated, the Run value needs no COM and shows up in Settings > Startup apps, and a service would run outside the user's session (plan DEC-6 as amended, WIN-1.2 Autostart).

! [WINAPP-012] `~/.pu` is `%USERPROFILE%\.pu`, and `pu.exe` and `pu-engine.exe` install to `%USERPROFILE%\.pu\bin`. App-private state (windows, selection, preferences) lives in the Tauri app data directory — this matches the README and the Unix layout, so docs, scripts and the remote start command stay the same (plan DEC-3).

! [WINAPP-013] Remote machines are reached by system `ssh.exe` running `pu daemon proxy` on the machine, one `ssh.exe` process per daemon connection — Win32-OpenSSH has no `ControlMaster`, and the Unix-socket `ssh -L` forward has no Windows endpoint to bind. The exec relay is the transport the iPad already uses (plan DEC-5, IPAD-004).
! [WINAPP-013a] The app carries a machine's daemon connections as channels of one multiplexed relay per machine (`pu daemon proxy --mux` over one long-lived `ssh.exe`), falling back to one `ssh.exe` per connection when the machine's `pu` predates `--mux` — one login per connection tripped servers' login rate limits (`machines.md` MACH-013).

! [WINAPP-014] Paths are stored without `\\?\` prefixes. They are canonicalized through `dunce`, with `\` separators, an uppercase drive letter and no trailing separator. Paths are compared case-insensitively — manifests, `.projects.json` and protocol payloads are shared with other clients and must not drift. NTFS directories are case-insensitive by default.

! [WINAPP-015] Worktree removal tolerates sharing locks. The app releases its watchers first. The daemon waits for the agent job to empty, then removes the worktree through a bounded retry, and names the locked path when it gives up — on Windows, an open handle (a watcher, an editor, Defender, an exiting agent) makes delete and rename fail with sharing violations that Unix never raises (WIN-3.13).

! [WINAPP-016] Agent signals use a per-launch named pipe in place of the `UnixDatagram`, under the same `PU_SIGNAL_SOCKET` and `PU_SIGNAL_TOKEN` variables. Claude hooks are written in exec form (`command` + `args`) — no single shell-form string works under both Git Bash and pwsh, and exec form passes arguments exactly (WIN-1.1 section 9, WIN-1.2 signal pipe).

! [WINAPP-017] The app is Tauri 2 with a Rust backend, React 19 + TypeScript (strict) in the front end, and xterm.js terminals. `src-tauri` is its own Cargo workspace, excluded from the root, and depends on `pu-core` and `pu-transport` by path — this was the owner's choice (2026-11-25). Linux and macOS `cargo` runs never build Tauri (plan DEC-7).

! [WINAPP-018] Protocol types are generated from `pu-core` with `ts-rs` behind an optional `ts` feature, and CI fails on drift — one source of truth for the wire format. With the feature off, pu-core is unchanged.

! [WINAPP-019] UI state lives in Zustand stores that mirror the Swift `@Observable` state classes one to one — a Swift change then maps to a single TypeScript file (plan DEC-14).

! [WINAPP-020] Hotkeys follow Windows Terminal conventions, and the DEC-8 default table (Interfaces) is copied exactly. Chords match on `KeyboardEvent.code`, no default uses Ctrl+Alt, and every binding is remappable — plain Ctrl chords must reach a focused terminal, and Ctrl+Alt is AltGr on many layouts (plan DEC-8).

! [WINAPP-021] Terminals and the editor use `Cascadia Mono` 13 px, and UI text uses Segoe UI Variable — Cascadia ships with Windows 11 and is the closest match to the Mac's Menlo 13 (plan DEC-9).

! [WINAPP-022] The window has a custom title bar: `decorations: false`, a drag region, and caption buttons drawn in the Windows 11 style, whose hit-testing returns `HTMAXBUTTON` so Snap Layouts work — the sidebar then reaches the top edge like the Mac's transparent title bar (plan DEC-10).

! [WINAPP-023] SF Symbols map to Lucide icons through one table, the SF Symbols table in the parity matrix, generated into `ui/src/theme/icons.ts`, and a test fails on any unmapped name — one auditable mapping, and no symbol silently renders blank (plan DEC-13).

! [WINAPP-024] Mac-only technology is replaced, not emulated: Sparkle by the Tauri updater, Keychain by Credential Manager, `NSOpenPanel`/`NSWorkspace` by the Tauri dialog and opener plugins, and Citadel SSH by `ssh.exe`. The legacy chat files and the iOS-only files are not ported (Exclusions) — each Mac API has a maintained Windows counterpart, and the excluded files are unused on the Mac or iPad-only (plan DEC-11).

! [WINAPP-025] Unix behaviour and the wire format are unchanged. Every Windows change is `cfg`-gated, and `PROTOCOL_VERSION` stays 14 — the port must not regress the Mac or Linux servers, and a Windows daemon must be a drop-in peer for every existing client.

## Requirements

### Scope

- REQ-WINAPP-001: Given Windows 11 22H2 or later on x64 or arm64, should install and run the app, `pu.exe` and `pu-engine.exe` with no WSL, Git Bash or admin rights. Given Windows 10, should refuse to install with a message naming the minimum version.
- REQ-WINAPP-002: Given the parity matrix, should give every non-excluded macOS source file a Windows counterpart, and the release gate should pass with no `todo` rows (`check-parity-matrix.mjs --no-todo`).
- REQ-WINAPP-003: Given the app, should present the Mac shell: sidebar outline, pane grid with tab stacks, workspace files sidebar, command palette, Schedule, Agents hub, Triggers, Channels, Settings and Point Guard, driven by stores that mirror the Mac state classes.

### IPC endpoint

- REQ-WINAPP-004: Given a socket path, should name the daemon pipe `\\.\pipe\purepoint-<hash16>-daemon` per WINAPP-003. Two homes give two names, and every spelling of one path gives one name (case, `/`, trailing `\`, `\\?\`, `..`, junction, 8.3).
- REQ-WINAPP-005: Given the daemon binding its pipe, should create the first instance with `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS` and the pipe SDDL (Interfaces). Given error 5 on that create, should report the endpoint as already owned and exit, and never serve on it.
- REQ-WINAPP-006: Given an accepted connection whose client token's user SID differs from the daemon's, should close it before it takes a connection permit.
- REQ-WINAPP-007: Given `connect`, should refuse a server whose user SID differs from the caller's, or whose PID differs from a live PID in `<socket>.pid`, before sending any byte. Given `ERROR_PIPE_BUSY`, should retry for up to 2 s.
- REQ-WINAPP-008: Given the 1 MB frame limit, the 30 s first-request timeout, the 1024-connection cap with one `BUSY` line, and mid-operation disconnect detection, should behave exactly as on Unix, with the same tests running on both.
- REQ-WINAPP-009: Given a listening daemon, should always keep one listening pipe instance, creating the next one before it hands off a connected one, so clients never see `ERROR_FILE_NOT_FOUND` while the daemon is up.

### PTY host

- REQ-WINAPP-010: Given a spawn, should follow the spawn sequence in Interfaces: suspended, `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` and `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY` set, null std handles, no inherited handles, assigned to a kill-on-close job, then resumed. It should apply the working directory and environment.
- REQ-WINAPP-011: Given an agent whose shell is the Store pwsh and which starts a long-running grandchild, should leave zero processes from that tree after `pu kill` (process-snapshot test).
- REQ-WINAPP-012: Given a running agent, should drain the output pipe on a dedicated thread into `OutputBuffer::write`, keeping the Unix chunking, replay and `resync` behaviour.
- REQ-WINAPP-013: Given `resize`, should call `ResizePseudoConsole`, resize the agent's vt100 parser at that point in the byte stream, and report the new size from `PtyHandle::size`, which returns the size last set.
- REQ-WINAPP-014: Given child exit, should report the code from `GetExitCodeProcess`, reinterpreted as `i32`, through the existing exit channel. It should then close the pseudoconsole so the reader reaches EOF.
- REQ-WINAPP-015: Given `kill` with a grace period, should run the stop sequence in Interfaces: the agent's keystrokes, then `ClosePseudoConsole`, then `TerminateJobObject(137)`, then a sweep of the descendants snapshotted before the stop. It should return within the grace period plus 1 s.
- REQ-WINAPP-016: Given a daemon crash, should still end every agent tree, through `KILL_ON_JOB_CLOSE`.
- REQ-WINAPP-017: Given `write_chunked` and `write_chunked_submit`, should keep their Unix timing: 8-byte chunks 6 ms apart, and 180 ms before `\r`.
- REQ-WINAPP-018: Given the delivery heuristics, should pass against the ConPTY fixtures recorded in WIN-1.1, reading parsed screens only and never matching raw bytes.

### Shells, commands and environment

- REQ-WINAPP-019: Given the `shell` sentinel or a `terminal` agent, should launch the first of `pwsh.exe`, `powershell.exe` and `%COMSPEC%` found.
- REQ-WINAPP-020: Given an agent command, should resolve it with PATHEXT (the `which` crate), so `claude`, `codex` and `opencode` are found as `.exe` or `.cmd`.
- REQ-WINAPP-021: Given a resolved `.cmd`/`.bat` whose only command line is a forwarder (`@"<exe>" %*`, with `%~dp0` and `%LOCALAPPDATA%`-style variables expanded) to an existing exe, should launch that exe directly with the agent's arguments. Given any other shim, should launch `cmd.exe /d /s /c "<quoted line>"` with the WIN-1.1 quoting, and reject an argument containing a newline or NUL.
- REQ-WINAPP-022: Given an agent environment, should apply WINAPP-007: merge `HKCU\Environment` and the system `PATH`, prepend the Windows tool directories (Interfaces), remove `NO_COLOR`, `CLAUDECODE`, `CLAUDE_CODE_*` and `WT_*`, and set `TERM` and `COLORTERM`. It should never run a login shell.
- REQ-WINAPP-023: Given an empty `HKCU\Environment` PATH, a PATH entry with spaces, or a `.cmd`-only agent, should still resolve and launch (unit tests).
- REQ-WINAPP-024: Given helper processes the daemon or the app spawns (git, gh, ssh, gates), should create them with `CREATE_NO_WINDOW`, so no console window flashes.

### Private files

- REQ-WINAPP-025: Given `create_private_dir`, `create_new_private_file`, `open_private_file` or `write_private_file`, should apply the private SDDL (Interfaces) with inheritance blocked. Directories pass the ACEs to their children.
- REQ-WINAPP-026: Given `check_private` on a path with an allow entry for `Everyone`, `Users`, `Authenticated Users` or any other user, or an owner other than the user, SYSTEM or Administrators, should reject it.
- REQ-WINAPP-027: Given a symlink or junction where a private file or directory is expected, should refuse to follow it (`FILE_FLAG_OPEN_REPARSE_POINT` plus an attribute check).
- REQ-WINAPP-028: Given an atomic replace (`write_private_file`, `fs_ops` writes), should write a private temp file in the same directory, flush it, and rename it over the target through `fs_retry`.

### Daemon lifecycle and autostart

- REQ-WINAPP-029: Given a second `pu-engine` on the same socket path, should fail to take `daemon.sock.lock` and exit with the existing "already running" message, leaving the first daemon's pipe untouched.
- REQ-WINAPP-030: Given `pu` with no daemon answering, should spawn `pu-engine.exe` detached per WINAPP-009, with stdin and stdout null and stderr to `~/.pu/daemon.log`, and poll health with the Unix backoff. Closing the terminal that ran `pu` must not stop the daemon.
- REQ-WINAPP-031: Given the daemon binary search, should use the Unix rule. `PU_ENGINE_PATH` is the only candidate when set. Otherwise `pu-engine.exe` beside `pu.exe` is tried, then `%USERPROFILE%\.pu\bin`. `PATH` alone is never searched. A candidate whose DACL grants write to anyone other than the user, SYSTEM, Administrators or TrustedInstaller is rejected, and the error lists the reason.
- REQ-WINAPP-032: Given `pu-engine --managed --parent-pid <pid>`, should exit within 2 s of that process ending. Without `--parent-pid`, Unix keeps its `parent_id()` poll.
- REQ-WINAPP-033: Given `Shutdown`, or a console Ctrl-C, Ctrl-Break, close, logoff or shutdown event when one is delivered, should shut down gracefully as on SIGTERM: agents are stopped and left resumable, and the PID file is removed if it names this daemon.
- REQ-WINAPP-034: Given `pu daemon install [--now]` as a standard user, should write the Run value (Interfaces). `--now` also starts the daemon. `pu daemon uninstall` should delete the value, and `pu daemon status [--json]` should report it as the service state, the way the launchd and systemd managers do.
- REQ-WINAPP-035: Given a logon with the Run value present, should start a daemon with no console window. Given a daemon already running, the started one should exit through REQ-WINAPP-029.

### Install layout

- REQ-WINAPP-036: Given first launch of the app, or a newer bundled CLI, should copy `pu.exe` and `pu-engine.exe` into `%USERPROFILE%\.pu\bin`. It should add that directory to the user `PATH` in `HKCU\Environment` once, then broadcast `WM_SETTINGCHANGE`.
- REQ-WINAPP-037: Given a running `pu-engine.exe` (Windows locks running images), should rename it aside to `pu-engine.exe.old-<n>`, copy the new binary into place, ask the daemon to restart, and delete stale `.old-*` files on a later launch.
- REQ-WINAPP-038: Given `scripts/install.ps1`, should mirror `install.sh`: verify the minisign signature (or fail unless `PU_INSTALL_SKIP_VERIFY=1`), `Unblock-File` the binaries, install them into `%USERPROFILE%\.pu\bin` by rename, and print the PATH step.

### Paths

- REQ-WINAPP-039: Given any path the engine or CLI stores or sends (manifests, `.projects.json`, protocol payloads), should never contain `\\?\`. Canonicalization goes through one `dunce` helper.
- REQ-WINAPP-040: Given two spellings of one project or worktree path that differ only in case, separators or a trailing separator, should treat them as one identity, while storing the canonical on-disk casing.
- REQ-WINAPP-041: Given worktree paths over 260 characters, should create, use and remove them, with `core.longpaths=true` set on worktree git commands.
- REQ-WINAPP-042: Given a checkout with `core.autocrlf=true`, should keep tests green. `.gitattributes` pins `*.sh`, `.mjs` hooks and golden fixtures to `eol=lf`.

### Worktree deletion under file locks (WIN-3.13 contract)

- REQ-WINAPP-043: Given the app about to send `delete_worktree` or `delete_worktree_local`, or a `kill` or `clean` that removes a worktree, should first drop every watcher whose root lies inside that worktree and wait for its handles to close. Given the request failing, should re-create those watchers.
- REQ-WINAPP-044: Given a worktree removal in the daemon, should stop its agents, then wait up to 5 s for each agent job's active process count to reach zero before running `git worktree remove --force`.
- REQ-WINAPP-045: Given `rename`, `remove_file` or `remove_dir_all` anywhere in pu-core, pu-engine or pu-cli, should go through `fs_retry`. On `ERROR_SHARING_VIOLATION`, `ERROR_ACCESS_DENIED` or `ERROR_LOCK_VIOLATION`, it retries at least 10 times over at least 2 s, clearing read-only attributes first. On Unix it is a passthrough.
- REQ-WINAPP-046: Given a file inside the worktree held open by another process past the retry budget, should fail with an error whose message names the locked path. Given that file then closed, a retried request should succeed.

The daemon side is `pu_core::fs_retry` plus `handle_delete_worktree`: it waits on each killed agent's exit watch (up to 5 s), then moves the directory into the project's `.pu/trash` and deletes it in the background. Windows refuses that rename while a file in the tree is held open, so the delete then runs in place: `git worktree remove --force`, falling back to `fs_retry::remove_dir_all`. When a file stays locked, the reply is `delete_worktree_result` with `directory_removed: false` and an `error` that names the file and says it is locked, and the manifest keeps the worktree with status `failed`. The app re-creates its watchers on that reply, and the user can retry once the file is closed. Both worktree removal choices use this flow. The worktree row's Delete key opens the local-only confirmation. Releasing watchers is the app's job (WIN-5.6), because the daemon cannot close another process's handles.

### Signals, hooks and introspection

- REQ-WINAPP-047: Given an agent launch, should bind a per-launch pipe `purepoint-<hash16>-signal-<nonce>` with the pipe SDDL and client SID check, export it in `PU_SIGNAL_SOCKET` with `PU_SIGNAL_TOKEN`, and accept one frame per connection (at most 256 KiB, a 1 s read timeout, the token compared in constant time).
- REQ-WINAPP-048: Given `pu`'s signal helper on Windows, should write the payload to the pipe and exit with its Unix exit codes. A watchdog thread replaces `SIGALRM` and ends the helper at its deadline.
- REQ-WINAPP-049: Given the Claude hook installer on Windows, should write hooks in exec form, `{"type":"command","command":"<pu.exe path>","args":[…]}`, with a test for a `pu.exe` path containing spaces.
- REQ-WINAPP-050: Given a Claude session registry row on Windows, should match the agent when the row's `pidDomain` equals `"win32:" + lowercase(COMPUTERNAME)`. It should use `procStart` against `GetProcessTimes` as the pid-reuse check.
- REQ-WINAPP-051: Given process introspection (`proc_process_tree`, `process_command`, Codex rollout discovery), should use Toolhelp32 or `sysinfo`, never `ps` or `lsof`. Codex rollouts fall back to the newest rollout written after the agent's launch.
- REQ-WINAPP-052: Given a channel message from a human on Windows, should author it as `human:<user SID>`.

### Remote machines

- REQ-WINAPP-053: Given a daemon connection to a machine, should start `ssh.exe` (found with `which` under `System32\OpenSSH`, or `PU_SSH`) per the relay command in Interfaces, and frame NDJSON over its stdio exactly as over the pipe.
- REQ-WINAPP-054: Given a relay that exits 69, should show the machine as daemon-stopped and offer Start daemon. Given exit 127 or 9009 (`pu` not found), should report that PurePoint must be installed on that machine. It should never start a daemon automatically (MACH-003).
- REQ-WINAPP-053a: Given a machine whose `pu` supports `--mux`, the app should carry every daemon connection to it as a channel of one `ssh.exe` running the multiplexed relay (`machines.md`, Multiplexed relay), and fall back to REQ-WINAPP-053 otherwise.
- REQ-WINAPP-053b: Given a registered SSH machine that is not trusted (`machines.json` `trusted`, MESH-SSH D-H5), should start no `ssh.exe` for it: enrolled (`member_id` set), it is reached only as its mesh computer; otherwise its row reads "Not in the mesh". Settings › Devices offers, per SSH machine, Enrol… on a mesh admin computer (`mesh_join_ssh` to the local daemon) and a Trusted SSH switch (`machines_set_trusted`). An SSH machine whose registry `member_id` is a listed mesh computer is shown once, as it (R14); a trusted machine's daemon reporting another `machine_id` is written to the registry (`machines_set_member`).
- REQ-WINAPP-055: Given `pu --machine <name>` on Windows, should use the same relay, with no forward socket, `forward.lock` or stale-forward sweep compiled in.
- REQ-WINAPP-088: Given the sidebar, should show the project-first tree of desktop-app APP-020 (MESH-PROJ.2, MESH-TREE.1, MESH-TREE.2) with Mac parity:
  - projects merge by `project_id` only when a daemon reported one; otherwise each checkout groups by its own `ProjectKey`;
  - checkout rows carry location badges, and a Computers section and a location filter follow the projects;
  - a computer that is offline, stopped, outdated, disconnected or not yet connected keeps its checkouts greyed with the reason, never hidden;
  - each computer's last report is kept in localStorage (`purepoint.machineCheckouts`, versioned and bounded, without the remote URL) to seed those rows at launch;
  - a project-row selection is pinned to the checkout it acts on.
  The Windows app has one main window, so the location filter is stored once (`purepoint.sidebarLocationFilter.v1`).
- REQ-WINAPP-089: Given a checkout with no remote, should offer Publish… as desktop-app APP-021 describes (MESH-PROJ.3, contract C4), with Mac parity: the same menu entries (disabled while its computer cannot be reached), the same sheet, request, refusal wording and the regroup on success, and the same move of the project's saved order, closed row and selected row from its old project ID to its new one. The C4 request and result types are hand-written in `ui/src/services/subscriptions.ts` until the daemon lane generates them (protocol 24). The Windows sidebar has no provisional rows, so there is no awaiting-the-daemon state to disable it for.
- REQ-WINAPP-090: Given a project with a remote and a computer with no checkout of it, should offer Open at <computer>… as desktop-app APP-022 describes (MESH-PROJ.4, contract C5), with Mac parity: the same computers (this PC while its daemon is up, then by name each machine connected with its daemon running and its projects read), the same dialog, suggested folder, phase text, progress bar, cancel by request ID, refusal wording, and on success the same refresh, identity, join and pinned selection, with the project's order and expansion unchanged. The C5 request and reply types are hand-written in `ui/src/services/subscriptions.ts` and decoded in `ui/src/services/daemonConnection.ts` until the daemon lane generates them (protocol 24). The clone's frames come through the backend's streamed request (`daemon_stream_request` / `machine_stream_request`, `backendStreamRequester` in `ui/src/services/daemonStream.ts`, the default `cloneStreams` for this PC and every machine); a stream that ends before the result says "<computer> stopped answering before the clone finished." Cancel follows C5 Rev 2.1: the `ok` to `cancel_clone` only means the cancel was sent, so the dialog says "Cancelling…" and stays until the clone's `CANCELLED` (closes silently) or its result (applied as a success). Only a daemon at protocol `PROJECT_PLACEMENT_PROTOCOL` (24, `ui/src/model/openAtComputer.ts`) or later is sent `suggest_clone_dir`, `clone_project` or `cancel_clone`, and Open at… is offered for no other computer; the protocol is the one its daemon reports to a `health` request each time it comes up (per machine, and for this PC), and an unknown one is not offered.
- REQ-WINAPP-091: Given a project with checkouts at several locations, New worktree should offer the location picker as desktop-app APP-023 describes (MESH-PROJ.5, contract C6), with Mac parity: one option per checkout, keyed by the checkout rather than its location (so two clones on one computer are both offered, each with its folder), Local first then by computer name, unreachable ones disabled with their reason, no picker for a single checkout, starting on `lastLocation.<project_id>` (stored per client in `localStorage`; a machine ID or `local`) while that location is reachable, else the project row's pinned checkout, else the first reachable. New worktree and an agent spawned into a new top-level worktree both open the picker first (Mac APP-023). The chosen checkout's daemon gets `create_worktree` (or a new-worktree `spawn`) with `fetch_base` when the checkout has an identifying remote and that daemon speaks protocol 24 or later (`speaksProjectPlacement`); below 24, or with the protocol unknown, no flag is sent and the picker labels the location "(base is local)"; `worktree_fetch_failed` creates nothing and keeps the dialog open with Retry and, when the daemon reports the local tip, "Use local <base> at <sha>", which resends with `allow_local_base` alone: it means "create from the local tip, do not fetch" and overrides `fetch_base`, which is left out (C6 Rev 2.1). Child Worktree keeps creating under the selected worktree without the picker, and nested worktrees never carry either flag. The C6 fields are hand-written in `ui/src/services/subscriptions.ts` until the daemon lane generates them (protocol 24); until then the backend may refuse the new fields, which shows as a plain error.
- REQ-WINAPP-092: Given a checkout whose daemon reports `upstream` on its identity (MESH-DIVERGE, contract C16), its main checkout row should show the divergence as desktop-app APP-024 describes, with Mac parity: `↑n ↓m` when either count is non-zero, always (with "Up to date") when the same branch is checked out at another location of the project, and the upstream ref with "as of <fetched time>" (or "not fetched yet") in the tooltip and accessibility label. The generated `UpstreamStatus` (on `ProjectGitIdentity`, carried through the Tauri backend's typed push) is read leniently in `ui/src/model/checkoutDivergence.ts`: an empty ref or a bad count reads as no upstream.
- REQ-WINAPP-056: Given the machine registry, should read and write `%USERPROFILE%\.pu\machines.json` with the `machines.md` schema, shared by the app and the CLI. Writes are private atomic replaces under an `fs4` lock on `machines.json.lock`.

### App architecture

- REQ-WINAPP-057: Given `apps/purepoint-windows`, should hold `src-tauri` (its own Cargo workspace, excluded from the root `Cargo.toml`) and `ui` (Vite, React 19, TypeScript strict, ESLint, Prettier, Vitest), laid out as in Interfaces.
- REQ-WINAPP-058: Given `npm run gen:protocol`, should regenerate `ui/src/protocol/generated/*.ts` from `pu-core` with the `ts` feature. CI should fail when the committed files differ. Hex byte fields are typed `string`.
- REQ-WINAPP-059: Given the backend, should talk to the daemon only through `pu-transport` (local) or the ssh relay (remote). One-shot requests use their own connection with a 30 s timeout. Attach, status, workspace, projects and fs streams each hold a dedicated connection, as the Swift services do.
- REQ-WINAPP-060: Given attach output, should send raw bytes to the UI over a Tauri `Channel` (`InvokeResponseBody::Raw`), never as JSON number arrays. A 50 MB stream should produce no main-thread task over 50 ms, and a byte-exact checksum.
- REQ-WINAPP-061: Given a terminal pane, should render xterm.js with the WebGL renderer (canvas fallback), the theme tokens, bracketed paste, SGR mouse, OSC 8 links, IME composition, `resize` on pane resize and `claim_size` on focus. Hidden panes are evicted 30 s after hiding.
- REQ-WINAPP-062: Given each Swift `@Observable` state class the parity matrix maps, should have exactly one Zustand store with the same fields and actions, and the platform-neutral Swift tests ported to Vitest.
- REQ-WINAPP-063: Given the app launching, should finish the CLI install before checking or starting the local daemon. Given a healthy daemon, should reuse it if the protocol matches and the running image is the bundled engine or a byte-identical copy. Compare executable identity when the app provides an engine and the running image can be inspected. Given a protocol or confirmed image mismatch and a trusted replacement, should shut down the verified daemon and start the replacement with `--managed --parent-pid <app pid>`. Given `BUSY`, should keep the daemon running. Given a protocol mismatch without a trusted replacement, should show which daemon and app protocols differ.
- REQ-WINAPP-064: Given project files, should watch the manifest, worktrees, file trees and the machine registry with debounced `notify` watchers raising the same triggers as the Swift watchers. An atomic-rename write burst should fire exactly one refresh.
- REQ-WINAPP-065: Given WebView2, should disable browser accelerator keys and, in release builds, the default context menu and devtools. Ctrl+R, F5, Ctrl+P, Ctrl+F, Ctrl+W, Ctrl+N, Ctrl+Plus/Minus, Ctrl+wheel, F12 and Ctrl+Shift+I never reload, print, find, zoom or open devtools.
- REQ-WINAPP-066: Given the Tauri window, should set `dragDropEnabled: false`, so HTML5 drag and drop works for tabs, panes and the sidebar.

### Hotkeys, fonts, chrome and icons

- REQ-WINAPP-067: Given the 32 `HotkeyAction`s, should ship exactly the default table in Interfaces, matched on `KeyboardEvent.code`, with no duplicate chord and no Ctrl+Alt chord (tests).
- REQ-WINAPP-068: Given a focused terminal, should pass every chord that is not an app binding through to the PTY. Ctrl+C, Ctrl+D, Ctrl+R, Ctrl+L and Ctrl+Z are never captured. Ctrl+C copies only while text is selected. Ctrl+Shift+C copies. Ctrl+V and Ctrl+Shift+V paste; with no text on the clipboard Ctrl+V is still sent to the PTY as ^V, for programs that read images off the clipboard themselves. Right-click copies the selection, or pastes when nothing is selected, as in Windows Terminal; while a mouse-mode program owns the mouse its right-clicks go to the program and Shift+right-click copies or pastes.
- REQ-WINAPP-069: Given custom bindings, should persist them per user in app data, reject reserved terminal chords and duplicates in the recorder, and apply changes live.
- REQ-WINAPP-070: Given terminals and the editor, should use `Cascadia Mono` 13 px with the Interfaces fallback stack. UI text uses Segoe UI Variable. Font size remains configurable as on the Mac.
- REQ-WINAPP-071: Given the custom title bar, should keep Windows 11 behaviour: Snap Layouts on hovering maximize, resizing from every edge and corner, maximize on a title-bar double-click, Win+Arrow snapping, and the light and dark caption-button states.
- REQ-WINAPP-072: Given every SF Symbol in the parity matrix, should map it to a Lucide component in `ui/src/theme/icons.ts`. A test fails on an unmapped name.
- REQ-WINAPP-073: Given the Mac theme files, should port every colour, font size and spacing token to CSS variables for light and dark, switching live with the system or the Settings override.
- REQ-WINAPP-087: Given a scrollable region, should draw the quiet scrollbar instead of WebView2's classic bar (WIN-8.16; the canvas "Windows — Quiet scrollbars"): an overlay capsule with no gutter, track or arrow buttons — nothing at rest, a 6 px capsule while scrolling, an 11 px thumb while the pointer is in the trailing 16 px (10 px for horizontal capsules) or the thumb is dragged. Reveal on input (wheel, trackpad, keyboard, drag, or a jump that starts away from the end); never on content appended below the viewport while the view is pinned to it. The capsule fades 0.9 s after the last input; keyboard focus inside the scroller holds it in the persistent tone; the tone follows the surface (light over the terminal in the light theme); reduced motion drops the transitions and forced colors keep the capsule on in the system text colour. The pane tab strip and command palette keep their hidden scrollbars.

### Platform services

- REQ-WINAPP-074: Given Open Project, should use the Tauri dialog plugin's folder picker. Reveal and open-in-default-app should use the opener plugin (Explorer, `ShellExecute`).
- REQ-WINAPP-075: Given the Point Guard pairing secret, should store it in Windows Credential Manager through the `keyring` crate, under service `PurePoint.PointGuard.Pairing` with the endpoint as account, and never in a file.
- REQ-WINAPP-076: Given a new release, should check the signed `latest.json` feed with `tauri-plugin-updater`, verify the update signature with the public key in the app config, and offer the Mac's Check for Updates menu item and About status.
- REQ-WINAPP-077: Given the installer, should be an NSIS per-user install (no admin) that bundles `pu.exe`, `pu-engine.exe`, the Point Guard runtime and the WebView2 bootstrapper. Uninstall removes the app and the Run value, and leaves `%USERPROFILE%\.pu` intact.
- REQ-WINAPP-078: Given a waiting or broken agent while the window is unfocused, should post a Windows toast that focuses the agent's pane when clicked, and show the unseen count as a taskbar overlay badge.

### Headless phone host (`pu phone`, WIN-9.2)

- REQ-WINAPP-081: Given `pu phone install|start|stop|restart|status|run|pair|devices|grant|rename|revoke|login|model|cwd|uninstall` on Windows, should behave as on Linux, with the Run value `PurePoint Point Guard` (`"<pu.exe>" phone start`) in place of the systemd unit, state in `%LOCALAPPDATA%\PurePoint\point-guard` and the owner pipe as the admin channel. The token is sent only after the pipe's server runs as this user; the state directory and token must pass `check_private`.
- REQ-WINAPP-082: Given `pu-point-guard-lock` on Windows, should take `LockFileEx` on the lock handle its parent passed by inheritance (`--handle` with `PROC_THREAD_ATTRIBUTE_HANDLE_LIST`, or libuv's CRT descriptor 3), after the same checks as on Unix: owner SID and owner-only DACL on the file and its directory, no reparse point, one link, and the path naming the same file. The bridge opens the lock without sharing (`UV_FS_O_EXLOCK`), so a second owner fails with `lock_busy` until the first releases, as the shared Unix OFD does after a helper crash.
- REQ-WINAPP-083: Given a headless Windows bridge (`POINT_GUARD_DISCOVER_TAILNET=1`), should bind only the address `tailscale ip -4` (fixed `Program Files` path, never `PATH`) and an interface agree on, never listen without Tailscale, and report the reason in `pu phone status`.

### App-managed Point Guard runtime (WIN-9.3)

- REQ-WINAPP-084: Given app launch, should start the bundled runtime as an app-owned child, `node.exe bridge\main.js --managed`, with no window, the user's home as working directory and the app's environment minus every `PU_*`, `PI_*`, `POINT_GUARD_*` and `NODE_*` variable (except `NODE_EXTRA_CA_CERTS`) and `PATH`, plus the launch variables in Interfaces. It is ready only when the private `admin.json` names this child's pid, this launch's `POINT_GUARD_INSTANCE_ID` and the owner pipe of the state directory; it fails with the bridge's `error.json` when the child exits first, and after 30 seconds otherwise. A debug build starts it only with `PUREPOINT_POINTGUARD_DEV=1`.
- REQ-WINAPP-085: Given a bundled runtime, should verify its seal before every launch: `runtime-manifest.json` lists the SHA-256 of every file in the runtime directory, and a missing, changed or unlisted file, or a link or reparse point, refuses the launch with "PurePoint's files were modified after it was installed, so Point Guard won't start. Reinstall PurePoint." A build that sets `PUREPOINT_POINTGUARD_MANIFEST_SHA256` also refuses a manifest whose own digest differs.
- REQ-WINAPP-086: Given Quit (closing the main window) while Point Guard runs, should ask it to stop while idle (`runtime.stop`) and wait for the exact owned child to exit; when that fails, offer the Mac's "Point Guard is still running" choice, where Stop Point Guard and Quit closes the lifetime pipe and waits, and Cancel keeps the app open. A bridge that was ready and exits unexpectedly is restarted after 1, 2, 4, 8 and 16 seconds, then left for Retry; a failed start is never retried automatically.

### Unix unchanged and exclusions

- REQ-WINAPP-079: Given Linux and macOS, should build and pass the existing test suites unchanged, with `PROTOCOL_VERSION` still 14 and every Windows code path `cfg(windows)`.
- Three small changes made for the port are visible on Unix too, and are kept there on purpose (shared code is simpler than gating them, and none changes a working setup):
  - An empty `HOME` is treated as unset (`pu_core::paths::home_from`), so `HOME=` fails with "$HOME not set" instead of resolving `.pu` against the current directory.
  - An existing `<project>/.pu/agent-signals` directory is chmod'ed to 0700 when an agent launches (`private_fs::create_private_dir`), not only a newly created one.
  - `pu-engine --parent-pid <pid>` is honoured on Unix: the daemon exits when that pid is gone, as with `--managed`, which still watches the original parent when no pid is given. An unparsable value exits with status 1.
- REQ-WINAPP-080: Given the Exclusions list, should not port any listed file or feature, and should provide the listed replacement wherever the Mac exposes the feature.

## Sum Sheet

Windows app = Mac app on Windows 11 22H2+, with a native daemon. Endpoint = private pipe named by hash(normalized socket path). Client trusts server ⇐ SID match ∧ PID = live `<socket>.pid`. Agent = ConPTY + suspended spawn + kill-on-close job, with the desktop-app policy set. Stop = agent keystrokes → `ClosePseudoConsole` → `TerminateJobObject`. Shim forwarder ⇒ launch the target exe, else `cmd /d /s /c`. Environment = daemon env + HKCU/system PATH − `NO_COLOR`. Private = protected DACL (user and SYSTEM full, Administrators read), reparse points refused. Single instance = `fs4` lock. Autostart = HKCU Run. Install = `%USERPROFILE%\.pu\bin`. Paths: no `\\?\`, case-insensitive compare. Worktree delete = watchers released → job empty → retried remove → locked path named. Remote = one `ssh.exe … pu daemon proxy --mux` per machine (per connection for an older `pu`). UI = Tauri 2 + React/TS + xterm.js + Zustand + ts-rs types. Unix and protocol 14 unchanged.

## Interfaces

### Daemon endpoint (implemented in `pu-transport`)

| Item | Value |
|---|---|
| Socket path (stem) | `%USERPROFILE%\.pu\daemon.sock`, or `--socket <path>`. Never created on Windows |
| Normalization | create the parent directory; `dunce::canonicalize` the parent; append the file name; `/` → `\`; uppercase the drive letter; strip a trailing `\`; **no lowercasing** |
| Pipe name | `\\.\pipe\purepoint-<hex of SHA-256(normalized UTF-8)[0..8]>-daemon` |
| Other roles | same hash, `-signal-<nonce>` (per-launch signal pipe) |
| Pipe SDDL | `O:<user SID>D:P(A;;GA;;;<user SID>)(A;;GA;;;SY)` (reads back as `FA`) |
| Flags | first instance `FILE_FLAG_FIRST_PIPE_INSTANCE`; every instance `PIPE_REJECT_REMOTE_CLIENTS`. A failed first create (error 5) means `AddrInUse` |
| Server check of client | `GetNamedPipeClientProcessId` → `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` → `TokenUser` must equal the daemon's SID |
| Client check of server | `GetNamedPipeServerProcessId` → token user SID must equal the caller's; the server token must not be an AppContainer or restricted token, and its integrity must be at least the client's capped at Medium (an elevated `pu` still reaches the normal daemon; a Low-integrity squatter is refused even with no PID file); and if `<socket>.pid` names a live process, it must be the server PID |
| Busy | client retries `ERROR_PIPE_BUSY` for 2 s. Over-cap connections get `BUSY` through an awaited `write_all` (1 s timeout, 128 concurrent writers at most) |
| Disconnect probe | `PeekNamedPipe` (broken pipe) plus a tokio readiness check into the connection's stash (`ReadHalf::peer_sent_or_closed`) |
| Half-close | none; a connection ends when both halves drop |
| Siblings | `daemon.sock.pid`, `daemon.sock.lock`, `daemon.sock.projects.json`, `daemon.log` in the same directory |

### PTY host contract (`pty_manager`, Windows)

Spawn sequence:

1. Create two anonymous pipes (input and output).
2. `CreatePseudoConsole(COORD{cols, rows}, in_read, out_write, 0, &hpc)`. No passthrough flag.
3. Build the attribute list: `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE = hpc` (the HPCON value itself), and `PROC_THREAD_ATTRIBUTE_DESKTOP_APP_POLICY = PROCESS_CREATION_DESKTOP_APP_BREAKAWAY_DISABLE_PROCESS_TREE` (2).
4. Fill `STARTUPINFOEXW` with `STARTF_USESTDHANDLES` and null std handles.
5. Call `CreateProcessW(NULL, cmdline, …, bInheritHandles = FALSE, EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT, env block, cwd)`.
6. Close `in_read` and `out_write`.
7. `CreateJobObjectW`, then set `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, then `AssignProcessToJobObject`, then `ResumeThread`. If any step fails, terminate the suspended process and fail the spawn.
8. Start a dedicated reader thread on `out_read`. It runs until EOF.

`PtyHandle` on Windows holds the HPCON, the input pipe writer, the process and job handles, the pid and the last size set. `size()` returns that size. `resize(cols, rows)` calls `ResizePseudoConsole`, records the size and resizes the parser in order with the output stream.

Command line per launch form:

| Resolved command | Launched as |
|---|---|
| `.exe` | `"<exe>" <args>` with MSVC CRT quoting |
| `.cmd`/`.bat` that only forwards (`@"<exe>" %*`, optionally `@echo off` and `setlocal`/`endlocal`) to an existing `.exe` | that exe, as above |
| any other `.cmd`/`.bat` | `cmd.exe /d /s /c "<"shim"> <args>"`. An argument is quoted if it is empty or contains a space, tab or any of `"&|<>^()%!,;=`. Inside the quotes `"` becomes `""` and `%` becomes `%%cd:~,%`, backslash runs before a quote are doubled, and newline or NUL is rejected |
| `shell` sentinel / `terminal` agent | first found of `pwsh.exe`, `powershell.exe`, `%COMSPEC%` |

Stop sequence (`kill(grace)`, also used by `kill_all_sessions`, `Engine::drop` and `stop_process_group`). A batch (`kill_many`) takes one Toolhelp32 snapshot for all its agents and runs their sequences at once, sharing one grace deadline:

| Step | Claude | Codex | Other agents and shells |
|---|---|---|---|
| 1. Keystrokes (at most 1 s) | write `\x03`, wait 300 ms, write `\x03` | write `\x03` once | none |
| 2. | `ClosePseudoConsole`, then wait until the grace period ends | same | same |
| 3. | `TerminateJobObject(job, 137)` | same | same |
| 4. | `TerminateProcess` every descendant snapshotted (Toolhelp32) before step 1 that is still alive and not in the job, after checking its creation time | same | same |

Console control events (`GenerateConsoleCtrlEvent`) are never used.

Exit codes: `GetExitCodeProcess` as `i32` (`0xC000013A` is reported as `-1073741510`). A job kill reports 137, so the existing "killed" handling matches Unix's `128 + SIGKILL`.

### Agent environment

| Variable | Rule |
|---|---|
| base | the daemon's environment |
| `PATH` | `%USERPROFILE%\.pu\bin`; `%USERPROFILE%\.cargo\bin`; `%APPDATA%\npm`; `%LOCALAPPDATA%\Programs`; `%USERPROFILE%\.local\bin`; then the current `HKCU\Environment` `PATH` and the system `PATH` from the registry (expanded); then the daemon's `PATH`. Joined with `std::env::join_paths`, with duplicates removed case-insensitively |
| removed | `NO_COLOR`, `CLAUDECODE`, `CLAUDE_CODE_*`, `WT_*` |
| set | `TERM=xterm-256color`, `COLORTERM=truecolor`, `PU_SIGNAL_SOCKET` (signal pipe name), `PU_SIGNAL_TOKEN`, plus the Unix `PU_*` variables |
| user name | `USERNAME`, or `GetUserNameW` |
| home | `HOME` when set (test isolation), else `USERPROFILE` (`pu_core::paths::home_dir`) |

### Private files (`pu-core::private_fs`)

| Object | SDDL |
|---|---|
| file | `D:P(A;;FA;;;<user SID>)(A;;FA;;;SY)(A;;GR;;;BA)` |
| directory | `D:P(A;OICI;FA;;;<user SID>)(A;OICI;FA;;;SY)(A;OICI;GR;;;BA)` |

Owner: the current user. `check_private` accepts the user, SYSTEM or Administrators as owner, and only those three as allow entries.

### Autostart (`service.rs`, Windows manager)

| Item | Value |
|---|---|
| Key | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` |
| Value name | `PurePoint Engine` |
| Data | `"%USERPROFILE%\.pu\bin\pu-engine.exe"` (expanded, quoted) |
| Scope | default socket only, as on Unix |
| Status | installed when the value exists; `StartupApproved\Run` disabled ⇒ reported as "disabled in Startup apps" |
| Optional | COM `TASK_TRIGGER_LOGON` task with `UserId = DOMAIN\user`, `LogonType = InteractiveToken`, `RunLevel = LUA`, used only if restart-on-failure is needed |

`pu phone install` writes a second value through the same manager: `PurePoint Point Guard` = `"%USERPROFILE%\.pu\bin\pu.exe" phone start`. `start` runs only that exact entry (an older `pu` left registered must be moved with `pu phone restart`) and launches the payload's `node.exe` detached (`DETACHED_PROCESS | CREATE_NO_WINDOW`) with an explicit environment. `stop` and `restart` ask the bridge to stop while idle (`runtime.stop`) and wait for its process to exit; `--force` terminates the recorded process, matched by pid and creation time. Nothing restarts the bridge after a crash.

### Install layout

| Path | Contents |
|---|---|
| `%USERPROFILE%\.pu\bin\pu.exe`, `pu-engine.exe` | CLI and daemon (installer, `install.ps1`, app first launch) |
| `%USERPROFILE%\.pu\` | `daemon.sock.{pid,lock,projects.json}`, `daemon.log`, `machines.json`, `attachments\`, the same files as on Unix |
| `<project>\.pu\` | manifest, `workspaces.json` v4 (byte-compatible with the Mac), worktrees |
| Tauri app data dir | window geometry, sidebar width, selection, open projects, preferences, custom key bindings |
| Credential Manager | `PurePoint.PointGuard.Pairing` / `<endpoint>` |
| `%LOCALAPPDATA%\PurePoint\point-guard` | Point Guard bridge state (WIN-9.1) |
| `%USERPROFILE%\.pu\pointguard\<version>\` | `pu phone` payload: `runtime-manifest.json` (`layout: "windows"`), `bin\node.exe`, `bin\point-guard-lock.exe`, `bridge\main.js`; `phone-host.json` (port, pid and creation time) and `phone-host.log` beside the versions |
| app install dir (NSIS per-user) | app exe, `pu.exe`/`pu-engine.exe` sidecars, Point Guard runtime in the resource dir's `PointGuard\` (WIN-9.3) |

### Installer (WIN-10.2)

`npm run bundle` (`apps/purepoint-windows/scripts/build-release.mjs [--jobs N]`) builds the release installer in one step: `cargo build --release` of `pu-cli` and `pu-engine` at the repository root, the Point Guard runtime staged and sealed from that build's `pu-point-guard-lock.exe`, then `tauri build --bundles nsis` with the staged manifest's digest as `PUREPOINT_POINTGUARD_MANIFEST_SHA256` and a generated `--config` (`src-tauri/target/bundle-inputs/tauri.bundle.conf.json`) that adds the binaries and runtime as resources. They are resources, not `externalBin` sidecars, so they keep their names and land at the resource root, which in an NSIS install is the install dir beside the app exe: the installer, the daemon lifecycle and the Point Guard `pu.exe` search all look beside the exe, then in the resource dir, so a build-output exe (`src-tauri/target/release/`, where tauri-build copies resources) and an installed one resolve the same files. Tauri returns the resource dir as a verbatim `\\?\` path, from which `node.exe` cannot resolve its entry script, so the app normalizes it (`pu_core::canon::normalize`) before building any runtime or sidecar path. `tauri.conf.json` keeps only `pu-plugin` (in the repository), because tauri-build copies every configured resource on each cargo build, and `cargo clippy`/`cargo test` must not need a staged runtime.

| Install dir (`%LOCALAPPDATA%\PurePoint`, `installMode: currentUser`, no admin) | |
|---|---|
| `purepoint-windows.exe` | the app (Start menu and desktop shortcuts are named PurePoint) |
| `pu.exe`, `pu-engine.exe` | CLI and daemon, copied into `%USERPROFILE%\.pu\bin` at first launch (REQ-WINAPP-036) |
| `PointGuard\` | the sealed runtime above; `pu-point-guard-lock.exe` ships as its `bin\point-guard-lock.exe` |
| `pu-plugin\` | the Claude Code plugin |
| `uninstall.exe` | |

WebView2: `webviewInstallMode` is `embedBootstrapper` (silent), so the installer carries the ~2 MB Evergreen bootstrapper and runs it only when no WebView2 runtime is found (Windows 11 ships one); an offline installer would add ~180 MB for a case Windows 11 does not have. The installer is unsigned until signing is provisioned.

`src-tauri/windows/installer-hooks.nsh` (`NSIS_HOOK_PREINSTALL`, `NSIS_HOOK_PREUNINSTALL`) stops what runs from the install dir before files are replaced or deleted: the app, then the daemon through `pu.exe daemon stop`, then any process whose image is still under the install dir (Point Guard's `node.exe` and lock helper). A real uninstall (not the one an update runs, `/UPDATE`) also deletes the HKCU Run values `PurePoint Engine` and `PurePoint Point Guard` and their `StartupApproved` entries; Tauri's template removes the app's own `PurePoint` value. `%USERPROFILE%\.pu` and `%LOCALAPPDATA%\PurePoint\point-guard` are left in place (the uninstaller removes only the files it installed and then the install dir if empty).

CI: the `installer` job in `windows-app.yml` runs `npm run bundle` on pushes to `main` and `pu/windows` and on `workflow_dispatch`, not on pull requests (two release builds, one with LTO), and uploads the setup exe as the `purepoint-windows-installer` artifact.

Release (WIN-10.4): on a `v<version>` tag, `release.yml`'s `windows` job builds both architectures on `windows-latest`. arm64 is cross-compiled to `aarch64-pc-windows-msvc`. The job runs `build-release.mjs --version <tag>`, which stamps the app version, `pu`'s `PU_RELEASE_VERSION` and the runtime manifest's `puVersion`. It then zips `pu.exe` and `pu-engine.exe` as `purepoint-<version>-<arch>-pc-windows-msvc.zip`. `sign-windows` adds Authenticode when its certificate secret exists (WIN-10.6), then the release minisign signatures for the zips and setup exes, then the updater signatures and a two-architecture `latest-windows.json` (`scripts/sign-release-feed.mjs`, checked against `TAURI_UPDATER_PUBKEY`). `attest` and `publish` attest and publish them with the Unix artifacts. Details: `apps/purepoint-windows/README.md` (Releases).

### Updater (WIN-10.3)

`src-tauri/src/updater.rs` (front end `ui/src/services/updater.ts`, `ui/src/state/updaterStore.ts`, `ui/src/views/shell/UpdateDialog.tsx`) replaces Sparkle with `tauri-plugin-updater` 2.12 (the last release on Tauri 2.11 and Rust 1.89; `default-features = false`, `native-tls`, since an NSIS update needs no zip support and Windows TLS fetches the feed).

- **Feed.** `plugins.updater.endpoints` is `https://github.com/2witstudios/PurePoint/releases/download/appcast/latest-windows.json`: an asset of the same fixed `appcast` release as the Mac's `appcast.xml`, so each platform's release replaces only its own feed asset and neither depends on which release GitHub marks latest. The feed is Tauri's static `latest.json` format; its `platforms` (`windows-<x86_64|aarch64>-nsis` and `windows-<arch>`) point at the setup exe on the versioned `v<version>` release.
- **Signature.** The setup exe is verified against `plugins.updater.pubkey` (minisign) after download and before it runs, and `requireSignedVersion` makes the signature's trusted comment name the version the feed announces, so a tampered feed cannot pair a new version with an older signed installer. There is no release key yet (WIN-10.6): `tauri.conf.json` carries a placeholder starting with `PLACEHOLDER`, and a build with it never fetches the feed and shows "Updates not configured". `npm run bundle` merges `TAURI_UPDATER_PUBKEY` over it; with `TAURI_SIGNING_PRIVATE_KEY` (or `_PATH`, plus `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` when encrypted) it signs each installer with `tauri signer sign --app-version <version>` (`<setup>.exe.sig`) and writes `latest-windows.json` beside it in `bundle/nsis/` (notes from `PUREPOINT_RELEASE_NOTES`); without the private key it skips both with a warning, and a private key without `TAURI_UPDATER_PUBKEY` fails the build. The signing key reaches only the signer, not cargo or the bundler. One run writes the feed for its `--arch`.
- **States** (the `updater-state` event, commands `updater_status`, `updater_check`, `updater_download`, `updater_install`): `idle`, `notConfigured`, `checking`, `upToDate`, `available` (version, notes, date), `downloading` (bytes, total), `readyToRestart`, `installing`, `error`. Help → Check for Updates… opens the update dialog with Sparkle's texts and buttons (Install Update / Remind Me Later, then Install and Relaunch) and is disabled while a check, download or install runs, as Sparkle's `canCheckForUpdates` disables it on the Mac. Settings › About shows the status line and Check for Updates… button (WIN-8.11). There is no background check: Sparkle asks before checking automatically, and that prompt is not ported.
- **Install.** Install and Relaunch first takes Point Guard through the quit path (stop, or the "still running" prompt for the owned run; declining keeps the update ready), then shuts the daemon down (`Shutdown`, terminate after 3 s), then the plugin writes the setup exe to a temp file and runs it passive (`/P /R /UPDATE`, relaunching the app) and the app exits. The installer hooks (Installer, above) still stop anything left running from the install dir.
- **Permissions.** The window is granted none of the plugin's own commands; the app's `updater_*` commands are the only way to install, so an install always passes the release-key check and the shutdown above.
- **Tests.** `src-tauri/tests/updater.rs` runs the plugin in a mock app against a feed served on 127.0.0.1, with a public key and signatures made by throwaway `tauri signer generate` keys (no private key is kept): newer version → available, then downloaded and verified; same version → up to date; a signature from another key, or for another version → error; the placeholder key → not configured with no request made; an unreachable feed → error. Nothing is installed. It is an integration test because the mock app links `TaskDialogIndirect`, and `build.rs` embeds the app manifest (Common Controls 6) in test executables only. `scripts/updater-feed.test.mjs` (in `npm test`) checks the feed and key handling and signs a file with a throwaway key.

### Point Guard runtime (app, WIN-9.3)

`src-tauri/src/pointguard/` (front end `ui/src/services/pointguard.ts`, `ui/src/state/pointGuardService.ts`). The staged payload is the `pu phone` layout, so one staging serves both:

| Path in `<resource dir>\PointGuard\` | Contents |
|---|---|
| `runtime-manifest.json` | `schemaVersion` 1, `contractVersion` 1, `layout: "windows"`, `puVersion`, `piVersion` (1.3.0), `nodeVersion`, `architecture` (`x64`/`arm64`, must match the app), `sourceSHA`, `paths` (`node`, `lockHelper`, `entry`, `instructions`, `skills`), `seal: {algorithm: "sha256", files: {"<forward/slash/path>": "<hex>"}}` |
| `bin\node.exe` | the official `node-v<version>-win-<arch>.zip` pinned in `apps/purepoint-mobile/runtime/node-release.json` (`win-x64`, `win-arm64`), the Mac's Node version |
| `bin\point-guard-lock.exe` | `pu-point-guard-lock.exe` |
| `bridge\`, `node_modules\`, `docs\`, `support\`, `package.json` | the bridge without tests, production dependencies (`npm ci --omit=dev --ignore-scripts`, other platforms' `pi-tui` natives removed) |

`apps/purepoint-windows/scripts/stage-pointguard-runtime.mjs --out <dir> --lock-helper <exe>` stages it and prints the manifest's SHA-256; `--seal <dir>` rewrites only the seal. `npm run bundle` (WIN-10.2, see Installer) adds the directory to the Tauri resources and passes the digest as `PUREPOINT_POINTGUARD_MANIFEST_SHA256`. `pu.exe` is not in the payload: the app uses its sidecar (beside the exe, then the resource dir), else `%USERPROFILE%\.pu\bin\pu.exe`, each passing `check_trusted_binary`; `node.exe` and the lock helper must pass `check_trusted_file`.

Seal: the Mac's `BundleSeal` checks the code signature; Windows signing is not provisioned, so WIN-9.3 seals with the manifest hashes. Before each launch every listed file is hashed and compared, and the directory is walked for unlisted files, links and reparse points. The manifest can be rewritten by whoever can write the install dir; the compile-time pin closes that once the exe itself is signed. Development runs (`PUREPOINT_POINTGUARD_DEV=1`, debug builds only) use the system `node`, the repo's `apps/purepoint-mobile/bridge/main.js` and `target\debug\{pu,pu-point-guard-lock}.exe`, unsealed, as the Mac skips its seal in Debug.

Launch environment, added to the scrubbed copy of the app's:

| Variable | Value |
|---|---|
| `PATH` | `<pu dir>;%SystemRoot%\System32;%SystemRoot%;%SystemRoot%\System32\Wbem;%SystemRoot%\System32\WindowsPowerShell\v1.0` |
| `POINT_GUARD_STATE_DIR` | `%LOCALAPPDATA%\PurePoint\point-guard` (shared with `pu phone`; the state lock admits one owner) |
| `POINT_GUARD_PU_PATH`, `POINT_GUARD_PU_HOME` | the `pu.exe` above, `%USERPROFILE%\.pu` |
| `POINT_GUARD_LOCK_HELPER_PATH` | `bin\point-guard-lock.exe` |
| `POINT_GUARD_INSTANCE_ID` | a fresh UUID per launch |
| `POINT_GUARD_APP_LIFETIME` | `stdin`: the app holds the pipe; EOF (Stop for Quit, app exit or crash) makes the bridge drain and exit, in place of the Mac's SIGTERM |
| `PI_MOBILE_CWD` | only for a recovery folder chosen while stopped |
| `PI_MOBILE_HOST` | the tailnet IPv4 when an up, non-loopback adapter holds it and `%ProgramFiles%\Tailscale\tailscale.exe ip -4` (run with `CREATE_NO_WINDOW`, 3 s deadline) reports exactly it; absent otherwise |

Admin requests go over the owner pipe as `POST /admin/v1` with the bearer token from the private `admin-token`, sent only after the pipe's server is confirmed to be the owned child's pid running as this user. Tauri: commands `pointguard_status`, `pointguard_start`, `pointguard_stop`, `pointguard_restart`, `pointguard_request`, `pointguard_chat_connection`, `pointguard_validate_folder`, `pointguard_home` (the home folder as the daemon and Pi resolve it, which Point Guard treats as too broad to be a project, WIN-8.13); event `pointguard-state`.

### Point Guard chat (WIN-9.4)

`ui/src/state/piChat.ts` ports `PiChatModel` (macOS side) over the bridge's WebSocket v1 contract: `sync`/`send` (Send, Steer, After reply)/`stop`/`sessions`/`history`/`new`/`resume`/`answer` requests with `receipt`s, authoritative `snapshot`s ordered by epoch and revision, `editor` offers, Stop-cancelled queue items offered back for restore, and the private per-endpoint, per-session draft. Every send is saved as a submission (confirmed write) before it leaves; a lost connection, a missing receipt (35 s) or a rejected send keeps it recoverable, and a saved `Sending` receipt becomes `Delivery uncertain` after a restart.

- The bridge authenticates the chat socket only by the upgrade's `Authorization: Bearer <desktop-chat-token>` and `X-PointGuard-Client-ID: <desktopClientId>` headers and refuses any `Origin`; it has no query or subprotocol credential. A page can set neither, so the backend holds the socket (`src-tauri/src/pointguard/chat.rs`, `tokio-tungstenite`, 4 MiB messages) and relays text records over a Tauri `Channel`. It connects only to `ws://127.0.0.1:<port>/v1`, the descriptor's `nativeChatURL`, which `pointGuardChatBinding` binds from WIN-9.3's `onConnection` and drops on `onDisconnect`.
- Preferences (client ID, endpoint, drafts, cancelled IDs) are in `localStorage` as the Mac keeps them in UserDefaults; attachment drafts and submissions are owner-only files in `<app data>\PurePoint.PointGuard\{attachment-drafts,submissions}.json` (40 MiB bound).
- Tauri: commands `pointguard_chat_open(endpoint, secret, clientId, onEvent)` → socket id, `pointguard_chat_send(socketId, text)`, `pointguard_chat_close(socketId)` (1001), `pointguard_recovery_load(name)`, `pointguard_recovery_save(name, json)`. Channel events: `{type: "message", text}`, `{type: "closed", code, reason}`.

### Point Guard pairing secret and attachments (WIN-9.7)

- The pairing secret is a Credential Manager generic credential written by the `keyring` crate (3.x, `windows-native`) with service `PurePoint.PointGuard.Pairing` and the endpoint as account (target name `<endpoint>.PurePoint.PointGuard.Pairing`). The secret never enters the page: `pointguard_chat_connection` saves the managed bridge's secret under its endpoint on every bind and returns only `{endpoint, clientId}`, and `pointguard_chat_open(endpoint, clientId)` reads the secret by endpoint itself. Tauri: `pointguard_pairing_has(endpoint)` (whether a usable secret is saved), `pointguard_pairing_save(endpoint, secret)`, and `pointguard_pairing_import(request)` for Settings, taking `{code}` (the `pi-mobile-pairing` v1 JSON) or `{endpoint, secret}`, validating the address (ws/wss, `/v1`, loopback or tailnet) and secret (32 characters to 1 KiB, one line), and returning the canonical endpoint for `chat.connectSaved`.
- Composer attachments (`ui/src/services/attachmentImport.ts`) come from the file picker, a drop (`dragDropEnabled` is off, so the page receives `File`s) or a paste (an image with no text): images are re-encoded to JPEG within 256 KiB, text must be UTF-8 within 32 KiB, at most four files and 512 KiB in all. PDFs are refused: the Mac extracts their text with PDFKit and WebView2 has no equivalent.
- Agent uploads (`ui/src/services/attachmentUpload.ts`) send `attach_file` in 512 KiB chunks (base64) up to 64 MB and return the daemon's path once the last chunk lands; a folder or an oversized drop is refused before reading.

### Remote relay (Windows client)

```
ssh.exe -T -o BatchMode=yes -o ConnectTimeout=10 -o TCPKeepAlive=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 <ssh_host> <relay>
```

- The app runs this per connection only when the machine's `pu` lacks `--mux`. Otherwise it holds one multiplexed session per machine (`machines.md`, Multiplexed relay, MACH-013): `<relay>` is the same command with `pu daemon proxy --mux`, every probe, request, stream and attach is a channel of it, and the machine's probe is what establishes it. A relay that exits 2, or ends before its hello with exit 0 or 1, is an older `pu`: the app uses one `ssh.exe` per connection for that machine for 10 minutes before trying `--mux` again, and its tooltip suggests upgrading PurePoint there. Exit 255, 127 or 9009 before the hello are classified like a per-connection relay's.

- `pu --machine` also passes `-o ControlMaster=no -o ControlPath=none` before `<ssh_host>`, as on its other ssh commands: Win32-OpenSSH ignores connection sharing, but `PU_SSH` or `PATH` may name an ssh (Git for Windows, MSYS2) that honours a user's ControlMaster config.

- Unix machine: `<relay>` is `/bin/sh -c 'PATH="$HOME/.pu/bin:$HOME/.cargo/bin:$PATH"; export PATH; exec pu daemon proxy'`, the same as the iPad.
- Windows machine (detected once per connection by the start probe: `uname -s` exits non-zero or prints nothing): `<relay>` is `pu daemon proxy`. Windows sshd builds the session environment from the user's registry `PATH`, which includes `%USERPROFILE%\.pu\bin`.
- Exit 0 means a normal close, 69 means no daemon, and 127 or 9009 means `pu` is missing.
- Start daemon runs the machine's start command (`machines.md`, or `pu health` on a Windows machine) with a 60 s limit.
- The probe and the start command pass `-o ConnectTimeout=10 -o TCPKeepAlive=yes` too (MACH-017). A relay whose stdout closes while ssh exits 255 is a dropped link, reported as an error, not as the daemon closing the stream, so an attach reattaches instead of ending as exited.
- Connection resilience (MACH-014 – MACH-018), per machine:
  - The front end's supervisor (`MachineConnection`, `ui/src/services/machines.ts`) is the only thing that decides reachability. It reports every change with the `machine_set_reachable { machineId, reachable }` command: reachable while the machine is connected with its daemon running. A connected state reaches the rest of the app only after that call returns.
  - The backend keeps one gate per machine (`src-tauri/src/daemon/gate.rs`, a process-wide registry of `tokio::sync::watch` states, closed until first reported). While it is closed, opening a relay connection fails at once with no `ssh.exe`, so requests, file and git calls fail fast, and status and workspace subscriptions and attach sessions wait without spending retries. Once it opens each resumes after a uniformly random 0–1 s, and the project refresh likewise.
  - A remote stream that fails while the gate is still open waits for a probe that reached the daemon after its failure, and raises `machine-suspect` (the machine's id; at most once per 5 s per machine), on which the supervisor probes at once.
  - Offline verdicts carry `cause` (`pu_core::ssh_failure::SshFailureCause`) and its `summary`. The machine row names causes the user can act on, and its context menu's Connection Log… lists the last 50 drops in memory, newest first.
  - Offline backoff is 1, 2, 4, 8, then 15 s, each scaled by a random factor in [0.5, 1]. Coming online, `navigator.connection` changes, the window returning to the foreground or gaining focus (at most one probe per 2 s), and a wake from sleep (a 5 s timer seen more than 20 s late) reset it and probe at once. While `navigator.onLine` is false the machine shows "Waiting for network" and nothing is tried.

### App layout (`apps/purepoint-windows`)

```
src-tauri/   Cargo workspace (excluded from root), deps: pu-core (feature ts), pu-transport, tauri 2,
             tauri-plugin-{dialog,opener,notification,updater}, notify, keyring
  src/daemon         one-shot client + lifecycle (DaemonClient, DaemonLifecycle)
  src/attach         per-pane attach connections → Tauri Channel (raw bytes)
  src/subscriptions  status, workspace, projects, fs streams → typed events
  src/watchers       manifest, worktree, file tree, machine registry (notify)
  src/git            git/gh for local projects
  src/conversations  Claude, Codex, OpenCode indexes + transcript parser
  src/secrets        Credential Manager
  src/installer      CLI install into %USERPROFILE%\.pu\bin
ui/src/
  protocol/generated ts-rs output (committed, drift-checked)
  model/ state/ services/ views/ theme/   mirror the Swift folders
```

Tauri surface (typed wrappers in `ui/src/services`): commands `daemon_request(json)`, `daemon_health()`, `attach_open/attach_input/attach_resize/attach_claim_size/attach_close`, `subscriptions_answer_workspace` (the app's answer to a workspace command, written on that project's workspace stream). Events: `status_event`, `workspace_event`, `projects_event`, `fs_event`, `daemon_lost`.

### Hotkey defaults (DEC-8)

Chords match on `KeyboardEvent.code`. Every binding can be remapped.

| Category | Action | Mac | Windows |
|---|---|---|---|
| application | newAgent | ⌘N | Ctrl+Shift+N |
| application | openProject | ⌘O | Ctrl+Shift+O |
| application | settings | ⌘, | Ctrl+, |
| navigation | focusSidebar | ⌘[ | Ctrl+Shift+[ |
| navigation | focusContent | ⌘] | Ctrl+Shift+] |
| navigation | toggleSidebar | ⌘\ | Ctrl+Shift+\ |
| navigation | toggleWorkspaceSidebar | ⌥⌘\ | Alt+Shift+\ |
| navigation | navDashboard | ⌃1 | Alt+Shift+1 |
| navigation | navAgents | ⌃2 | Alt+Shift+2 |
| navigation | navSchedule | ⌃3 | Alt+Shift+3 |
| panes | splitBelow | ⌘D | Alt+Shift+- |
| panes | splitRight | ⇧⌘D | Alt+Shift+= |
| panes | closePane | ⇧⌘W | Alt+Shift+W |
| panes | focusUp | ⌥⌘↑ | Alt+↑ |
| panes | focusDown | ⌥⌘↓ | Alt+↓ |
| panes | focusLeft | ⌥⌘← | Alt+← |
| panes | focusRight | ⌥⌘→ | Alt+→ |
| tabs | closeAgent | ⌘W | Ctrl+Shift+W |
| tabs | newTab | ⌘T | Ctrl+Shift+T |
| tabs | nextTab | ⇧⌘] | Ctrl+Tab |
| tabs | previousTab | ⇧⌘[ | Ctrl+Shift+Tab |
| tabs | selectTab1 … selectTab8 | ⌘1 … ⌘8 | Ctrl+Shift+1 … Ctrl+Shift+8 |
| tabs | selectLastTab | ⌘9 | Ctrl+Shift+9 |
| tabs | breakTab | ⌥⌘D | Alt+Shift+D |
| chat | toggleChatSidebar | ⇧⌘S | Ctrl+Shift+S |

Terminal clipboard: Ctrl+Shift+C copies, and Ctrl+V and Ctrl+Shift+V paste. Ctrl+C copies when text is selected, and is otherwise sent to the PTY. Ctrl+V with no text on the clipboard is sent to the PTY as ^V. Right-click copies the selection, or pastes when nothing is selected; in a mouse-mode program, Shift+right-click does it.

### Fonts, chrome and icons

| Item | Value |
|---|---|
| Terminal and editor font | `"Cascadia Mono", Consolas, monospace`, 13 px default |
| UI font | `"Segoe UI Variable Text", "Segoe UI Variable", "Segoe UI", sans-serif` (Display optical size for titles) |
| Window | `decorations: false`; `data-tauri-drag-region` title area; caption buttons with Segoe Fluent Icons glyphs (minimize, maximize/restore, close); the backend answers `WM_NCHITTEST` with `HTMAXBUTTON` over maximize |
| Icons | `lucide-react`, one map in `ui/src/theme/icons.ts` generated from the parity matrix SF Symbols table; `.fill` symbols use the same icon with `fill="currentColor"` |

## Edge Cases

- **Store pwsh as the agent shell.** Its children leave the job unless the desktop-app policy attribute is set (WIN-1.1 run B). The attribute is mandatory, and the descendant sweep covers anything that still escapes.
- **Agent mid-turn at kill.** `\x03` interrupts the turn instead of exiting. The keystroke step is capped at 1 s, and `ClosePseudoConsole` then stops it. That exit is not clean (Claude 129), but suspended agents still resume from their recorded session.
- **Codex behind a `.cmd` shim that is not a pure forwarder.** cmd stays in the tree, so only one `\x03` is ever sent, and step 2 ends cmd.
- **`NO_COLOR` set system-wide.** It is removed from agent environments only. The CLI's own output still honours it.
- **Daemon started inside a kill-on-close job** (an IDE terminal, CI). The CLI spawns it with `CREATE_BREAKAWAY_FROM_JOB` when the job allows breakaway. Otherwise the daemon lives only as long as that job, and `pu` warns once in `daemon.log`.
- **Same-user impostor on the pipe name.** If it binds first, the real daemon's first-instance create fails (`AddrInUse`) and it exits with a message. Clients refuse the impostor because its PID differs from the live PID in `daemon.sock.pid`. With no PID file, clients connect (the SID matched). This narrows the attack but is not a boundary against code already running as the user.
- **Stale `daemon.sock.pid` naming a recycled PID.** Clients compare against a live process only, and the daemon rewrites the file after taking the lock, so a stale file never blocks a new daemon.
- **Logoff or shutdown.** The GUI-subsystem daemon may be terminated without a control event. Agent trees die through `KILL_ON_JOB_CLOSE`, and the next daemon's init marks them suspended so they resume, as after any crash.
- **Windows Defender or the search indexer holding a file in a worktree.** `fs_retry` waits it out. Past 2 s the error names the path, and `docs/guide/windows.md` documents adding Defender exclusions for `.pu\worktrees`.
- **Editor tab open on a file in a worktree being deleted.** WebView2 holds no OS handle on files the app reads through the backend, so only watchers need releasing. Unsaved edits trigger the Mac's close confirmation first.
- **Two folders that differ only by case** in a case-sensitive directory (`fsutil file setCaseSensitiveInfo`). Pipe names stay distinct (no lowercasing). Project identity compares case-insensitively, so such twins are treated as one project. This is documented as unsupported.
- **`HOME` set by Git Bash or MSYS.** `home_dir` prefers `HOME` for test isolation. Git Bash sets it to the same profile directory in MSYS form, which `dunce` normalizes to the same pipe name.
- **Keyboard layouts.** Chords match physical `code`s, so AZERTY's digit row and AltGr characters do not change app chords. A bare Alt+Shift press, which is the input-language switch, is not an app chord.
- **Replacing a running `pu-engine.exe`.** The image is locked, so the installer renames it aside (REQ-WINAPP-037). `install.ps1` and the updater do the same.
- **Remote Windows machine whose sshd job ends the session's processes.** A daemon started by Start daemon may die with the SSH session. The start probe reports it as stopped, and the guide recommends `pu daemon install` on that machine.
- **Many panes on a remote machine.** Each daemon connection is its own `ssh.exe` and SSH handshake. Startup latency grows with pane count, but Win32-OpenSSH has no `MaxSessions` overflow problem because no connection is shared.

## Exclusions

These Mac and iPad items are not ported. Each one's Windows replacement is listed beside it.

| Not ported | Windows replacement |
|---|---|
| Legacy chat: `Views/Chat/ConversationSidebarView.swift` (`State/ChatState.swift`, `ChatAreaView`, `ChatInputView`, `CodeBlockView`, `ContentBlockView`, `MarkdownTextView`, `MessageStreamView`, `ToolCallCardView` and `ChatStateTests` were deleted from the Mac app in CHAT-3.1) | None needed: unused in the Mac app (iPad DEC-9). Point Guard chat is ported separately (WIN-9.4 – 9.6), and session lists and stream accumulation are ported (WIN-8.16) |
| `Views/MockUI/*`, `Views/PresentedControlDefaults.swift` | None: unreferenced on the Mac |
| The `+iOS` files, `PurePointiPadApp.swift`, and the iOS-only tests | None: iPad build only. The Mac originals they twin are ported |
| Sparkle (`CheckForUpdatesViewModel` and its feed) | `tauri-plugin-updater` with a signed `latest.json` (REQ-WINAPP-076) |
| Keychain (`PiPairingSecret` and other Keychain items) | Windows Credential Manager through `keyring` (REQ-WINAPP-075) |
| `NSOpenPanel`, `NSWorkspace.open`, Reveal in Finder | Tauri dialog plugin folder picker, opener plugin (default app, Reveal in Explorer) (REQ-WINAPP-074) |
| Citadel SSH (`Services/SSH/*`: transport, identity store, host-key pins, key format, sessions) | system `ssh.exe` running `pu daemon proxy` (REQ-WINAPP-053). Keys, agent and `known_hosts` are the user's own OpenSSH setup, as on the Mac |
| `ssh -L` Unix-socket forward, `forward.lock`, stale-forward sweep | the multiplexed exec relay, one `ssh.exe` per machine (WINAPP-013a; per connection for an older `pu`) |
| `HotkeyMonitor` (`NSEvent` monitor) | a WebView `keydown` handler on `KeyboardEvent.code` (REQ-WINAPP-067) |
| Dock tile badge, `NSUserNotification`/`UNUserNotificationCenter` | taskbar overlay badge and toasts through `tauri-plugin-notification` (REQ-WINAPP-078) |
| `BundleSeal` (`SecStaticCodeCheckValidity`) | the runtime manifest's SHA-256 seal over every file of the installed Point Guard runtime, checked before each launch (WIN-9.3, REQ-WINAPP-085; Authenticode is not provisioned) |
| launchd agent / systemd unit (`pu daemon install`) | HKCU `Run` value (WINAPP-011) |
