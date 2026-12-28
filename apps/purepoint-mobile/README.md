# PurePoint Mobile

An iPhone-only app: iPads have their own, the `purepoint-ipad` target of `apps/purepoint-macos`.

The iPhone app shows the agents, terminals and browsers of the machines in your mesh. Each device's grants come from the mesh's signed policy; the owner sets them in Settings › Machines & devices on any machine in the mesh.

## Setup with the Mac app

Install the PurePoint Mac app. It starts the daemon, which the phone talks to; end users need no repository or developer tools.

### Joining the mesh

The iPhone reaches its machines over its mesh device session (`pu-device/3`, C45). There is no separate phone pairing (C47). On a machine in your mesh, open **Devices** and show an invite, or run `pu mesh invite --phone`. In the iPhone app, open **Devices**, tap **Scan invite** (or copy the invite and tap **Paste invite**) and wait for the machine to approve the join. The phone's device key stays in its Secure Enclave; the mesh's signed policy decides its grants on every machine.

The app then connects by itself: it opens one device session to any machine that answers, over its hub or a direct route, and shows every machine in the mesh through it. Each machine authorizes the phone itself. Home lists every machine from the signed policy at once and fills each in as it answers; one that is off shows as offline. Devices shows the state of each machine, with nothing to open or choose. The session is the daemon's own protocol: mutual TLS, then the MACH-013 mux, whose channels each carry one daemon connection (`Services/DeviceMux.swift` and `Services/MeshDeviceSession.swift` in the Mac app's folder, [DAEMON-020](../../docs/architecture/daemon-engine.md)). The app starts with the last machine it used and moves on to the next when that one can't be reached or goes away (`MeshSessionKeeper`, shared with the iPad). It closes the session in the background and opens it again in the foreground. When no machine can be reached, Home says so, keeps what it last knew, and keeps trying. When the versions differ it asks you to update PurePoint.

## iPhone / Xcode — owner-run

Open **[PurePoint.xcodeproj](PurePoint.xcodeproj)** in Xcode 16 or later. Select the **PurePoint** scheme. The project has a standalone iPhone app target (iOS 17+) and a PurePointTests XCTest target; no script phases or references to the PurePoint app, Cargo or installed binaries.

1. In the PurePoint target’s Signing & Capabilities, choose your team and a unique bundle identifier. Choose the matching team for the test target if needed.
2. Select an iPhone simulator and press **Cmd+R** to build/run. Use **Cmd+U** for the domain tests.
3. For a physical iPhone, select your device, keep it on your existing tailnet, accept any local-network permission prompt, then scan a new enrollment QR from the Mac app. Build/run with **Cmd+R**.
4. Exercise the owner checks below before relying on remote control.

From a fresh checkout, run `bash .github/scripts/checkout-tree-sitter.sh` and
`bash .github/scripts/prepare-tree-sitter-packages.sh` from the repository root before
building the iPhone target. These are the same pinned grammars the desktop and iPad targets use.

For everyday physical-device testing, select **PurePoint** (the default) or **PurePoint-Device** and press **Cmd+R**. It builds Release and launches without LLDB; use **PurePoint-Debug** when you need breakpoints. Cmd+U still uses the Debug test configuration. Both schemes install the same app with the same signing and saved mesh/conversation data. No separate backend restart is needed.

