# iPad App

**Maturity: SPECIFIED** | ID Prefix: IPAD | Dependencies: `product/desktop-app.md`, `product/machines.md`, `architecture/desktop-app-integration.md`, `architecture/ipc-api.md`

## Purpose

The iPad app is the macOS app minus the local machine. It is the desktop app as if the desktop app could only reach other machines. It has literal parity with the Mac app, UI shell included:

- sidebar outline, pane grid and tabs;
- interactive terminals, editor, file tree, diffs and review;
- command palette, hotkeys and the menu bar;
- the Agents & skills page, for one machine at a time;
- Settings.

Every project lives on a machine running pu-engine, exactly like a remote machine in the Mac app today (`machines.md`). The iPad reaches it through its mesh (IPAD-018). When this ships, an iPad with a hardware keyboard is a complete PurePoint workstation against any machine running pu-engine.

This is not a variant of the iPhone app (`apps/purepoint-mobile`). That app is a drawer-based agent viewer.

## Conceptual Model

```
iPad app (target purepoint-ipad, same source groups as purepoint-macos)
  Membership          this iPad's place in one mesh, joined with an invite; its keys stay on the device
  Mesh (IPAD-018)     one pu-device/3 session to any machine of the mesh; the others through it
  DaemonTransport     MeshMachineTransport (iPad) | UnixSocketTransport (Mac)
  Projects            always machine-backed: (machineId, projectRoot), DaemonProjectHost
```

- **Machine** has the same meaning as in `machines.md`: a member of the mesh, by its member ID and its roster name.
- **Daemon connection** means one newline-JSON stream to the machine's daemon. On the Mac it is a Unix socket. On iPad it is one channel of the mesh session. The daemon protocol is unchanged (MACH-002).
- **Seam, not fork.** The Mac app already models remote machines end to end: `ProjectKey.machineId`, `DaemonEndpoint.machine(id)`, `DaemonProjectHost`, `MachineState`, `RemoteLayoutSaver`, and the `usesRemoteHost` flags in the terminal and preview. The iPad keeps all of that and swaps only what cannot exist on iOS: the daemon transport, the AppKit view classes, and local-machine services.

## Research Notes

What this spec builds on:

- Remote machines (APP-016, `machines.md`) already have full project parity through `DaemonProjectHost`, for files and git over daemon RPC (protocol ≥ 9).
- Since C47 (2026-12-15) the iPhone and the iPad both join a mesh and reach its machines over a `pu-device/3` session, under the device's mesh grants.

## Decisions

! [IPAD-001] Scope is the macOS app minus the local machine — the owner chose full parity including the UI shell (2026-10-20); with no local device every project is machine-backed, which the Mac's remote-machine path already supports end to end.

! [IPAD-002] Shared source, second target — `purepoint-ipad` is a second target in `apps/purepoint-macos/purepoint-macos.xcodeproj` compiling the same synchronized source groups, with file-level `#if os(macOS)` / `#if os(iOS)` guards and `<Name>+iOS.swift` UIKit twins that keep the Mac type names (DEC-1). Parity then holds by construction, SwiftUI call sites do not change, and synchronized groups avoid per-file pbxproj churn.

! [IPAD-003] AppKit shims for value types, twins for views — on iOS one shim file aliases `NSColor`, `NSFont` and `NSImage` and provides `Color(nsColor:)` (DEC-5). This replaces rewriting about 42 call sites. Only AppKit view classes get real UIKit twins.

! [IPAD-004] One transport seam. Daemon traffic goes through a `DaemonTransport` protocol (`openStream() → DaemonByteStream`). `UnixSocketTransport` serves the Mac, `MeshMachineTransport` the iPad, so nothing above it knows which it is on.

! [IPAD-012] Machine-scoped daemon views. The Agents & skills page, commit checks and agent settings target the daemon of the machine that owns the current sidebar selection. Each names that machine at its top, and offers a machine picker when nothing is selected. Rationale: on the Mac these views are scoped to the local daemon (APP-016). The iPad has no local daemon, and the selected machine is the iPad's equivalent of "this machine".

