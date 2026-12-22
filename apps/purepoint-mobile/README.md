# PurePoint Mobile

The iPhone app shows the agents, terminals and browsers of the machines in your mesh. Each device's grants come from the mesh's signed policy; the owner sets them in Devices on any machine in the mesh. The phone never uses SSH.

This folder also holds the Node bridge (`bridge/`, `runtime/`, `support/`). The iPhone and iPad no longer use it.

## Setup with the Mac app

Install the PurePoint Mac app. It starts the daemon, which the phone talks to; end users need no repository, external Node or npm.

### Joining the mesh

The iPhone reaches its machines over its mesh device session (`pu-device/2`, C45). There is no separate phone pairing (C47). On a machine in your mesh, open **Devices** and show an invite, or run `pu mesh device invite`. In the iPhone app, open **Devices**, tap **Scan invite** (or copy the invite and tap **Paste invite**) and wait for the machine to approve the join. The phone's device key stays in its Secure Enclave; the mesh's signed policy decides its grants on every machine.

Devices then lists the mesh's machines. Opening one starts a device session to it, over its hub or a direct route, and the app shows every machine in the mesh through it: each one authorizes the phone itself. The session is the daemon's own protocol: mutual TLS, then the MACH-013 mux, whose channels each carry one daemon connection (`Services/DeviceMux.swift` and `Services/MeshDeviceSession.swift` in the Mac app's folder, [DAEMON-020](../../docs/architecture/daemon-engine.md)). The app reopens the last machine at launch, closes the session in the background, and opens it again by itself when it drops. When the versions differ it asks you to update PurePoint.

## Development and package proof

The lockfile pins vanilla `@earendil-works/pi-coding-agent` **1.1.0** and `ws` **8.22.0**. Development requires Node 26+ and `npm ci --ignore-scripts`; this is separate from end-user installation. Do not globally install the harness or overwrite running pu binaries. The managed launcher uses bundled versioned support/instructions and explicit CLI routing; existing native Pi resources remain compatible. Cross-project operations use `PU_PROJECT_ROOT=/absolute/project pu ...` or an explicit cwd, never an inherited builder identity.

`runtime/package-runtime.py` stages the supported Node26.13.0, complete production graph and pu helper into an app artifact. `runtime/sign-runtime.py` signs nested code before the outer app, with Node JIT entitlement. Nonpublishing CI (arm64 on pull requests that touch packaging inputs; x64 and universal on `main`, nightly and manual runs) verifies arm64, x64 and universal resources, signatures and relocated empty-HOME/stripped-PATH launch, then state-preserving bundle replacement. Ad-hoc proof does not establish Developer ID/notarization or physical-device acceptance. The normative [setup/trust contract](../../docs/product/point-guard-setup.md) defines private state and listener/admin boundaries.

## iPhone / Xcode — owner-run

Open **[PurePoint.xcodeproj](PurePoint.xcodeproj)** in Xcode 16 or later. Select the **PurePoint** scheme. The project has a standalone iPhone app target (iOS 17+) and a PurePointTests XCTest target; no script phases or references to the PurePoint app, Cargo or installed binaries.

1. In the PurePoint target’s Signing & Capabilities, choose your team and a unique bundle identifier. Choose the matching team for the test target if needed.
2. Select an iPhone simulator and press **Cmd+R** to build/run. Use **Cmd+U** for the domain tests. Standalone verification scripts provide isolated loopback desktop and pinned-TLS phone fixtures.
3. For a physical iPhone, select your device, keep it on your existing tailnet, accept any local-network permission prompt, then scan a new enrollment QR from the Mac app. Build/run with **Cmd+R**.
4. Exercise the owner checks below before relying on remote control.

From a fresh checkout, run `bash .github/scripts/checkout-tree-sitter.sh` and
`bash .github/scripts/prepare-tree-sitter-packages.sh` from the repository root before
building the iPhone target. These are the same pinned grammars the desktop and iPad targets use.

For everyday physical-device testing, select **PurePoint** (the default) or **PurePoint-Device** and press **Cmd+R**. It builds Release and launches without LLDB; use **PurePoint-Debug** when you need breakpoints. Cmd+U still uses the Debug test configuration. Both schemes install the same app with the same signing and saved mesh/conversation data. No separate backend or bridge restart is needed.

If Xcode displays a blank screen with “libobjc.A.dylib is being read from process memory” or “Looking up debug dylib relative path”, compare the Device scheme or a Home Screen launch. Apple documents [debugger-related startup delays](https://developer.apple.com/forums/thread/800067) and recommends disabling Debug executable to isolate them. The shared-cache warning alone does not prove the app is stalled. Launch logs under subsystem `PurePoint`, category `Launch`, emit `SwiftUI App initialized` and `Home appeared`, without credentials or transcript content. A delay before the first marker occurs before this app's App initializer; a gap between markers points to app/model/view initialization. On-device results still require owner verification. If the no-debugger build also pauses, profile that launch with Instruments; don't clear mesh membership or native sessions.


The phone reaches its machines only over its mesh device session: TLS 1.3 on Network.framework with the mesh's own certificate checks, which App Transport Security does not govern, so the plist sets no ATS exceptions. Normal conversation screens contain no RPC controls.

Agents never run local app build phases. Full app/XCTest and temporary ad-hoc artifact proof run through nonpublishing CI; owner Xcode/device acceptance and protected production signing remain separate. Consult the PR exact-head check results for actual proof, rather than inferring acceptance from standalone checks.

## Push notifications

With push on (the default), a machine's agents can reach this iPhone while PurePoint is closed or the phone is locked. A question or permission request pushes by default; finished turns and errors are opt-in. Choose them under **Devices › Notifications**. The phone registers with every machine in the mesh whose grants include push, over the device session, as the one device `phone-<its member ID>`. Previews are encrypted on the machine for this phone; the Notification Service Extension decrypts them. See the [push notifications guide](../../docs/guide/push-notifications.md) and [spec](../../docs/product/push-notifications.md).

Push is available only in builds that name a relay. Owner setup in Xcode:

1. **`PurePoint` target:** add **Push Notifications** and **Keychain Sharing** with the group `dev.purepoint.ios.push`.
2. **`PurePoint/Info.plist`:**
   - `PPPushRelayURL`: the relay's https base, with no `/v1`.
   - `PPPushKeychainGroup`: the group with your team prefix, e.g. `M96WTV3CKX.dev.purepoint.ios.push`.
   - `PPPushEnvironment` (optional): `sandbox` or `production`. It defaults to sandbox for Debug builds and production for Release, and must match `aps-environment`.
3. **Notification Service Extension target** (bundle id `dev.purepoint.ios.PushService`, iOS 17.0, embedded in `PurePoint`):
   - Add `apps/shared/Notifications/NotificationService.swift`, `PushPayload.swift` and `PushKeys.swift`.
   - Add `PUREPOINT_PUSH_EXTENSION` to *Active Compilation Conditions*.
   - Add the same Keychain Sharing group, and set `PPPushKeychainGroup` in the extension's Info.plist.
4. **Relay:** `APNS_TOPICS` must include `dev.purepoint.ios` ([`services/push-relay`](../../services/push-relay/README.md)).

Check from the machine with `pu push devices` and `pu push test phone-…`.

## Mobile conversation controls

Machines carry the names they have in the mesh; rename a machine on the machine itself. Tap **Devices** at the bottom of the home screen to open another machine.

The home screen is the desktop sidebar: **Machines**, each holding its projects, their worktrees and the agents in each, with the same status dot and Permission/Question/Working/Idle pill as the desktop. Tap a project, worktree or machine to fold it; tap an agent to open its conversation or terminal, and Back returns to the tree. The **+** on a project or worktree row opens **New**, which lists the agents and presets the machine offers plus Terminal (and New worktree on a project): one tap launches it there and opens it once it is running. Long-press an agent for Rename or Stop. A request the machine never confirmed stays listed for review, blocks another launch in the same place until it is checked or dismissed, and is never resent. While an agent is open, the strip above its terminal switches between the other agents in the same worktree. With Control, an open agent's terminal takes the phone's size while you view it (its Mac view reflows too) and returns to the previous size when you leave; view-only phones and older daemons keep the agent's size, double-tap to fit width. Tap the terminal or the keyboard button beside the agent prompt to hide the keyboard. The **⌫** key at the end of the key row deletes one character in the agent's own input box (hold it to keep deleting) and **clear** deletes the current input line, so text already typed into an agent, from the phone or the Mac, can be fixed or cleared. If a send fails, the text stays in the composer, and sending that same text again asks for confirmation, because a failed send can still have reached the agent. Tool activity appears inline, with grouped expandable calls and outputs. Tap the conversation area to dismiss the keyboard for reading; interactive scroll dismissal also remains available.

An open agent's prompt has its own **+** menu with **Photos** (up to 10) and **Files**. Each one is sent to the agent's machine, and its path there is added to the prompt draft for you to write around and send, which is how Claude Code and Codex read images. Photos go as JPEG with the long edge at most 2048 px; files go as they are, up to 20 MB each. This needs Control.

## Deterministic fixture and preview

No provider/API calls or native session writes are made by fixture mode. It uses a real RPC child and the same bridge/controller/network path:

```sh
cd apps/purepoint-mobile
PI_MOBILE_HOST=127.0.0.1 \
PI_MOBILE_TOKEN_FILE=/absolute/private/pairing-secret \
npm run fixture
```

This CLI fixture is loopback-only and cannot authorize a phone. Phones reach a machine only over a mesh device session. The RPC fixture supports:

| Message              | Exercise                                                                |
| -------------------- | ----------------------------------------------------------------------- |
| Any ordinary message | Streaming prose, code, tool details and accepted receipt                |
| `/fixture-slow`      | Six-second response: type more, Steer / After reply, Stop or disconnect |
| `/fixture-confirm`   | Native confirmation                                                     |
| `/fixture-select`    | Native selection                                                        |
| `/fixture-input`     | Native text input                                                       |
| `/fixture-dialog`    | Native extension editor                                                 |
| `/fixture-draft`     | Extension offers composer text without replacing your draft             |
| `/fixture-error`     | Visible response error                                                  |

The fixture conversation list includes a read-only historical conversation you can resume. Extension dialogs remain pending across connection loss; cancellation sends the correlated response. Pi-native timeouts remove expired dialogs. String widgets, notices and statuses are displayed; custom terminal components and other TUI-only UI are not supported by upstream RPC.

## Verification

Run only the standalone checks from this directory:

```sh
npm test
npm run check
npm audit
sh verification/check-agent-control.sh
sh verification/check-navigation.sh
swiftc -frontend -parse PurePoint/*.swift PurePointTests/*.swift
plutil -lint PurePoint.xcodeproj/project.pbxproj PurePoint/Info.plist
```

Node tests include byte-fragmented JSONL/Unicode framing, bounded projection, branch/compaction history, child failures, ID correlation, queue ordering and stale Stop races, reconnect partials/dialogs/editor offers, concurrent clients/authentication, a full real fixture WebSocket→RPC flow, read-only native-session browsing with a byte-for-byte unchanged source file, skill discovery, and the **actual published vanilla runtime** in an isolated temporary config with no owner credentials/model calls. Native skill loading is checked against the pinned runtime. TypeScript checks the JS bridge.

GitHub Actions runs bridge tests and typechecking, standalone Swift agent control and navigation checks, and iOS simulator XCTest for mobile changes; see [CI routing](../../docs/contributing/testing.md#ci-routing). The required `Build & Test` check reports on every PR and requires all applicable component jobs to pass; unrelated changes skip component jobs without leaving the required status pending. macOS/Rust changes retain the desktop build and test job. Physical-device and visual acceptance remain owner checks.

Owner acceptance checks: in light/dark and large Dynamic Type, open an agent's chat and terminal, inspect VoiceOver labels, landscape and small-screen spacing, and background and reopen the app while work runs.

## Recovery and bounded limits

Accepted/queued/handled is separate from run completion; `agent_settled` is the idle boundary. Stop serializes `clear_queue` before `abort`, returns canceled text (also retained in bounded reconnect recovery snapshots), targets the observed session epoch/run and does not kill Pi or PurePoint workers. Sessions are listed using native SessionManager metadata, selected using native RPC, and browsed read-only through native in-memory branch semantics. There is no transcript database or Pi JSONL rewriting.

The phone never automatically resends an uncertain command. Receipt IDs are deduplicated within a bounded 2,000-request bridge-lifetime window; this is not durable exactly-once execution. Restarting the bridge cannot recover in-flight receipts or unfinished generation; persisted native Pi conversations can be resumed. The managed bridge restores its durable selected native session, including a setup-only conversation before its first prompt.

RPC records are limited to 8 MiB; read-only history files to 16 MiB; requests to 1 MiB; network backlog to 4 MiB. History shows at most 500 rows with a 1 MiB aggregate wire budget, tool detail has a 256 KiB budget, queue detail 128 KiB, and long text is visibly truncated. Full native history remains in Pi. There are at most 32 pending dialogs and 100 visible tools. Thinking is not exposed; images have text placeholders. Summaries/context edits retain native semantics: the display shows raw selected branch history and summary markers, while Pi independently builds compacted/edited model context.

See [the researched contract and requirements](docs/contract.md) and [validation evidence](docs/validation.md).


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

Bridge verification requires the isolated lock helper (no install): from repository root run `cargo build -p pu-cli --bin pu-point-guard-lock`, then from this directory set `POINT_GUARD_LOCK_HELPER_PATH` to the absolute worktree `target/debug/pu-point-guard-lock` path for `npm test`. Run `npm run check` separately. Owner Xcode/device checks remain required for the Mac toggle and iPhone UI; do not run app build phases from an agent.