If Xcode displays a blank screen with “libobjc.A.dylib is being read from process memory” or “Looking up debug dylib relative path”, compare the Device scheme or a Home Screen launch. Apple documents [debugger-related startup delays](https://developer.apple.com/forums/thread/800067) and recommends disabling Debug executable to isolate them. The shared-cache warning alone does not prove the app is stalled. Launch logs under subsystem `PurePoint`, category `Launch`, emit `SwiftUI App initialized` and `Home appeared`, without credentials or transcript content. A delay before the first marker occurs before this app's App initializer; a gap between markers points to app/model/view initialization. On-device results still require owner verification. If the no-debugger build also pauses, profile that launch with Instruments; don't clear mesh membership or native sessions.


The phone reaches its machines only over its mesh device session: TLS 1.3 on Network.framework with the mesh's own certificate checks, which App Transport Security does not govern, so the plist sets no ATS exceptions. Normal conversation screens contain no RPC controls.

Agents never run local app build phases. Full app/XCTest and temporary ad-hoc artifact proof run through nonpublishing CI; owner Xcode/device acceptance and protected production signing remain separate. Consult the PR exact-head check results for actual proof, rather than inferring acceptance from standalone checks.

## Push notifications

With push on (the default), a machine's agents can reach this iPhone while PurePoint is closed or the phone is locked. A question or permission request pushes by default; finished turns and errors are opt-in. Choose them under **Devices › Notifications**. The phone registers with every machine in the mesh whose grants include push, over the device session, as the one device `device-<its member ID>`. Previews are encrypted on the machine for this phone; the Notification Service Extension decrypts them. See the [push notifications guide](../../docs/guide/push-notifications.md) and [spec](../../docs/product/push-notifications.md).

Push is available only in builds that name a relay. The projects have the rest: the `PushService` extension target, embedded in the iPhone and the iPad app, with its entitlements and Info.plist in `apps/shared/Notifications`. What is left for the owner:

1. **Relay:** deploy [`services/push-relay`](../../services/push-relay/README.md) and set its address, the https base with no `/v1`, as `PUSH_RELAY_URL` in the build settings of both projects. While it is empty, the apps have no push.
2. **Signing:** open both projects once in Xcode, so that it registers the `PushService` app IDs (`dev.purepoint.ios.PushService`, `com.2witstudios.PurePoint.ipad.PushService`), turns on Push Notifications and Keychain Sharing for them, and makes the profiles. Xcode Cloud can't build the app before that.

The app and the extension share the preview key through the Keychain group `PUSH_KEYCHAIN_GROUP`. `aps-environment` is `development` in the project; Xcode makes it `production` when it exports for TestFlight or the App Store. The app tells the relay `development` in Debug builds and `production` in Release, so a Release build run straight from Xcode gets no push, unless `PPPushEnvironment` in its Info.plist says `development`.

Check from the machine with `pu push devices` and `pu push test phone-…`.

## Mobile conversation controls

Machines carry the names they have in the mesh; rename one from a machine that is an admin of the mesh. Tap **Devices** at the bottom of the home screen for the state of each machine, which of them are admins, notifications, and joining or leaving the mesh. The phone only shows the admins; you make one on a machine that Devices names.

The home screen is the desktop sidebar: under **Machines**, each machine with the agents running at its root; under **Projects**, each project with its worktrees and the agents in each, each with one status icon (**?** for a question, **!** for a permission, a spinner while working, a check when finished) instead of the desktop's word. Tap a project, worktree or machine to fold it; tap an agent to open its conversation or terminal, and Back returns to the tree. Long-press a machine, project, worktree or agent and choose **New…** to open **New**, which lists the agents and presets the machine offers plus Terminal (and New worktree on a project): one tap launches it there and opens it once it is running. An agent's long-press menu also has Rename and Stop. A request the machine never confirmed stays listed for review, blocks another launch in the same place until it is checked or dismissed, and is never resent. While an agent is open, the strip above its terminal switches between the other agents in the same worktree. With Control, an open agent's terminal takes the phone's size while you view it (its Mac view reflows too) and returns to the previous size when you leave; view-only phones and older daemons keep the agent's size, double-tap to fit width. Tap the terminal or the keyboard button beside the agent prompt to hide the keyboard. The **⌫** key at the end of the key row deletes one character in the agent's own input box (hold it to keep deleting) and **clear** deletes the current input line, so text already typed into an agent, from the phone or the Mac, can be fixed or cleared. If a send fails, the text stays in the composer, and sending that same text again asks for confirmation, because a failed send can still have reached the agent. Tool activity appears inline, with grouped expandable calls and outputs. Tap the conversation area to dismiss the keyboard for reading; interactive scroll dismissal also remains available.

An open agent's prompt has its own **+** menu with **Photos** (up to 10) and **Files**. Each one is sent to the agent's machine, and its path there is added to the prompt draft for you to write around and send, which is how Claude Code and Codex read images. Photos go as JPEG with the long edge at most 2048 px; files go as they are, up to 20 MB each. This needs Control.

## Verification

Run only the standalone checks from this directory:

```sh
sh verification/check-agent-control.sh
sh verification/check-navigation.sh
swiftc -frontend -parse PurePoint/*.swift PurePointTests/*.swift
plutil -lint PurePoint.xcodeproj/project.pbxproj PurePoint/Info.plist
```

GitHub Actions runs the standalone Swift agent control and navigation checks, and iOS simulator XCTest for mobile changes; see [CI routing](../../docs/contributing/testing.md#ci-routing). The required `Build & Test` check reports on every PR and requires all applicable component jobs to pass; unrelated changes skip component jobs without leaving the required status pending. macOS/Rust changes retain the desktop build and test job. Physical-device and visual acceptance remain owner checks.

Owner acceptance checks: in light/dark and large Dynamic Type, open an agent's chat and terminal, inspect VoiceOver labels, landscape and small-screen spacing, and background and reopen the app while work runs.

## Chat agents

Chat agents (`mode: "chat"`) have no terminal; the phone reads and drives them through the conversation requests of the agent's own machine, under the same **Agents and terminals** grant.

Tap a chat agent to open the shared conversation screen. Tap the header controls for the plan or usage sheet. Depending on the agent's capabilities, you can send text, attach images from Photos or Files, mention workspace files with `@`, answer approvals and questions, stop a turn, change model or mode, manage queued messages, compact and retry. Tap **Queued · N** to browse queued messages. With View only, the transcript and queue stay live, and the composer, approvals and queue actions are hidden. No access closes the screen. Use `@` for workspace files and `/` for agent commands, skills and project saved prompts. Scroll to the top to load earlier messages.

| Access | Read (transcript, history, queue and image previews) | Act (send, approve, configure, manage the queue, upload, sign in and look up composer entries) |
|---|---|---|
| Full access | yes | yes |
| Terminals only | yes | yes |
| View only | yes | no |
| No access | no | no |

The phone follows a conversation with `subscribe_conversation` and acts with the same requests as the Mac (`apps/shared/AgentControl/PhoneConversation.swift`). An action whose answer is lost may have reached the agent: it is shown as uncertain and never sent again by itself.

## Workspace management authorization and recovery

Workspace management is part of **Full access**, granted per device in the mesh's policy. Mutations also require terminal Control, so **Terminals only** and lower cannot change workspaces. View can browse registered projects, empty workspaces, worktrees and agents; Off denies them all. The machine's daemon authorizes each request, as the device the certificate names.

New agent supports explicit project root, existing worktree or deliberate new worktree. New terminal uses scoped daemon Spawn terminal, writes the manifest, and appears in that workspace. Catalog availability is an executable hint using the daemon's login PATH and project-root cwd; a worktree-relative command, wrapper or runtime may still fail. 

A request whose answer is lost is uncertain: the machine may have done it. It stays listed for review and is never repeated by itself; reconnecting reads the machine's inventory again, which shows what happened. Review it before launching again.

Owner Xcode/device checks remain required for the iPhone UI; do not run app build phases from an agent.