! [IPAD-014] Local notifications while running, pushes otherwise — agent-signal notifications and the app badge are posted with `UNUserNotificationCenter` while the app is running or suspended (DEC-10). Machines whose daemons push to this iPad ([push notifications](push-notifications.md)) reach it while the app is closed or the device is locked, and the iPad skips local alerts for those machines so nothing arrives twice (REQ-PUSH-015).

! [IPAD-018] The mesh is the only source of machines. While the app is in use the iPad keeps one `pu-device/3` session open (`TabletMesh`), to the machine it used last, and moves on to the next when that one can't be reached. Every other machine is called through it. Each of the mesh's machines is a sidebar machine with its projects, terminals, files and chats (`MeshMachineConnection`, `MeshMachineTransport`), under the grants this iPad has there. Settings › Machines & devices marks the machines that are admins and shows each one's role, read from the signed policy this iPad holds; an iPad never makes, approves or removes one. Rationale: the Mac already shows mesh machines this way (C41), so the views need nothing new.

IPAD-005 to IPAD-010 specified machines reached over SSH. They are retired and their numbers are not reused.

! [IPAD-015] Legacy chat guarded — `SessionListState` and `StreamAccumulator` are unused in the Mac app and are guarded `#if os(macOS)`, not ported (DEC-9). `ChatState`, `ChatAreaView`, `ChatInputView` and the views only they reached were deleted in CHAT-3.1, and `ConversationSidebarView` with Point Guard; the iPad shows chat agents in the shared `apps/shared/AgentChat` views.

! [IPAD-016] iPadOS 26 minimum, multiple scenes — matches the macOS 26.1 baseline for the menu bar, windowing and SwiftUI parity (DEC-7); each window gets its own shell like the Mac `WindowGroup`.

! [IPAD-017] Builders build only the iPad scheme — `xcodebuild -scheme purepoint-ipad -destination 'generic/platform=iOS Simulator'` build and test are allowed for agents because the target has no cargo or install phase (DEC-6); the macOS target is built only by the owner.

## Requirements

### Scope and shell

- REQ-IPAD-001: Given the iPad app, should present the Mac app's shell: sidebar outline, pane grid with tab stacks, workspace files sidebar, command palette, the Agents & skills page (APP-094) and Settings, all driven by the same state types as the Mac.
- REQ-IPAD-002: Given the iPad app, should offer no local machine. Every project is machine-backed on `DaemonProjectHost`; the sidebar (APP-020) lists each machine by name, with its running root sessions, above the projects; a worktree or session on another machine ends in that machine's icon, in its color (no Local, D-H12). Each machine's connection controls are on its page in Settings › Machines & devices.
- REQ-IPAD-003: Given a hardware keyboard, should deliver the Mac key bindings from `KeyBindingState` as `UIKeyCommand`s posting the same `.hotkeyAction` notifications. The app's `.commands` menus should appear in the iPadOS menu bar.
- REQ-IPAD-004: Given an agent pane, should run an interactive terminal fed by `DaemonAttachSession`, with Ctrl, Alt, Esc and arrow keys, resize claims, scrollback scrolling, selection copied to `UIPasteboard`, and links opened with `UIApplication.open`. It should keep the Mac's remote-terminal rules from `machines.md`.
- REQ-IPAD-041: Given an agent pane, should send photos and files to the agent's machine and type their paths into its prompt, without submitting, as a Mac drop onto a remote agent does. The pane's paperclip button offers Photos (up to 10) and Files. A pasted image (an image and no text on the clipboard) and items dragged in from other apps go the same way. Photos and dropped images are sent as JPEG with the long edge at most 2048 px; files go as they are, up to the daemon's 64 MiB limit. Uploads use daemon `attach_file` (`machines.md`). A failed upload shows an alert and types nothing.
- REQ-IPAD-005: Given a file pane, should browse, edit and save with syntax highlighting, a line-number gutter and Markdown preview. Saves keep the remote conflict and size rules from `machines.md`.
- REQ-IPAD-006: Given review changes, should render the same diffs and inline code as the Mac (APP-010, APP-015).
- REQ-IPAD-007: Given multiple iPad windows, should give each window its own shell, as each Mac window has.
- REQ-IPAD-008: Given a Mac action that opens something locally (Reveal in Finder, Open Local Copy, open in default app), should present a share sheet or Quick Look of the fetched local copy. "Reveal in Finder" itself is not offered.
- REQ-IPAD-009: Given Open Project, should pick a machine and browse its folders through daemon `fs_list` in folder-browsing mode (`directories_only`, `machines.md`), then open the chosen folder as a project root on that machine with the daemon's `reopen_project` request. The picker follows the Mac open panel: back/forward, a folder pop-up and path bar, a show-hidden toggle, Cancel/Open, and the panel's keys. It offers no New Folder, because the daemon creates no directories on request. `/`, the home folder and its ancestors cannot be opened, matching the daemon's rule.
- REQ-IPAD-042: Given Remove Project, should unregister the project on its machine for every connected device. The checkout, Git data, worktrees, layouts and `.pu/` are kept for explicit Open Project. Refresh and reconnect follow the machine's registry and keep unrelated projects when metadata is partial. The local Hide action is independent.
- REQ-IPAD-010: Given the Agents & skills page, commit checks or agent settings, should act on the daemon of the machine that owns the current selection and name that machine (IPAD-012).
- REQ-IPAD-011: Given the app moving to the background, should pause polling and save the workspace layouts and selection a Mac quit saves, since iOS may end a suspended app without notice. Given it returning to the foreground, should refresh state and resume streams. Stream reconnect loops wait for the foreground rather than spend their retries while suspended.

### Mesh machines

- REQ-IPAD-043: Given a membership, should show every machine of the mesh in the sidebar, reached over one session, and follow machines that join, leave or are renamed.
- REQ-IPAD-044: Given a machine that can't take the session, should try each other machine at once, then go round again with the usual delays. Given that this iPad was removed or its certificate expired, should say so and try no other.
- REQ-IPAD-045: Given the app suspended, should end the session, and reopen it in the foreground.
- REQ-IPAD-047: Given no membership, should offer two ways in and start neither by itself: connect a computer (Settings › Machines & devices), or try the demo.
- REQ-IPAD-048: Given the demo, should show its sample machines, which answer in memory (`DemoMachines`) and dial nothing, under a bar that says it is a demo and has Exit and Connect a computer. Exiting it or joining a mesh should remove them all.

- REQ-IPAD-015: Given a session that drops, should fail the daemon streams on it with the same errors a closed Unix socket produces, reconnect with backoff, and resubscribe the streams as after a daemon restart on the Mac.
- REQ-IPAD-019: Given a daemon with an unsupported protocol version, should show the machine as incompatible and make no other requests (as on the Mac).
- REQ-IPAD-046: Given state left by a version that reached machines over SSH (the device's SSH key and host-key pins in the Keychain, its `machines.json`, and the settings kept for those machines), should delete it once at launch and keep everything about mesh machines.
- REQ-IPAD-047: Given a machine that the iPad is connected to itself, and whose agents' questions it may answer in every project, should show on that machine's page how much agents may do with the apps there, and the person's rules, only to look, with "You can change this only in PurePoint on {machine}." (HAND-5.7). Show nothing when the machine doesn't tell it, and no level or rule while none can be promised. "Never ask me" (HAND-5.11) is always there and can be changed, after a confirmation when it is turned on.

REQ-IPAD-012 to REQ-IPAD-014, REQ-IPAD-016 to REQ-IPAD-018 and REQ-IPAD-020 to REQ-IPAD-031 specified machines reached over SSH. They are retired and their numbers are not reused.

### Notifications

- REQ-IPAD-039: Given an agent signal while the app is running or suspended, should post the same local notification as the Mac through `UNUserNotificationCenter`. It should set the app badge to the unread count in place of the dock tile.

### Exclusions

- REQ-IPAD-040: Given the exclusion list (Interfaces), should not offer any listed feature on iPad, and should hide its Settings rows and menu items rather than show disabled placeholders.

## Sum Sheet

iPad = Mac − local machine. Projects ⇒ machine-backed. Machines = the mesh roster. Daemon connection = one channel of one mesh session. Notifications are local while the app runs, pushes otherwise.

## Interfaces

### Transport seam (app)

```swift
protocol DaemonByteStream: AnyObject, Sendable {
    func write(_ data: Data) async throws
    func read() async throws -> Data?   // nil = closed by the other side
    func close()
}
protocol DaemonTransport: Sendable {
    func openStream() async throws -> DaemonByteStream
}
```

- `DaemonClient`, `DaemonAttachSession`, `DaemonWorkspaceSubscription` and `DaemonStatusSubscription` open their connections only through `DaemonTransport`.
- `sendBlocking` keeps its signature and timeout.
- `DaemonEndpoint.local` and `.machine(id)` resolve to `UnixSocketTransport` on macOS, at today's paths.
- On iOS, `.machine(id)` resolves to `MeshMachineTransport`, and `.local` does not exist as a reachable endpoint.

### Debug launch arguments

Debug builds (`#if DEBUG`) take launch arguments that let scripts reach a screen in a simulator without touching the UI. Each one runs the same code the UI runs. Release builds ignore them.

| Argument | Effect |
|---|---|
| `-PUDebugSelectAgent <agent id>` | Selects the workspace holding that agent once a machine's layout lists it, as if the user clicked its sidebar row, so its terminal opens. Gives up after a minute. |
| `-PUDebugTerminalInput "<keys>"` | Types the keys into the first terminal that shows output, through the same input path as the keyboard, 1.5 s after that output. Text is typed as is; `<Enter>`, `<Esc>`, `<Tab>`, `<BS>`, `<Up>`, `<Down>`, `<Left>`, `<Right>`, `<C-x>` (Ctrl) and `<M-x>` (Alt) are keys. |
| `-PUDebugOpen <route>` | Opens a screen through the navigation the UI uses, once what it names has loaded (gives up after a minute). Routes: `settings` or `settings/<section>` with `general`, `devices` (Machines & devices), `agents`, `hotkeys` or `display`; `project/<name>` (project detail; Root checkout opens from it) and `worktree/<project>/<branch>` (worktree detail and review), each for the first machine project with that name; `add-machine` (Settings › Machines & devices, as the footer's button opens it); `open-project` (the Open Project folder picker). No route selects a workspace, because that attaches its terminals; use `-PUDebugSelectAgent` with an agent you spawned. |

### Exclusion list

These Mac features are excluded on iPad:

- **Local machine.** No local daemon (`DaemonLifecycle`, `--managed` auto-start, quit-time shutdown), and no local projects or `LocalProjectHost`. Also excluded: the `ManifestWatcher`, `WorktreeWatcher` and `FileTreeWatcher` local watchers, and `shutdownWithSuspend`.
- **Installers and updates.** No CLI install (`CLIInstaller`) and no Sparkle updates (`CheckForUpdatesViewModel`, About/updates rows).
- **Local conversation indexes.** No Claude, Codex or OpenCode indexes over `~/.claude`, `~/.codex` or `~/.local/share/opencode`, and no `ClaudeProcess`.
- **Legacy chat (DEC-9).** `SessionListState` and `StreamAccumulator` are excluded (`ChatState`, `ChatAreaView` and `ChatInputView` were deleted in CHAT-3.1).
- **Local-only features.** Excluded: `HotkeyMonitor` global hotkeys (replaced by `UIKeyCommand`) and Reveal in Finder (replaced by share sheet or Quick Look).
- **Belongs to other plans.** MESH peer-daemon federation.
- **The iPhone app.** No changes to the iPhone app's UI.

## Edge Cases

- **App suspended with streams open.** The app ends the session (REQ-IPAD-045). In the foreground it opens a new one and the streams resubscribe (REQ-IPAD-011, REQ-IPAD-015). Remote agents keep running (MACH-004).
- **Connection dies without closing** (a NAT drop, a network change). A health probe that times out shows the machine as offline, and it is probed again with the reconnect backoff, so it never reads as connected on a dead session.
