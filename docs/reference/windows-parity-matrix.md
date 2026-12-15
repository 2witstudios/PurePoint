# Windows Parity Matrix

Maps every macOS app source file to its planned counterpart in the Windows app (`apps/purepoint-windows`, Tauri 2 + React + TypeScript; DEC-7). The plan is the WIN epic; each WIN leaf moves its rows to `ported` in the PR that ports them.

- Baseline: `b275081`. Sources: `apps/purepoint-macos/purepoint-macos/`, `apps/purepoint-macos/purepoint-macosTests/` and `apps/shared/`.
- Windows paths are relative to `apps/purepoint-windows/`: `ui/src/{protocol,model,state,services,views,theme}` for the front end, `src-tauri/src/...` for the Rust backend. They are planned locations; the porting leaf may refine them and updates this file in the same PR.
- Status is `todo`, `ported` or `excluded`. Excluded rows have no leaf and must give a reason: the `+iOS` files and whole-file `#if os(iOS)` files (iPad build only) and the DEC-11 exclusions. Every other row names exactly one WIN leaf.
- `node scripts/check-parity-matrix.mjs` fails when a Swift file, a test file or an SF Symbol in the source is missing here, or a non-excluded row lacks a leaf. `--no-todo` also fails on any `todo` row (the WIN-10.5 and WIN-11.1 gate).
- Keep the tables in this exact format: one row per line, cells separated by `|`, file names in backticks.
- Shared files use repository-relative paths. Shared test files use a `Test.swift` or `Tests.swift` suffix or live in a `Tests/` directory.
- The Windows agent chat port and the shared Apple composer offer the model picker before the first message as soon as the agent lists models. They label it **Model** when the agent has yet to confirm one. Tests live in `AgentChatView.test.tsx` and `AgentChatControlsTests.swift`.

Summary: run `node scripts/check-parity-matrix.mjs` for live counts (kept out of this file so parallel leaves don't conflict).

The Windows pane create dialog offers **Browser** beside **Files** for local and remote projects, and their empty panes offer **Open Browser**. The browser runs on the project’s daemon, including local Windows daemons.

## Source files

| Swift file | Lines | Windows location | Leaf | Status | Exclusion reason |
|---|---|---|---|---|---|
| `AppCommands.swift` | 404 | `ui/src/views/shell/appCommands.ts`, `ui/src/views/shell/MenuBar.tsx` (in-app menu bar in the title bar) | WIN-7.1 | ported | — |
| `Models/DeviceCatalog.swift` | 167 | `ui/src/state/deviceCatalog.ts`, `ui/src/model/piChatDomain.ts` (`hostClass`, the shared address rule) (LANP-15; no paired-computer kind: that is the iPad's) | WIN-9.5 | ported | — |
| `Services/ConversationEventCoalescer.swift` | 83 | — | — | excluded | macOS main-actor throttle for the conversation subscription stream (chat-lag Fix 1). Windows has no subscription transport: it polls `conversation_poll`, whose replies are already batches. |
| `apps/shared/AgentChat/AgentChatApprovalCards.swift` | 750 | `ui/src/views/chat/AgentChatApprovals.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatApprovalModel.swift` | 492 | `ui/src/views/chat/AgentChatApprovals.tsx`, `ui/src/model/conversation.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatComposerBox.swift` | 426 | `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatComposerModel.swift` | 277 | `ui/src/model/agentChatComposer.ts`, `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatHeaderBar.swift` | 311 | `ui/src/views/chat/AgentChatHeader.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatHeaderModel.swift` | 225 | `ui/src/model/agentChatSession.ts`, `ui/src/views/chat/AgentChatHeader.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatReviewModel.swift` | 339 | `ui/src/model/agentChatReview.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatReviewViews.swift` | 278 | `ui/src/views/chat/AgentChatReview.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatScreen.swift` | 182 | `ui/src/views/chat/AgentChatView.tsx`, `ui/src/views/chat/AgentChatPlan.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatSessionViews.swift` | 732 | `ui/src/views/chat/AgentChatMore.tsx`, `ui/src/views/chat/AgentChatHeader.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTheme.swift` | 144 | `ui/src/theme/tokens.css`, `ui/src/views/chat/agentChat.css` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTranscriptModel.swift` | 720 | `ui/src/model/agentChatTranscript.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTranscriptViews.swift` | 1493 | `ui/src/views/chat/AgentChatTranscript.tsx`, `ui/src/views/chat/AgentChatCards.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatVirtualTranscript.swift` | 640 | — | — | excluded | macOS AppKit `NSTableView` viewport virtualization (feature-flagged under `PU_VIRTUAL_TRANSCRIPT` / `PP_virtualTranscript`); Windows uses React DOM rendering for `AgentChatTranscript.tsx`. |
| `apps/shared/AgentChat/AgentChatView.swift` | 111 | `ui/src/views/chat/AgentChatView.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentConversationControls.swift` | 164 | `ui/src/state/agentConversation.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatComposerInput.swift` | 113 | `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatComposerTextView.swift` | 617 | `ui/src/views/chat/AgentChatComposer.tsx`, `ui/src/views/chat/AgentChatApprovals.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatFuzzyMatch.swift` | 59 | `ui/src/model/agentChatComposer.ts`, `ui/src/views/palette/paletteFilter.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatImagePicker.swift` | 97 | `ui/src/services/attachmentImport.ts`, `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatRegexHighlighter.swift` | 220 | `ui/src/views/chat/ChatMarkdown.tsx`, `ui/src/services/codeHighlight.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentControl/AgentControlDomain.swift` | 1264 | — | — | excluded | Phone and tablet agent control over the bridge v1 wire (LANP or `pu-device/1`), one model for iPhone and iPad; Windows drives agents through its own daemon client. |
| `apps/shared/AgentControl/AgentControlModel.swift` | 1040 | — | — | excluded | Phone and tablet agent control over the bridge v1 wire (LANP or `pu-device/1`), one model for iPhone and iPad; Windows drives agents through its own daemon client. |
| `apps/shared/AgentControl/AgentControlView+iOS.swift` | 392 | — | — | excluded | `+iOS` file: the agent terminal screen the iPhone and iPad share. Windows has its own terminal pane. |
| `apps/shared/AgentControl/AgentTerminalView+iOS.swift` | 302 | — | — | excluded | `+iOS` file: the SwiftTerm terminal on UIKit for the shared agent screen. Windows has its own terminal pane. |
| `apps/shared/AgentControl/BridgeWire.swift` | 51 | `ui/src/model/piChatDomain.ts` | WIN-9.4 | ported | The bridge v1 JSON value and envelope, shared by the iPhone, iPad and macOS (was `PiJSONValue`/`PiWireEnvelope` in `Models/PiChatDomain.swift`). |
| `apps/shared/AgentControl/MeshAgentControl.swift` | 65 | — | — | excluded | The phone's and tablet's mesh (`DeviceMesh`): a `pu-device/1` session driving the shared agent model. Windows is a computer in the mesh, not a device (C45). |
| `apps/shared/AgentControl/PhoneConversation.swift` | 640 | — | — | excluded | Phone and tablet agent control over the bridge v1 wire (LANP or `pu-device/1`), one model for iPhone and iPad; Windows drives agents through its own daemon client. |
| `apps/shared/Browser/BrowserCanvas+iOS.swift` | 268 | — | — | excluded | `+iOS` file (iPad and iPhone touch and UIKit input). |
| `apps/shared/Browser/BrowserInput.swift` | 89 | `ui/src/model/browser.ts`, `ui/src/protocol/generated/` | WIN-5.2 | ported | Browser tab info and input events, moved from `Services/DaemonProtocol+Browser.swift`. |
| `apps/shared/ChatMarkdown/ChatBubble.swift` | 120 | `ui/src/views/chat/pointGuardParts.tsx`, `ui/src/views/chat/AgentChatTranscript.tsx` | WIN-9.6 | ported | — |
| `apps/shared/ChatMarkdown/ChatMarkdown.swift` | 336 | `ui/src/model/chatMarkdown.ts` | WIN-9.6 | ported | — |
| `apps/shared/ChatMarkdown/ChatMarkdownView.swift` | 280 | `ui/src/views/chat/ChatMarkdown.tsx` | WIN-9.6 | ported | — |
| `apps/shared/ChatMarkdown/DesktopChatPreview.swift` | 79 | — | — | excluded | Apple-only standalone SwiftUI/AppKit preview harness. |
| `apps/shared/ChatMarkdown/PhonePreview.swift` | 73 | — | — | excluded | Apple-only standalone SwiftUI/AppKit preview harness. |
| `apps/shared/ChatMarkdown/RenderPreview.swift` | 53 | — | — | excluded | Apple-only standalone SwiftUI/AppKit preview harness. |
| `apps/shared/Notifications/NotificationService.swift` | 43 | — | — | excluded | iOS Notification Service Extension entry point. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/PushDevice.swift` | 143 | — | — | excluded | Push registration, settings and relay client. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/PushKeys.swift` | 52 | — | — | excluded | Preview key in the Apple Keychain. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/PushPayload.swift` | 88 | — | — | excluded | Opening sealed `pp1` push previews with CryptoKit. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/checks/PushChecks.swift` | 43 | — | — | excluded | Standalone CI check for the Apple push sources (`check-push.sh`). |
| `ContentView.swift` | 364 | `ui/src/views/shell/ContentView.tsx`, `ui/src/views/shell/bootstrap.ts`, `ui/src/views/shell/sidebarWidth.ts` | WIN-7.1 | ported | — |
| `Models/AgentSignalPendingTaps.swift` | 21 | `ui/src/model/agentSignalPendingTaps.ts` | WIN-7.7 | ported | — |
| `Models/AgentSignalPolicy.swift` | 59 | `ui/src/model/agentSignalPolicy.ts` | WIN-7.7 | ported | — |
| `Models/AgentSignalRouting.swift` | 59 | `ui/src/model/agentSignalRouting.ts` | WIN-7.7 | ported | — |
| `Models/AgentSignalSnapshot.swift` | 85 | `ui/src/model/agentSignalSnapshot.ts` (`AgentModel.signalPresentation` is `agentSignalPresentation` in `ui/src/model/workspaceModel.ts`) | WIN-7.7 | ported | — |
| `Models/AgentStatus.swift` | 48 | `ui/src/model/agentStatus.ts` | WIN-6.0 | ported | — |
| `Models/AgentVariant.swift` | 73 | `ui/src/model/agentVariant.ts` | WIN-6.6 | ported | — |
| `Models/AgentsHubModels.swift` | 160 | `ui/src/model/agentsHubModels.ts` | WIN-8.7 | ported | — |
| `Models/ChannelModel.swift` | 58 | `ui/src/model/channelModel.ts` (wire types are the generated protocol types) | WIN-8.10 | ported | — |
| `Models/ChatMessage.swift` | 56 | `ui/src/model/content.ts` | WIN-8.16 | ported | — |
| `Models/CommandPaletteItem.swift` | 180 | `ui/src/model/commandPalette.ts` | WIN-6.6 | ported | — |
| `Models/ContentBlockSplitter.swift` | 81 | `ui/src/model/content.ts` | WIN-8.16 | ported | — |
| `Models/Conversation.swift` | 47 | `src-tauri/src/conversations/model.rs` | WIN-8.12 | ported | — |
| `Models/DiffModel.swift` | 180 | `ui/src/model/diff.ts` (review data types are `ui/src/services/git.ts`, decoded in Rust by WIN-8.1) | WIN-6.0 | ported | — |
| `Models/EditorTab.swift` | 142 | `ui/src/model/editorTab.ts` (`EditorTab`, `editorLanguageIcon`), `ui/src/model/editorLanguage.ts` (`detect`) | WIN-8.5 | ported | — |
| `Models/FileNode.swift` | 38 | `ui/src/model/fileNode.ts` (immutable nodes, rebuilt each refresh; path helpers) | WIN-8.4 | ported | — |
| `Models/KeyBinding+iOS.swift` | 128 | — | — | excluded | `+iOS` file (iPad build only) |
| `Models/KeyBinding.swift` | 449 | `ui/src/model/keyBinding.ts` | WIN-6.7 | ported | — |
| `Models/CheckoutDivergence.swift` | 82 | `ui/src/model/checkoutDivergence.ts` (`upstream` on `ProjectIdentity`, read by `identityFromWire` in `ui/src/model/projectGroup.ts`; the shared-branch flag in `projectGroupNode` and the note, tooltip and label in `presentProject`, `ui/src/model/sidebarOutline.ts`) | WIN-6.5 | ported | MESH-DIVERGE (C16). The generated `UpstreamStatus` is read leniently (`upstreamFromWire`). |
| `Models/LocationPicker.swift` | 202 | `ui/src/model/locationPicker.ts` (the C6 flags and `worktree_fetch_failed` shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; the per-project default from the hub-side settings in `ui/src/model/projectSettings.ts`; the picker, fetch-first create and failure in `AppState.beginNewWorktree`, `showWorktreeFetchFailure` and `ProjectState.createWorktreeFetchFirst`) | WIN-6.5 | ported | MESH-PROJ.5. The C6 wire fields are hand-written until the daemon lane generates them (protocol 24). |
| `Models/Machine.swift` | 278 | `ui/src/model/machine.ts` (validation, ssh config aliases, destinations; the registry file and its lock are pu-core's, through `src-tauri/src/daemon/machine.rs`) | WIN-8.14 | ported | — |
| `Models/MachineCheckoutSnapshot.swift` | 163 | `ui/src/state/machineCheckoutSnapshotStore.ts` (seeded and saved by `ui/src/state/machineState.ts`) | WIN-6.5 | ported | MESH-TREE.1 (#449 ruling): each computer's last report seeds greyed rows at launch. Windows keeps it in localStorage (`purepoint.machineCheckouts`) rather than UserDefaults, and a seeded worktree reads `active` (the wire has no neutral status). |
| `Models/ManifestModel.swift` | 100 | `ui/src/protocol/generated/` (replaced by generated types; Swift's lenient decoding in `ui/src/services/daemonConnection.ts`) | WIN-6.0 | ported | — |
| `Models/MeshDeviceCatalog.swift` | 220 | `ui/src/model/meshDeviceCatalog.ts` | WIN-9.5 | ported | MESH-APP (C44): the deviceCatalog's mesh rows, pure until `SubscribeMesh` lands; the shared `docs/reference/fixtures/mesh-devices` table |
| `Models/MeshDeviceJoin.swift` | 127 | `ui/src/model/meshDeviceJoin.ts` | WIN-9.5 | ported | MESH-APP (C46, rulings 28 and 31): the invite, the pending joins from `SubscribeMesh`, the fingerprint and the words; the shared `docs/reference/fixtures/mesh-device-join` table |
| `Models/MeshDeviceText.swift` | 95 | `ui/src/model/meshDeviceText.ts` | WIN-9.5 | ported | MESH-APP (C44): Settings › Devices' words for a mesh row, the same strings |
| `Models/MeshAddressRule+Desktop.swift` | 5 | — | — | excluded | A typealias of `PiConnectionAddress` (ported as `ui/src/model/piChatDomain.ts`) so the shared mesh models compile on macOS and iPad; the iPhone aliases its own `ConnectionAddress`. |
| `Models/MeshDeviceKeys.swift` | 71 | — | — | excluded | The device's key arrangement (C45, ruling 20): outcome A or B2 and B2's `device_proof` line (ruling 34). Windows is a computer and never holds a `d-` device key (C45/C46). |
| `Models/MeshDeviceWire.swift` | 268 | — | — | excluded | The phone's side of pu-device/1 above TLS (C45): the computer checked against the pinned root and cached policy, the v1 WebSocket upgrade and frames, `device_hello`. Windows is a computer; it serves device sessions in the daemon and bridge, never dials them. |
| `Models/MeshMembership.swift` | 180 | — | — | excluded | What an enrolled phone or tablet keeps of its mesh (C45, C46): the approval, the invite's routes, the roster's computers and the key mode read from its certificate. Windows is a computer and never joins as a `d-` device (C45/C46). |
| `Models/MeshEnrollment.swift` | 504 | — | — | excluded | The phone's side of pu-enroll/1 (C46): its device key, signed join request and the checks on the computer's certificate and the approved bundle. Windows is a computer and never enrols as a `d-` device (C45/C46). |
| `Models/MeshErrors.swift` | 159 | `ui/src/model/meshErrors.ts` | WIN-9.5 | ported | MESH-APP (C43): the shared `docs/reference/fixtures/mesh-errors` table |
| `Models/MeshGrants.swift` | 311 | `ui/src/model/meshGrants.ts`, `ui/src/services/meshStream.ts` (effective grants per mesh computer, admin requests), `ui/src/views/settings/MeshMemberAdmin.tsx` | WIN-9.5 | ported | MESH-APP (C42–C44, rulings 16–17): presets, greying, grant and ungrant requests, Grant… on a refusal; the shared `docs/reference/fixtures/mesh-grants` table |
| `Models/MeshInvite.swift` | 265 | — | — | excluded | The device's invite parser (C46, `docs/reference/fixtures/mesh-invite`). Windows is a computer and never enrols as a `d-` device (C45/C46); the computer mints invites in pu-core. |
| `Models/MeshMachines.swift` | 243 | `ui/src/model/meshMachines.ts`, `src-tauri/src/daemon/mesh.rs` (the virtual socket path, the probe) | WIN-9.5 | ported | MESH-APP (C41): roster computers as machines; macOS keys them by a UUID derived from the member ID, Windows by the member ID itself; R14 merge by `Health.machine_id` |
| `Models/MeshModels.swift` | 203 | `ui/src/model/machineAddress.ts` | WIN-9.5 | ported | MESH-APP (C43 Labels, C28): the `<machine>:<id>` grammar, resolution order and roster-name rule over `docs/reference/fixtures/machine-address`. `MeshMemberID` (a device deriving its `d-` ID) is device-only. |
| `Models/PRModel.swift` | 33 | `ui/src/model/pr.ts` (`PullRequestInfo` from `ui/src/services/git.ts`) | WIN-6.0 | ported | — |
| `Models/PiChatDomain.swift` | 405 | `ui/src/model/piChatDomain.ts`, `ui/src/services/pointGuardChat.ts` (recovery store, coalesced writer) | WIN-9.4 | ported | — |
| `Models/PointGuardPlays.swift` | 219 | `ui/src/model/pointGuardPlays.ts` | WIN-8.13 | ported | — |
| `Models/PointGuardRuntime.swift` | 96 | `src-tauri/src/pointguard/runtime.rs` (manifest, descriptor, private files, startup failure and working folder checks live in the backend, WIN-9.3) | WIN-8.13 | ported | — |
| `Models/OpenAtComputerModel.swift` | 218 | `ui/src/model/openAtComputer.ts` (the C5 request and reply shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; the computers offered, the clone, the refresh and the pinned selection in `AppState.openAtTargets`, `suggestCloneDir`, `cloneProject` and `cancelClone`) | WIN-6.5 | ported | MESH-PROJ.4. The C5 wire types are hand-written until the daemon lane generates them (protocol 24); the clone's frames come through the backend's streamed request (`backendStreamRequester`, the default `cloneStreams`); placement requests go only to a daemon at `PROJECT_PLACEMENT_PROTOCOL` (24) or later. |
| `Models/PublishProjectModel.swift` | 107 | `ui/src/model/publishProject.ts` (the C4 request and result shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; sent and applied by `AppState.publishProject`, which carries the project's order, closed row and selection from its `l-` ID to its `p-` ID) | WIN-6.5 | ported | MESH-PROJ.3. The C4 wire types are hand-written until the daemon lane generates them (protocol 24). |
| `Models/ProjectGroup.swift` | 397 | `ui/src/model/projectGroup.ts` (identity decoding, locations, the location filter, grouping, order and the expansion migration; the order is the hub-side one, sent by `ui/src/state/appState.ts` (MESH-PROJ.6), the filter by `ui/src/state/sidebarLocationFilterStore.ts`) | WIN-6.5 | ported | MESH-PROJ.2, MESH-TREE.1, MESH-TREE.2. The Windows app has one main window, so the location filter is stored once rather than per window. |
| `Models/ProjectKey.swift` | 159 | `ui/src/model/projectKey.ts` | WIN-6.5 | ported | — |
| `Models/ProjectOrder.swift` | 67 | `ui/src/model/projectOrder.ts` | WIN-6.5 | ported | — |
| `Models/ProjectSettings.swift` | 106 | `ui/src/model/projectSettings.ts` (followed by `MeshFollower` in `ui/src/services/meshStream.ts`, sent by `ui/src/state/appState.ts`) | WIN-6.5 | ported | MESH-PROJ.6: the hub-side project order and last locations, from `SubscribeMesh`. |
| `Models/ScheduleEvent.swift` | 231 | `ui/src/model/scheduleEvent.ts` (local calendar math in `ui/src/model/scheduleCalendar.ts`) | WIN-8.8 | ported | — |
| `Models/SidebarItem.swift` | 136 | `ui/src/model/sidebarItem.ts` | WIN-6.5 | ported | — |
| `Models/StreamEvent.swift` | 122 | `src-tauri/src/conversations/stream_event.rs` | WIN-8.12 | ported | — |
| `Models/TriggerItem.swift` | 59 | `ui/src/model/triggerItem.ts` | WIN-8.9 | ported | — |
| `Models/Workspace.swift` | 594 | `ui/src/model/workspace.ts`, `ui/src/model/paneSplit.ts` (the tree operations it uses) | WIN-6.1 | ported | — |
| `Models/WorkspaceModel.swift` | 73 | `ui/src/model/workspaceModel.ts` | WIN-6.1 | ported | — |
| `PerfFixture.swift` | 294 | — | — | excluded | Debug-only macOS perf UI-test fixture (PERF-MEASURE-2); Windows has its own perf marks and test fixtures. |
| `Platform/AppActivity+iOS.swift` | 97 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/AppKitShims+iOS.swift` | 81 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/AppLifecycleHooks.swift` | 27 | `ui/src/services/appLifecycle.ts` (Open Project defaults to the folder picker, `ui/src/services/dialog.ts`; reveal and open-in-default-app are `ui/src/services/opener.ts`; `scenePhaseChanged` and `presentPalette` are iPad-only) | WIN-8.15 | ported | — |
| `Platform/HSplitView+iOS.swift` | 25 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/LocalFilePresenter+iOS.swift` | 113 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/MacControlStyles+iOS.swift` | 299 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/MacTextStyles+iOS.swift` | 22 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/NSApplication+iOS.swift` | 39 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/PlatformTypes.swift` | 28 | `ui/src/model/platformTypes.ts` | WIN-6.0 | ported | — |
| `PurePointiPadApp.swift` | 67 | — | — | excluded | Whole-file `#if os(iOS)` (iPad app entry point) |
| `Services/AgentSignalNotifications.swift` | 173 | `ui/src/services/agentSignalNotifications.ts` (AppState glue in `ui/src/state/appState.ts`), `src-tauri/src/taskbar.rs` (taskbar overlay badge); toasts through `tauri-plugin-notification`, routed when the window next gains focus (the plugin delivers no toast click on Windows desktop) | WIN-7.7 | ported | — |
| `Services/AttachmentUpload.swift` | 102 | `ui/src/services/attachmentUpload.ts` (Command-only paste is Ctrl-only) | WIN-9.7 | ported | — |
| `Services/BundleFingerprint.swift` | 324 | — | — | excluded | PERF-LAUNCH-4: macOS-only perf cache that skips the code-signature check of an already verified installed bundle; the Windows seal (WIN-9.3) has no Authenticode check to skip |
| `Services/BundleSeal.swift` | 52 | `src-tauri/src/pointguard/seal.rs` (SHA-256 manifest seal; Authenticode not provisioned) | WIN-9.3 | ported | — |
| `Services/CLIInstaller.swift` | 215 | `src-tauri/src/installer/cli.rs`, `src-tauri/src/installer/user_path.rs`, `src-tauri/src/installer/mod.rs`, `ui/src/services/installer.ts` | WIN-10.1 | ported | — |
| `Services/ChatSyntaxHighlighting.swift` | 50 | — | — | excluded | CHAT-3.1: injects tree-sitter into the shared chat code view (`apps/shared/AgentChat`); Windows chat code is highlighted in its own port (CHAT epic, not a WIN leaf) |
| `Services/CheckForUpdatesViewModel.swift` | 25 | `src-tauri/src/updater.rs` (tauri-plugin-updater; Point Guard and the daemon stop before the installer runs), `ui/src/services/updater.ts`, `ui/src/state/updaterStore.ts`, `ui/src/views/shell/UpdateDialog.tsx` (Sparkle's update window as an in-app dialog, and the About status) | WIN-10.3 | ported | — |
| `Services/ClaudeConversationIndex.swift` | 497 | `src-tauri/src/conversations/claude.rs`, `src-tauri/src/conversations/util.rs`, `ui/src/services/conversations.ts` | WIN-8.12 | ported | — |
| `Services/ClaudeProcess.swift` | 175 | — | — | excluded | DEC-11: legacy chat; nothing constructs it (its only caller, `State/ChatState.swift`, was deleted in CHAT-3.1, which moved `ClaudeProcessProvider` here) and only `ClaudeProcessTests` uses it |
| `Services/CodexConversationIndex.swift` | 160 | `src-tauri/src/conversations/codex.rs` | WIN-8.12 | ported | — |
| `Services/DaemonAttachSession.swift` | 354 | `src-tauri/src/attach/session.rs`, `src-tauri/src/attach/mod.rs`, `ui/src/services/attach.ts` | WIN-5.4 | ported | — |
| `Services/DaemonClient.swift` | 138 | `src-tauri/src/daemon/client.rs`, `src-tauri/src/daemon/relay.rs`, `ui/src/services/daemon.ts` | WIN-5.3 | ported | — |
| `Services/DaemonCompatibility.swift` | 154 | `src-tauri/src/daemon/compatibility.rs`, `src-tauri/src/daemon/lifecycle.rs` | WIN-5.3 | ported | — |
| `Services/DaemonConnection.swift` | 80 | `ui/src/services/daemonConnection.ts` | WIN-6.0 | ported | — |
| `Services/DaemonConversationSubscription.swift` | 85 | `ui/src/state/agentConversation.ts` | WIN-8.16 | ported | Windows polls revisions with bounded reads and resyncs after a gap. |
| `Services/DaemonWorkspaceSubscription.swift` | 138 | `src-tauri/src/subscriptions/workspace.rs`, `ui/src/state/appState.ts` (`handleWorkspaceEvent`), `ui/src/state/workspaceRegistry.ts` (`applyWorkspaceCommand`) | WIN-6.4 | ported | WIN-5.5 ported the stream (`workspace.rs`: same backoff, 20 retries; `workspace-event {projectRoot, requestId, caller, workspace, command}`); answers go back on the same connection through `subscriptions_answer_workspace`. WIN-6.4: `AppState.handleWorkspaceEvent` applies each event to the registry for the project it names and sends the answer, as the Swift subscription does. Every command, the placement rule and the split guard are tested in `ui/src/state/workspaceCommands.test.ts`. |
| `Services/DaemonLifecycle.swift` | 285 | `src-tauri/src/daemon/lifecycle.rs` | WIN-5.3 | ported | — |
| `Services/DaemonProjectsSubscription.swift` | 69 | `src-tauri/src/subscriptions/projects.rs`, `ui/src/services/subscriptions.ts` | WIN-5.5 | ported | 0.5 s doubling to 10 s, never gives up; `projects-changed {projects}`; `subscriptions_start_projects` ensures the daemon first (`followLocalProjects`) |
| `Services/MeshDeviceSession.swift` | 410 | — | — | excluded | The phone's pu-device/1 dialer over Network.framework (C45, C47 route race) and its Secure Enclave keychain. Windows is a computer and never dials as a `d-` device (C45/C46). |
| `Services/MeshDeviceChannel.swift` | 175 | — | — | excluded | Requests, receipts and events over the phone's open pu-device/1 session (C45, #585's device bridge). Windows is a computer; it serves device sessions, never dials them. |
| `Services/MeshDeviceConnection.swift` | 147 | — | — | excluded | The phone's and tablet's one pu-device/1 session at a time: open, state, newer-policy notice, background close. Windows never dials as a `d-` device (C45/C46). |
| `Services/MeshEnrollClient.swift` | 476 | — | — | excluded | The phone's pu-enroll/1 client over Network.framework (C46, C47 route race). Windows is a computer and never enrols as a `d-` device (C45/C46). |
| `Services/MeshMembershipModel.swift` | 210 | — | — | excluded | The phone's and tablet's join (scan, pending with fingerprint, resume, leave) and session opening (C46, rulings 20 and 28). Windows is a computer and never enrols as a `d-` device (C45/C46). |
| `Services/MeshSubscription.swift` | 65 | `src-tauri/src/subscriptions/mesh.rs`, `ui/src/services/meshStream.ts` | WIN-9.5 | ported | MESH-APP (C44): raw `MeshFrame` lines, `mesh-changed`; followed for the app's lifetime (R18: one stream, no polling) |
| `Services/DaemonProtocol+Browser.swift` | 189 | `ui/src/protocol/generated/` | WIN-5.2 | ported | Browser operations and events use generated protocol types. |
| `Services/DaemonProtocol+Workspace.swift` | 243 | `ui/src/protocol/generated/` | WIN-5.2 | ported | Workspace commands, answers and snapshots use generated protocol types. |
| `Services/DaemonProtocol.swift` | 1438 | `ui/src/protocol/generated/` (from pu-core via ts-rs; drift-checked in CI) | WIN-5.2 | ported | — |
| `Services/DaemonStatusSubscription.swift` | 143 | `src-tauri/src/subscriptions/status.rs`, `ui/src/services/subscriptions.ts` | WIN-5.5 | ported | Per project root; 0.5 s doubling to 5 s, `BUSY` retried, `subscription-state` `daemon_lost` on a dropped stream or the 4th failure; `status-event` carries the raw payload (AgentModel mapping goes with WIN-6.0); no iOS foreground handling |
| `Services/DaemonTransport.swift` | 197 | `src-tauri/src/daemon/client.rs` (replaces the Swift transport), `ui/src/services/daemonConnection.ts` (`DaemonTransport` seam, `DaemonRequester` per endpoint) | WIN-6.0 | ported | — |
| `Services/DaemonWorkspaceService.swift` | 73 | `ui/src/services/workspaceService.ts` | WIN-6.0 | ported | — |
| `Services/FileIOService.swift` | 175 | `ui/src/services/fileHost.ts` (reads, binary detection, conditional writes; local and daemon), `src-tauri/src/files/text.rs` (`fs_read_document`) (remote Open Local Copy not ported) | WIN-8.5 | ported | — |
| `Services/FileIndex.swift` | 52 | `src-tauri/src/files/index.rs`, `ui/src/services/fileIndex.ts` | WIN-6.6 | ported | — |
| `Services/FileTreeWatcher.swift` | 96 | `src-tauri/src/watchers/file_tree.rs` | WIN-5.6 | ported | One recursive `notify` watch per root (not one source per expanded dir), skipping `FileTreeState` hidden names; `file-tree-changed {root, paths}` via `ui/src/services/watchers.ts` |
| `Services/GitService.swift` | 891 | `src-tauri/src/git/{service,review,pr,patch,runner,model,commands}.rs`, `ui/src/services/git.ts` | WIN-8.1 | ported | — |
| `Services/HotkeyMonitor+iOS.swift` | 136 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/HotkeyMonitor.swift` | 49 | `ui/src/services/hotkeys.ts` (one window `keydown` handler runs every action, menu commands included; bubble phase, so a control that handled a key keeps it; WebView2 browser keys and zoom off in every build, `src-tauri/src/webview.rs`) | WIN-7.6 | ported | — |
| `Services/LaunchSnapshot.swift` | 185 | — | — | excluded | PERF-LAUNCH-1: macOS-only launch perf path that draws the last session from the local daemon's files before it answers; Windows has its own startup perf work |
| `Services/MachineConnection+iOS.swift` | 380 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/MachineConnection.swift` | 650 | `src-tauri/src/daemon/machine.rs` (relayed `health` probe, exit 69/127/9009/255 verdicts, Start daemon), `src-tauri/src/daemon/relay.rs` (argv), `ui/src/services/machines.ts` (`MachineConnection` supervision; no forward, `forward.lock` or pid file, WINAPP-013) | WIN-8.14 | ported | — |
| `Services/MachineConnectivity.swift` | 63 | `src-tauri/src/daemon/gate.rs`, `src-tauri/src/subscriptions/status.rs` | WIN-8.14 | ported | — |
| `Services/MachineNetworkWatcher.swift` | 86 | `ui/src/services/networkMonitor.ts`, `ui/src/services/machines.ts` | WIN-8.14 | ported | — |
| `Services/MachineRegistryWatcher.swift` | 146 | `src-tauri/src/watchers/machine_registry.rs` | WIN-5.6 | ported | Watches the parent dir by name (no re-open after rename), 1 s retry while absent; `machines-changed` |
| `Services/ManifestWatcher.swift` | 116 | `src-tauri/src/watchers/manifest.rs` | WIN-5.6 | ported | Watches `.pu` by name, 50 ms debounce, one event per rename burst; `manifest-changed {projectRoot}`; WIN-3.13 release in `watchers/mod.rs` |
| `Services/MarkdownHTMLRenderer.swift` | 245 | `ui/src/services/markdownHtml.ts` (page adds a no-script CSP) | WIN-8.6 | ported | — |
| `Services/NSView+Constraints+iOS.swift` | 18 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/NSView+Constraints.swift` | 18 | `ui/src/views/shell/layout.css` (CSS layout replaces Auto Layout pinning) | WIN-7.1 | ported | — |
| `Services/OpenCodeConversationIndex.swift` | 116 | `src-tauri/src/conversations/opencode.rs` | WIN-8.12 | ported | — |
| `Services/PiAttachmentImport.swift` | 72 | `ui/src/services/attachmentImport.ts` (canvas JPEG pipeline; PDFs refused, no PDFKit text extraction) | WIN-9.7 | ported | — |
| `Services/PiPairingSecret.swift` | 41 | `src-tauri/src/secrets/pairing.rs` (Credential Manager via `keyring`), `ui/src/services/pairingSecret.ts` | WIN-9.7 | ported | — |
| `Services/PointGuardApplicationDelegate.swift` | 51 | `src-tauri/src/pointguard/lifecycle.rs` (main window `CloseRequested`) | WIN-9.3 | ported | — |
| `Services/PointGuardPhoneNetwork.swift` | 56 | `src-tauri/src/pointguard/phone_network.rs` (the setting in the app data directory, this PC's DNS host name), `src-tauri/src/pointguard/service.rs` (`bridge_environment`), `ui/src/state/pointGuardService.ts` (`setAllowsLAN`, `lanNeedsRestart`, `phoneReachabilityMessage`) (LANP-7, LANP-15) | WIN-9.3 | ported | — |
| `Services/PointGuardTailnet.swift` | 81 | `src-tauri/src/pointguard/tailnet.rs` | WIN-9.3 | ported | — |
| `Services/ProjectHost.swift` | 719 | `src-tauri/src/git/host.rs` (`GitExec` daemon client wired by WIN-5.3; directory watchers live with `watchers/` and `subscriptions/`) | WIN-8.1 | ported | — |
| `Services/PushRegistrar+iOS.swift` | 146 | — | — | excluded | `+iOS` file (iPad push registration, PUSH-4.1) |
| `Services/SSH/CitadelSSH.swift` | 257 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/SSH/DebugLaunchArguments+iOS.swift` | 214 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/SSH/HostKeyPinStore.swift` | 142 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/SSH/SSHExecTransport.swift` | 289 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/SSH/SSHFailureCause.swift` | 109 | `crates/pu-core/src/ssh_failure.rs`, `src-tauri/src/daemon/machine.rs`, `ui/src/model/machineConnectionPolicy.ts` | WIN-8.14 | ported | Windows calls the common classifier. |
| `Services/SSH/SSHIdentityStore.swift` | 148 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/SSH/SSHKeyFormat.swift` | 265 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/SSH/SSHMachineSession.swift` | 365 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/SSH/SSHMachineSupport.swift` | 35 | — | — | excluded | Whole-file `#if os(iOS)`; Citadel SSH, replaced by system `ssh.exe` (DEC-5, DEC-11) |
| `Services/ShellUtilities.swift` | 15 | `ui/src/model/shellEscape.ts`, `src-tauri/src/conversations/util.rs` (`parse_json_line`) | WIN-6.0 | ported | — |
| `Services/SSH/SSHReconnectBackoff.swift` | 53 | `ui/src/model/machineConnectionPolicy.ts` | WIN-8.14 | ported | — |
| `Services/SyntaxHighlightManager.swift` | 513 | `ui/src/services/syntaxHighlight.ts` (CodeMirror grammars from `codeHighlight.ts` for every tree-sitter language, plus C and Java) | WIN-8.5 | ported | — |
| `Services/TerminalFeed.swift` | 86 | — | — | excluded | PERF-NAV-2/6: buffers a Mac/iPad SwiftTerm pane's output off the main thread and feeds it once per frame; xterm.js on Windows already batches `write()` into animation frames and draws hidden terminals lazily |
| `Services/TranscriptParser.swift` | 222 | `src-tauri/src/conversations/transcript.rs` | WIN-8.12 | ported | — |
| `Services/UnixSocketTransport.swift` | 204 | `src-tauri/src/daemon/client.rs` (pu-transport named pipe) | WIN-6.0 | ported | — |
| `Services/WorkspaceService.swift` | 13 | `ui/src/services/workspaceService.ts` | WIN-6.0 | ported | — |
| `Services/WorktreeWatcher.swift` | 69 | `src-tauri/src/watchers/worktree.rs` | WIN-5.6 | ported | Same metadata paths (`.git`, HEAD, index, packed-refs, refs), 500 ms debounce; `worktrees-changed {worktreePath}` |
| `State/AddMachineFlow+iOS.swift` | 313 | — | — | excluded | `+iOS` file (iPad build only) |
| `State/AgentConfigState.swift` | 243 | `ui/src/state/agentConfigState.ts` (added agents are the store's `addedAgents`, not a static) | WIN-8.7 | ported | — |
| `State/AgentIndex.swift` | 51 | — | — | excluded | SwiftUI Observation granularity for panes (PERF-NAV-1); the Windows UI has its own state store and render scoping |
| `State/AgentConversation+Composer.swift` | 57 | `ui/src/views/chat/AgentChatComposer.tsx`, `ui/src/views/chat/AgentChatView.tsx` | WIN-8.16 | ported | — |
| `State/AgentConversation.swift` | 227 | `ui/src/state/agentConversation.ts`, `ui/src/model/agentChatSession.ts` | WIN-8.16 | ported | — |
| `State/AgentsHubState.swift` | 270 | `ui/src/state/agentsHubState.ts` | WIN-8.7 | ported | — |
| `State/AppState+LibraryScope+iOS.swift` | 123 | — | — | excluded | `+iOS` file (iPad build only) |
| `State/AppState+Mesh.swift` | 89 | `ui/src/services/meshStream.ts` (`MeshFollower`), `ui/src/state/machineState.ts` (`TauriMachineDirectory`) | WIN-9.5 | ported | MESH-APP (C41, C44): the roster read at start, on each snapshot and on an event for an unlisted member; mesh computers merged into the machines list |
| `State/AppState+PointGuardPlays.swift` | 20 | `ui/src/state/appStatePointGuardPlays.ts`, `ui/src/state/pointGuardSession.ts` (the app's chat, service and playbook) | WIN-8.13 | ported | — |
| `State/AppState.swift` | 1617 | `ui/src/state/appState.ts` | WIN-6.0 | ported | — |
| `State/BrowserSession.swift` | 460 | `ui/src/state/browserSession.ts`, `src-tauri/src/browser/session.rs` | WIN-7.4 | ported | Reconnection and stream ownership apply to the existing Windows remote browser client. |
| `State/ChannelState.swift` | 298 | `ui/src/state/channelState.ts` | WIN-8.10 | ported | — |
| `State/CommandPaletteOpenCoordinator.swift` | 18 | `ui/src/state/commandPaletteOpenCoordinator.ts` | WIN-6.6 | ported | — |
| `State/DiffState.swift` | 281 | `ui/src/state/diffState.ts` | WIN-6.0 | ported | — |
| `State/EditorState.swift` | 263 | `ui/src/state/editorState.ts` (every save conditional, local too; `OpenEditors` is the registry's file tab sessions) | WIN-8.5 | ported | — |
| `State/FileTabStore.swift` | 62 | `ui/src/state/workspaceRegistry.ts` | WIN-6.2 | ported | — |
| `State/FileTreeState.swift` | 208 | `ui/src/state/fileTreeState.ts`, `ui/src/services/fileHost.ts` (local: `src-tauri/src/files/tree.rs` `fs_list_dir` with `git check-ignore`; remote: daemon `fs_list`; remote watching is a 5 s poll while active) | WIN-8.4 | ported | — |
| `State/KeyBindingState.swift` | 138 | `ui/src/state/keyBindingStore.ts` | WIN-6.7 | ported | — |
| `State/LRUCache.swift` | 42 | — | — | excluded | macOS-only switch-latency cache (PERF-NAV-3/4). The Windows UI has no per-root Files or review cache yet; a port would be a separate Windows task. |
| `State/MachineConnectionLog.swift` | 76 | `ui/src/model/machineConnectionPolicy.ts`, `ui/src/state/machineState.ts` | WIN-8.14 | ported | — |
| `State/MachineHomeState.swift` | 20 | `ui/src/state/machineHome.ts` | WIN-8.14 | ported | Home discovery and Git project registration |
| `State/MachineState+OpenProject.swift` | 67 | `ui/src/state/machineStateOpenProject.ts` (with `fsBrowseRequest`; the picker is `ui/src/state/remoteFolderBrowser.ts`, `ui/src/views/sidebar/RemoteFolderPicker.tsx`) | WIN-8.14 | ported | — |
| `State/MachineState.swift` | 716 | `ui/src/state/machineState.ts` (`LiveMachineState`, `TauriMachineDirectory`; the project list is polled, not streamed) | WIN-8.14 | ported | — |
| `State/OptimisticAgents.swift` | 208 | — | — | excluded | PERF-AG-1 follow-up: Windows has the same gap, a spawn or kill waits for the daemon before the sidebar shows it. Port to `ui/src/state/optimisticAgents.ts` beside `projectState.ts` (PERF epic, not a WIN leaf) |
| `State/PiChatModel.swift` | 827 | `ui/src/state/piChat.ts`, `src-tauri/src/pointguard/chat.rs` (WebSocket held by the backend), `src-tauri/src/pointguard/recovery.rs` | WIN-9.4 | ported | — |
| `State/PointGuardServiceModel.swift` | 516 | `src-tauri/src/pointguard/service.rs`, `src-tauri/src/pointguard/runtime.rs`, `src-tauri/src/pointguard/admin.rs`, `ui/src/services/pointguard.ts`, `ui/src/state/pointGuardService.ts` | WIN-9.3 | ported | — |
| `State/ProjectState.swift` | 748 | `ui/src/state/projectState.ts`, `ui/src/state/remoteLayoutSaver.ts`, `ui/src/state/cachedWorkspacePersistence.ts`, `ui/src/services/fs.ts`, `src-tauri/src/files/text.rs` | WIN-6.0 | ported | Not yet ported: the optimistic spawn placeholder and kill (PERF-AG-1, `State/OptimisticAgents.swift`) |
| `State/RemoteFolderBrowser.swift` | 240 | `ui/src/state/remoteFolderBrowser.ts` | WIN-8.14 | ported | Shared folder browser |
| `State/ScheduleState.swift` | 282 | `ui/src/state/scheduleState.ts` | WIN-8.8 | ported | — |
| `State/SessionListState.swift` | 164 | `ui/src/state/sessions.ts` | WIN-8.16 | ported | — |
| `State/SettingsState.swift` | 111 | `ui/src/state/settingsState.ts` (appearance, terminal font size and hotkeys through their own stores: `ui/src/theme/themeStore.ts`, `ui/src/views/terminal/terminalFontStore.ts`, `ui/src/state/keyBindingStore.ts`; the palette reads its preferences here) | WIN-8.11 | ported | — |
| `State/SidebarExpansionStore.swift` | 45 | `ui/src/state/sidebarExpansionStore.ts` | WIN-6.5 | ported | — |
| `State/SidebarVisibility.swift` | 38 | `ui/src/state/sidebarVisibilityStore.ts` | WIN-6.5 | ported | — |
| `State/SidebarWidth.swift` | 30 | `ui/src/views/shell/sidebarWidth.ts` | WIN-7.1 | ported | Rail snap, bounds and persisted widths. |
| `State/SpawnTargetResolver.swift` | 31 | `ui/src/state/spawnTargetResolver.ts` | WIN-6.6 | ported | — |
| `State/StreamAccumulator.swift` | 193 | `ui/src/state/sessions.ts` | WIN-8.16 | ported | — |
| `State/TriggersState.swift` | 93 | `ui/src/state/triggersState.ts` (plus `assign_trigger`) | WIN-8.9 | ported | — |
| `State/WorkspaceFilesState.swift` | 139 | `ui/src/state/workspaceFilesState.ts` (Files half: `fileTree`, `expandedFolders`, `expandedPreviews`; inline tree and previews in `ui/src/views/detail/WorkspaceFilesSidebar.tsx`) | WIN-8.4 | ported | — |
| `State/WorkspaceCommandSupport.swift` | 131 | `ui/src/state/workspaceCommands.ts` | WIN-6.4 | ported | Pane regions, reading order, the split guard and the snapshot. |
| `State/WorkspaceFilesCache.swift` | 21 | — | — | excluded | macOS-only switch-latency cache (PERF-NAV-3/4). The Windows UI has no per-root Files or review cache yet; a port would be a separate Windows task. |
| `State/WorkspaceRegistry.swift` | 1029 | `ui/src/state/workspaceRegistry.ts` | WIN-6.2 | ported | — |
| `State/WorktreeReviewCache.swift` | 22 | — | — | excluded | macOS-only switch-latency cache (PERF-NAV-3/4). The Windows UI has no per-root Files or review cache yet; a port would be a separate Windows task. |
| `Theme/EditorTheme.swift` | 49 | `ui/src/theme/tokens.css` (`--pp-editor-*`) | WIN-5.8 | ported | — |
| `Theme/PurePointTheme.swift` | 63 | `ui/src/theme/tokens.css` (metrics, fonts) | WIN-5.8 | ported | — |
| `Theme/TerminalTheme.swift` | 118 | `ui/src/theme/tokens.css` (`--pp-terminal-*`) | WIN-5.8 | ported | — |
| `Theme/Theme.swift` | 114 | `ui/src/theme/tokens.css` (colors) | WIN-5.8 | ported | — |
| `Utilities/AppPerf.swift` | 475 | — | — | excluded | macOS-only perf instrumentation (os_signpost + `~/.pu/perf/macos.jsonl`, PERF-MEASURE-2); Windows has its own perf marks. |
| `Utilities/DateParsing.swift` | 28 | `src-tauri/src/conversations/util.rs` (`parse_timestamp`) | WIN-8.12 | ported | Shared RFC 3339 / ISO 8601 timestamp helper (#58) |
| `Utilities/WorktreeNameNormalizer.swift` | 24 | `ui/src/model/worktreeName.ts` | WIN-6.0 | ported | — |
| `Views/Agents/AgentCreationSheet.swift` | 156 | `ui/src/views/agents/AgentCreationSheet.tsx` | WIN-8.7 | ported | — |
| `Views/Agents/AgentsHubView.swift` | 877 | `ui/src/views/agents/AgentsHubView.tsx`, `ui/src/views/agents/hubComponents.tsx` (rows, cards, sheet), `ui/src/views/agents/agents.css` | WIN-8.7 | ported | — |
| `Views/Agents/PromptCreationSheet.swift` | 125 | `ui/src/views/agents/PromptCreationSheet.tsx` | WIN-8.7 | ported | — |
| `Views/Agents/SwarmCreationSheet.swift` | 144 | `ui/src/views/agents/SwarmCreationSheet.tsx` | WIN-8.7 | ported | — |
| `Views/Browser/BrowserCanvas.swift` | 219 | `ui/src/views/browser/BrowserPaneView.tsx`, `ui/src/model/browser.ts` | WIN-7.4 | ported | — |
| `Views/Browser/BrowserPaneView.swift` | 170 | `ui/src/views/browser/BrowserPaneView.tsx`, `ui/src/views/browser/browser.css` | WIN-7.4 | ported | — |
| `Views/Channel/ChannelComposer+iOS.swift` | 330 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Channel/ChannelComposer.swift` | 93 | `ui/src/views/channel/ChannelComposer.tsx`, `ui/src/model/channelComposer.ts` | WIN-8.10 | ported | — |
| `Views/Channel/ChannelHoverRow.swift` | 40 | `ui/src/views/channel/ChannelHoverRow.tsx` | WIN-8.10 | ported | — |
| `Views/Channel/ChannelReferenceView.swift` | 37 | `ui/src/views/channel/ChannelReferenceView.tsx` | WIN-8.10 | ported | — |
| `Views/Channel/ProjectChannelView.swift` | 268 | `ui/src/views/channel/ProjectChannelView.tsx`, `ui/src/views/channel/channel.css` | WIN-8.10 | ported | — |
| `Views/Chat/AcpPointGuardChatView.swift` | 278 | `ui/src/views/chat/AcpPointGuardChat.tsx` uses the shared rich agent chat and dedicated Point Guard routing | WIN-9.5 | ported | — |
| `Views/Chat/AgentChatPane.swift` | 106 | — | — | excluded | CHAT-3.1: the Mac/iPad host of the shared `apps/shared/AgentChat/AgentChatView.swift`; Windows has its own port, `ui/src/views/chat/AgentChatView.tsx`, under the CHAT epic (CHAT-4.x), not a WIN leaf |
| `Views/Chat/ConversationSidebarView.swift` | 200 | — | — | excluded | DEC-11: legacy chat (iPad DEC-9) |
| `Views/Chat/PiPointGuardChatView.swift` | 776 | `ui/src/views/chat/PiPointGuardChatView.tsx`, `ui/src/views/chat/chatSidebarEvents.ts` (Toggle Chat Sidebar); e2e `ui/e2e/specs/pointGuard.e2e.ts` | WIN-9.5 | ported | — |
| `Views/Chat/PiTranscriptScrollCoordinator.swift` | 65 | `ui/src/views/chat/piTranscriptScrollCoordinator.ts` | WIN-9.5 | ported | — |
| `Views/Chat/PointGuardConversationLayout.swift` | 165 | `ui/src/views/chat/PointGuardConversationLayout.tsx` | WIN-8.13 | ported | — |
| `Views/Chat/PointGuardCourtView.swift` | 481 | `ui/src/views/chat/PointGuardCourtView.tsx`, `ui/src/views/chat/pointGuardParts.tsx`, `ui/src/views/chat/pointGuard.css` | WIN-8.13 | ported | — |
| `Views/Chat/PointGuardPaneControls.swift` | 86 | `ui/src/views/chat/PointGuardPaneControls.tsx` | WIN-8.13 | ported | — |
| `Views/Chat/PointGuardSetupView+iOS.swift` | 152 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Chat/PointGuardSetupView+iOSScanner.swift` | 110 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Mesh/MeshMembershipViews+iOS.swift` | 234 | — | — | excluded | `+iOS` file (iPhone and iPad builds only) |
| `Views/Chat/PointGuardSetupView.swift` | 240 | `ui/src/views/chat/PointGuardSetupView.tsx` (agent options and Allow phones on this network; pairing and devices are in Settings › Devices) | WIN-9.5 | ported | — |
| `Views/Chat/PointGuardView.swift` | 84 | `ui/src/views/chat/PointGuardView.tsx` | WIN-8.13 | ported | — |
| `Views/CommandPalette/CommandPalettePanel+iOS.swift` | 195 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/CommandPalette/CommandPalettePanel+iOSContent.swift` | 809 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/CommandPalette/CommandPalettePanel.swift` | 887 | `ui/src/views/palette/CommandPalettePanel.tsx`, `ui/src/views/palette/paletteStore.ts`, `ui/src/views/palette/paletteFilter.ts`, `ui/src/views/palette/openPalette.ts` (in-window overlay; entry points from AppCommands, SidebarFooter, sidebar callbacks and EmptyTabView) | WIN-7.5 | ported | — |
| `Views/CommandPalette/CommandPaletteRowView+iOS.swift` | 92 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/CommandPalette/CommandPaletteRowView.swift` | 88 | `ui/src/views/palette/CommandPaletteRowView.tsx` | WIN-7.5 | ported | — |
| `Views/ErrorViews.swift` | 91 | `ui/src/views/shell/DaemonErrorBanner.tsx`, `ui/src/views/shell/ShellBanners.tsx` | WIN-7.1 | ported | Refused actions show a dismissible toast. Transient daemon failures are logged. |
| `Views/Detail/CoreTextBodyView+iOS.swift` | 290 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Detail/CoreTextLayout+iOS.swift` | 252 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Detail/DetailView.swift` | 104 | `ui/src/views/detail/DetailView.tsx` | WIN-7.1 | ported | — |
| `Views/Detail/DiffCardView.swift` | 202 | `ui/src/views/diff/DiffCardView.tsx`, `ui/src/views/diff/reviewPageWindow.ts` | WIN-8.3 | ported | — |
| `Views/Detail/DiffContentNSView+iOS.swift` | 75 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Detail/DiffContentNSView.swift` | 105 | `ui/src/views/diff/DiffContentView.tsx`, `ui/src/views/diff/diffLayout.ts` | WIN-8.3 | ported | — |
| `Views/Detail/DiffListView.swift` | 115 | `ui/src/views/diff/DiffListView.tsx` | WIN-8.3 | ported | — |
| `Views/Detail/DiffTextRendering.swift` | 190 | `ui/src/views/diff/diffTextRendering.ts` | WIN-8.3 | ported | — |
| `Views/Detail/InlineCodeView+iOS.swift` | 80 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Detail/InlineCodeView.swift` | 121 | `ui/src/views/diff/InlineCodeView.tsx` | WIN-8.3 | ported | — |
| `Views/Detail/PRRowView.swift` | 132 | `ui/src/views/diff/PRRowView.tsx` | WIN-8.3 | ported | — |
| `Views/Detail/ProjectDetailView.swift` | 105 | `ui/src/views/detail/ProjectDetailView.tsx` | WIN-8.2 | ported | — |
| `Views/Detail/ReviewChangesView.swift` | 95 | `ui/src/views/diff/ReviewChangesView.tsx` | WIN-8.3 | ported | — |
| `Views/Detail/RootCheckoutDetailView.swift` | 246 | `ui/src/views/detail/RootCheckoutDetailView.tsx` | WIN-8.2 | ported | — |
| `Views/Detail/WorkspaceFilesLayout.swift` | 80 | `ui/src/views/detail/WorkspaceFilesLayout.tsx` | WIN-8.2 | ported | — |
| `Views/Detail/WorkspaceFilesSidebar.swift` | 268 | `ui/src/views/detail/WorkspaceFilesSidebar.tsx` | WIN-8.2 | ported | — |
| `Views/Detail/WorkspaceFilesSplit+iOS.swift` | 125 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Detail/WorktreeDetailView.swift` | 285 | `ui/src/views/detail/WorktreeDetailView.tsx` | WIN-8.2 | ported | — |
| `Views/Editor/EditorNSView+iOS.swift` | 138 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/EditorNSView.swift` | 134 | `ui/src/views/editor/EditorNSView.tsx` (CodeMirror 6), `ui/src/views/filePane/FileEditorContent.tsx` | WIN-8.5 | ported | — |
| `Views/Editor/EditorNoticeBanners.swift` | 54 | `ui/src/views/editor/EditorNoticeBanners.tsx` | WIN-8.5 | ported | — |
| `Views/Editor/EditorTextView+iOS.swift` | 98 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/EditorTextView.swift` | 54 | `ui/src/views/editor/EditorTextView.ts` (CodeMirror extensions: undo, find, Ctrl+S, Tab) | WIN-8.5 | ported | — |
| `Views/Editor/FileTreeOutlineView+iOS.swift` | 41 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineView.swift` | 48 | `ui/src/views/filetree/FileTreeOutlineView.tsx`, `ui/src/views/filetree/FileTreeDialogs.tsx` (remote Open Local Copy not offered) | WIN-8.4 | ported | — |
| `Views/Editor/FileTreeOutlineViewController+iOS.swift` | 421 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineViewController+iOSCells.swift` | 138 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineViewController+iOSKeys.swift` | 132 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineViewController.swift` | 255 | `ui/src/views/filetree/FileTreeOutlineViewController.tsx`, `ui/src/views/filetree/fileTreeRows.ts` (virtualized rows; menu adds Open, Open in Default App, Rename…, Delete…) | WIN-8.4 | ported | — |
| `Views/Editor/FileTreeSidebarView.swift` | 46 | `ui/src/views/filetree/FileTreeSidebarView.tsx` (the search field filters the listed rows) | WIN-8.4 | ported | — |
| `Views/Editor/LineNumberRulerView+iOS.swift` | 144 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/LineNumberRulerView.swift` | 135 | `ui/src/views/editor/LineNumberRulerView.ts` (CodeMirror line-number gutter) | WIN-8.5 | ported | — |
| `Views/FilePane/FilePaneView.swift` | 171 | `ui/src/views/filePane/FilePaneView.tsx` (in `PaneCellView`'s file tabs) | WIN-8.5 | ported | — |
| `Views/FilePane/MarkdownPreviewView+iOS.swift` | 98 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/FilePane/MarkdownPreviewView.swift` | 68 | `ui/src/views/filePane/MarkdownPreviewView.tsx` (iframe sandboxed without scripts; links through the opener or into the pane; relative images not loaded) | WIN-8.6 | ported | — |
| `Views/MockUI/MockWorkspaceComponents.swift` | 101 | — | — | excluded | DEC-11: `Views/MockUI` is unreferenced |
| `Views/PaneGrid/DraggableSplit.swift` | 160 | `ui/src/views/panegrid/DraggableSplit.tsx` (geometry in `ui/src/model/paneSplit.ts`; arrow keys on the handle are the adjustable action) | WIN-7.4 | ported | — |
| `Views/PaneGrid/PaneCellView.swift` | 178 | `ui/src/views/panegrid/PaneCellView.tsx` (file and Point Guard tabs are placeholders until WIN-8.4/8.5 and WIN-9.x; the empty tab's palette is a WIN-7.5 stub; tab drop overlay for centre and edge drops) | WIN-7.4 | ported | — |
| `Views/PaneGrid/PaneGridView.swift` | 74 | `ui/src/views/panegrid/PaneGridView.tsx`, `ui/src/views/panegrid/paneCommands.ts` (Panes and Tabs menu commands, Close Tab) | WIN-7.4 | ported | — |
| `Views/PaneGrid/PaneSplitNode.swift` | 223 | `ui/src/model/paneSplit.ts` | WIN-6.2 | ported | — |
| `Views/PaneGrid/PaneTabBar.swift` | 439 | `ui/src/views/panegrid/PaneTabBar.tsx`, `ui/src/views/panegrid/tabDrag.ts` (HTML5 drag and drop), `ui/src/views/panegrid/tabCloseConfirmation.tsx` (in-page alert), `ui/src/model/workspace.ts` (`dropTabOnEdge`) | WIN-7.4 | ported | The PurePoint logo marks live AI agent tabs on the dark strip. Shell tabs use the terminal icon, and dead AI agent tabs show a red x. |
| `Views/PaneGrid/PaneTabDragInteraction+iOS.swift` | 172 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/PaneGrid/WorkspacePersistence.swift` | 562 | `ui/src/model/workspacePersistence.ts`, `ui/src/model/swiftJson.ts`, `ui/src/model/workspaceSelection.ts` | WIN-6.3 | ported | — |
| `Views/PresentedControlDefaults.swift` | 17 | — | — | excluded | DEC-11: unreferenced |
| `Views/Schedule/DayCalendarView.swift` | 28 | `ui/src/views/schedule/DayCalendarView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/EventBlockView.swift` | 67 | `ui/src/views/schedule/EventBlockView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/EventPillView.swift` | 32 | `ui/src/views/schedule/EventPillView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/MonthCalendarView.swift` | 103 | `ui/src/views/schedule/MonthCalendarView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/ScheduleEventSheet.swift` | 331 | `ui/src/views/schedule/ScheduleEventSheet.tsx`, `ui/src/views/schedule/ScheduleEventSheet.css` | WIN-8.17 | ported | — |
| `Views/Schedule/ScheduleHeaderView.swift` | 86 | `ui/src/views/schedule/ScheduleHeaderView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/ScheduleListView.swift` | 162 | `ui/src/views/schedule/ScheduleListView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/ScheduleView.swift` | 63 | `ui/src/views/schedule/ScheduleView.tsx`, `ui/src/views/schedule/schedule.css` | WIN-8.8 | ported | — |
| `Views/Schedule/TimeGridView.swift` | 177 | `ui/src/views/schedule/TimeGridView.tsx` | WIN-8.8 | ported | — |
| `Views/Schedule/WeekCalendarView.swift` | 55 | `ui/src/views/schedule/WeekCalendarView.tsx` | WIN-8.8 | ported | — |
| `Views/Settings/AddDeviceSheet+iOS.swift` | 150 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/MeshDevices+iOS.swift` | 283 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/AddDeviceSheet.swift` | 123 | `ui/src/views/settings/AddDeviceSheet.tsx` (QR drawn as SVG with `uqr`; Computer over SSH is `AddMachineForm` from `ui/src/views/sidebar/AddMachineSheet.tsx`; a stopped Point Guard is offered Start / Retry, never started) (LANP-15) | WIN-9.5 | ported | — |
| `Views/Settings/QRCodeImage.swift` | 19 | `uqr` SVG in `ui/src/views/settings/AddDeviceSheet.tsx` and `ui/src/views/settings/MeshDeviceJoin.tsx` | WIN-9.5 | ported | the Core Image QR shared by Add device and the C46 invite |
| `Views/Settings/DeviceRows.swift` | 64 | `ui/src/views/settings/DeviceRows.tsx` (LANP-15) | WIN-9.5 | ported | — |
| `Views/Settings/PushSettingsGroup+iOS.swift` | 39 | — | — | excluded | `+iOS` file (iPad push settings, PUSH-4.1) |
| `Views/Settings/SettingsAboutView.swift` | 74 | `ui/src/views/settings/SettingsAboutView.tsx` (Build is the commit, `__PUREPOINT_BUILD__`) | WIN-8.11 | ported | — |
| `Views/Settings/SettingsAgentsView.swift` | 296 | `ui/src/views/settings/SettingsAgentsView.tsx` | WIN-8.11 | ported | — |
| `Views/Settings/SettingsDevicesView+iOS.swift` | 159 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/SettingsDevicesView.swift` | 603 | `ui/src/views/settings/SettingsDevicesView.tsx`, `ui/src/views/settings/settings.css` (Allow phones on this network and the Windows Firewall note are here too; Start / Retry instead of starting Point Guard) (LANP-15) | WIN-9.5 | ported | the Mesh group (C44): mesh computers and devices from `SubscribeMesh`; on an admin, each member's Grant…, grants with Revoke… and Remove from Mesh… (`ui/src/views/settings/MeshMemberAdmin.tsx`); Add a phone or tablet…, Waiting to join, Approve… and Refuse… (C46, `ui/src/views/settings/MeshDeviceJoin.tsx`) |
| `Views/Settings/SettingsDisplayView.swift` | 49 | `ui/src/views/settings/SettingsDisplayView.tsx` | WIN-8.11 | ported | — |
| `Views/Settings/SettingsGeneralView.swift` | 128 | `ui/src/views/settings/SettingsGeneralView.tsx` (notification sound toggles not ported: toasts play the Windows sound) | WIN-8.11 | ported | — |
| `Views/Settings/SettingsHotkeysView+iOS.swift` | 106 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/SettingsHotkeysView.swift` | 221 | `ui/src/views/settings/SettingsHotkeysView.tsx`, `ui/src/views/settings/hotkeyRecorder.ts` (records `KeyboardEvent.code`; refuses reserved terminal chords) | WIN-8.11 | ported | — |
| `Views/Settings/SettingsPointGuardView.swift` | 20 | `ui/src/views/settings/SettingsPointGuardView.tsx` (hosts `PointGuardSetupView` above the pairing import and agent launch groups) | WIN-9.5 | ported | — |
| `Views/Settings/SettingsSection.swift` | 41 | `ui/src/views/settings/SettingsSection.ts` | WIN-8.11 | ported | — |
| `Views/Settings/SettingsView.swift` | 138 | `ui/src/views/settings/SettingsView.tsx`, `ui/src/views/settings/SettingsGroup.tsx`, `ui/src/views/settings/settings.css` | WIN-8.11 | ported | — |
| `Views/Sidebar/AddMachineSheet+iOS.swift` | 390 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/AddMachineSheet.swift` | 125 | `ui/src/views/sidebar/AddMachineSheet.tsx` (`ui/src/views/sidebar/machineSheets.ts`) | WIN-8.14 | ported | — |
| `Views/Sidebar/MachineHomeLauncher.swift` | 184 | `ui/src/views/palette/openPalette.ts`, `ui/src/views/sidebar/RemoteFolderPicker.tsx` | WIN-7.5 | ported | Home launcher and directory picker |
| `Views/Sidebar/MachineConnectionLogView.swift` | 67 | `ui/src/views/sidebar/ConnectionLogDialog.tsx` | WIN-8.14 | ported | — |
| `Views/Sidebar/NewWorktreeSheet.swift` | 56 | `ui/src/views/sidebar/NewWorktreeLocationDialog.tsx` (shown by the shell from `ui/src/state/newWorktreeDialog.ts`, so it is there while the sidebar is hidden) | WIN-6.5 | ported | MESH-PROJ.5 |
| `Views/Sidebar/OpenAtComputerSheet.swift` | 68 | `ui/src/views/sidebar/OpenAtComputerSheet.tsx` (opened from the project row's menu through `ui/src/views/sidebar/machineSheets.ts`) | WIN-6.5 | ported | MESH-PROJ.4 |
| `Views/Sidebar/PublishProjectSheet.swift` | 61 | `ui/src/views/sidebar/PublishProjectSheet.tsx` (opened from the sidebar menus through `ui/src/views/sidebar/machineSheets.ts`) | WIN-6.5 | ported | MESH-PROJ.3 |
| `Views/Sidebar/RemoteFolderPicker+iOS.swift` | 503 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarFooter.swift` | 153 | `ui/src/views/sidebar/SidebarFooter.tsx` | WIN-7.2 | ported | — |
| `Views/Sidebar/SidebarMenuModel.swift` | 263 | `ui/src/model/sidebarMenu.ts` | WIN-6.5 | ported | — |
| `Views/Sidebar/SidebarOutlineModel.swift` | 310 | `ui/src/model/sidebarOutline.ts` | WIN-6.5 | ported | — |
| `Views/Sidebar/SidebarOutlineView+Callbacks.swift` | 124 | `ui/src/views/sidebar/sidebarOutlineViewCallbacks.ts` | WIN-7.2 | ported | — |
| `Views/Sidebar/SidebarOutlineView+iOS.swift` | 37 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineView.swift` | 37 | `ui/src/views/sidebar/SidebarOutlineView.tsx` | WIN-7.2 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+Actions.swift` | 128 | `ui/src/views/sidebar/sidebarOutlineViewControllerActions.ts`, `ui/src/views/sidebar/SidebarContextMenu.tsx` (in-page context and worktree add menus; right-click, the menu key or Shift+F10) | WIN-7.8 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+ConnectionLog.swift` | 34 | `ui/src/views/sidebar/sidebarOutlineViewCallbacks.ts`, `ui/src/views/sidebar/machineSheets.ts` | WIN-8.14 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+MacCells.swift` | 350 | — | — | excluded | Native AppKit row drawing. |
| `Views/Sidebar/SidebarOutlineViewController+ProjectDrag.swift` | 54 | `ui/src/views/sidebar/sidebarOutlineViewControllerProjectDrag.ts` (HTML5 drag and drop; a project row's top or bottom half drops before or after it) | WIN-7.8 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+iOS.swift` | 593 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController+iOSCells.swift` | 344 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController+iOSKeys.swift` | 109 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController+iOSMenus.swift` | 219 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController.swift` | 841 | `ui/src/views/sidebar/SidebarOutlineViewController.tsx` | WIN-7.2 | ported | Windows uses the same row metrics, status glyphs, collapsed attention and counts, and neutral selection. Disclosure and Add appear on hover, selection, or keyboard focus and stay visible on touch. |
| `Views/Sidebar/SidebarRowStyle.swift` | 91 | — | — | excluded | Native color and animation adapters. Shared theme tokens are recorded in Windows. |
| `Views/Sidebar/SidebarResizeHandle.swift` | 107 | `ui/src/views/shell/ContentView.tsx`, `ui/src/views/shell/layout.css` | WIN-7.1 | ported | Pointer and keyboard resize. |
| `Views/Sidebar/SidebarView.swift` | 108 | `ui/src/views/sidebar/SidebarView.tsx` | WIN-7.2 | ported | The Point Guard button uses the theme-aware PurePoint logo at 16px. |
| `Views/Terminal/ScrollableTerminal+iOS.swift` | 648 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Terminal/ScrollableTerminal+iOSSupport.swift` | 380 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Terminal/ScrollableTerminal.swift` | 564 | `ui/src/views/terminal/scrollableTerminal.ts`, `ui/src/views/terminal/terminalTheme.ts`, `ui/src/views/terminal/terminalFontStore.ts` (xterm.js + WebGL with DOM fallback; wheel, SGR mouse, hover and autoscroll are xterm.js built-ins; Shift forces selection; Windows Terminal clipboard gestures, Ctrl+V and right-click copy/paste; terminal image paste and file drops upload through the owning daemon and type the resulting paths) | WIN-7.3 | ported | — |
| `Views/Terminal/TerminalContainerView+iOS.swift` | 112 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Terminal/TerminalContainerView.swift` | 116 | `ui/src/views/terminal/TerminalPane.tsx` (hosted in pane cells by `ui/src/views/panegrid/PaneCellView.tsx`, WIN-7.4) | WIN-7.3 | ported | — |
| `Views/Terminal/TerminalPaneView+iOS.swift` | 247 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Terminal/TerminalPaneView.swift` | 251 | `ui/src/views/terminal/terminalPaneView.ts` | WIN-7.3 | ported | — |
| `Views/Terminal/TerminalPrewarm.swift` | 67 | — | — | excluded | PERF-NAV-2: Mac sidebar hover prewarm of SwiftTerm panes (macOS-only perf behaviour; Windows terminals are xterm.js and have their own perf marks) |
| `Views/Terminal/TerminalViewCache.swift` | 152 | `ui/src/views/terminal/terminalViewCache.ts`, `ui/src/views/terminal/terminals.ts` (evicts every hidden terminal 30 s after hiding, REQ-WINAPP-061) | WIN-7.3 | ported | — |
| `Views/TitlebarClearance.swift` | 25 | `ui/src/views/shell/TitlebarClearance.tsx` | WIN-7.1 | ported | — |
| `Views/Triggers/TriggerCreationSheet.swift` | 220 | `ui/src/views/triggers/TriggerCreationSheet.tsx` | WIN-8.9 | ported | — |
| `Views/Triggers/TriggerDetailView.swift` | 170 | `ui/src/views/triggers/TriggerDetailView.tsx` (plus an Assign section), `ui/src/views/triggers/TriggersTab.tsx` (the hub's Triggers tab), `ui/src/views/triggers/triggers.css` | WIN-8.9 | ported | — |
| `Views/WindowChrome+iOS.swift` | 102 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/WindowChrome.swift` | 42 | `ui/src/views/shell/WindowChrome.tsx`, `src-tauri/src/chrome.rs`, `src-tauri/src/window_state.rs` | WIN-7.1 | ported | — |
| `purepoint_macosApp.swift` | 95 | `ui/src/main.tsx`, `src-tauri/src/main.rs` | WIN-5.1 | ported | — |

## Tests

Test files in `apps/purepoint-macos/purepoint-macosTests/` and `apps/shared/`. Status is `todo`, `ported`, `ios-only` (whole-file `#if os(iOS)`, nothing to port) or `excluded` (tests an excluded source file). A file with suites that port to different leaves has one row per suite. Ported cases keep their Swift case names in the test title (DoD).

| Test file | Suites | Windows test | Leaf | Status | Note |
|---|---|---|---|---|---|
| `ActiveProjectRoutingTests.swift` | all | `ui/src/model/sidebarOutline.test.ts` | WIN-6.5 | ported | — |
| `AddMachineFlowTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `AgentConversationReceiveTests.swift` | all | — | — | excluded | Tests one `@Observable` snapshot publish per batch (chat-lag Fix 2). Not a parity gap: Windows already renders once per batch because it folds each `conversation_poll` reply in `ui/src/model/conversation.ts`; single-publish, delta-join and the item index are macOS subscription-path performance. |
| `AgentIndexTests.swift` | all | — | — | excluded | Tests `State/AgentIndex.swift`, which is excluded (SwiftUI Observation only) |
| `AgentSignalBadgeTests.swift` | all | — | — | ios-only | Badge-count rules re-expressed as new vitest cases in WIN-7.7 (`ui/src/model/agentSignalPolicy.test.ts`, `ui/src/services/agentSignalNotifications.test.ts`) |
| `AgentsHubModelsTests.swift` | all | `ui/src/model/agentsHubModels.test.ts` | WIN-8.7 | ported | — |
| `AgentsHubStateTests.swift` | all | `ui/src/state/agentsHubState.test.ts` | WIN-8.7 | ported | — |
| `AppLifecycleTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` (`AppActivityTests`), though WIN-6.0 lists it; nothing to port |
| `AppPerfTests.swift` | all | — | — | excluded | Tests macOS-only perf instrumentation (`AppPerf`, PERF-MEASURE-2); Windows has its own perf marks. |
| `ConversationBatchApplyTests.swift` | all | — | — | excluded | Tests batched `apply(events:)` with delta-run joining against sequential apply (chat-lag Fix 2). Not a parity gap: Windows already renders once per batch because it folds each `conversation_poll` reply in `ui/src/model/conversation.ts`; single-publish, delta-join and the item index are macOS subscription-path performance. |
| `ConversationEventCoalescerTests.swift` | all | — | — | excluded | Tests `ConversationEventCoalescer` (excluded). Not a parity gap: Windows polls `conversation_poll`, whose replies are already batches, so it renders once per batch without a coalescer. |
| `ConversationItemIndexTests.swift` | all | — | — | excluded | Tests the snapshot item id index (chat-lag Fix 3). Not a parity gap: Windows already renders once per batch because it folds each `conversation_poll` reply in `ui/src/model/conversation.ts`; single-publish, delta-join and the item index are macOS subscription-path performance. |
| `DevicesTests.swift` | all | `ui/src/state/deviceCatalog.test.ts`, `ui/src/state/pointGuardService.test.ts`, `ui/src/views/settings/SettingsDevicesView.test.tsx`, `src-tauri/src/pointguard/service.rs` and `src-tauri/src/pointguard/phone_network.rs` (#[cfg(test)]) | WIN-9.5 | ported | The iPad paired-computer case has no Windows counterpart. |
| `LaunchSnapshotTests.swift` | all | — | — | excluded | Tests `Services/LaunchSnapshot.swift` (PERF-LAUNCH-1, macOS-only launch perf path) |
| `ProjectLaunchTests.swift` | all | — | — | excluded | PERF-LAUNCH-1 macOS-only launch perf: drawing the last session provisionally, the single first status and the sidebar menu awaiting the daemon |
| `apps/shared/AgentChat/AgentChatControlsTests.swift` | all | `ui/src/model/agentChatComposer.test.ts`, `ui/src/model/agentChatSession.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Windows chat control and composer behavior. |
| `apps/shared/AgentChat/AgentChatTests.swift` | all | `ui/src/state/agentConversation.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Windows state and chat presentation. |
| `apps/shared/AgentChat/AgentChatTranscriptTests.swift` | all | `ui/src/model/agentChatTranscript.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Windows transcript projection, image retrieval and history pagination. |
| `apps/shared/ChatMarkdown/ChatMarkdownTests.swift` | all | `ui/src/model/chatMarkdown.test.ts`, `ui/src/views/chat/ChatMarkdown.test.tsx` | WIN-9.6 | ported | Windows parser and renderer. The shared suite runs via `check-markdown.py` and includes render-script fixtures. |
| `AttachmentPhotoTests.swift` | all | `ui/src/services/attachmentImport.test.ts` | WIN-9.7 | ported | Canvas bounds and bad images; platform-specific Photos naming stays with iPad. |
| `AttachmentTypingTests.swift` | all | `ui/src/services/attachmentUpload.test.ts`, `ui/src/views/terminal/terminalPaneView.test.ts` | WIN-9.7 | ported | Quotes and spaces paths; reads and uploads in sequence; delivers without submitting. |
| `AttachmentUploadTests.swift` | all | `ui/src/services/attachmentUpload.test.ts` | WIN-9.7 | ported | Platform-neutral cases only; the attach-session input case is WIN-5.4's |
| `BrowserPaneTests.swift` | all | `ui/src/model/browser.test.ts`, `ui/src/views/browser/BrowserPaneView.test.tsx`, `src-tauri/src/browser/session_tests.rs` | WIN-7.4 | ported | Existing remote browser client. |
| `ChannelComposerIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `ChatSyntaxHighlightingTests.swift` | all | — | — | excluded | Tests the Mac/iPad tree-sitter injection for chat code (CHAT-3.1) |
| `CitadelSSHLiveTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `ClaudeConversationIndexTests.swift` | all | `src-tauri/src/conversations/claude.rs` (#[cfg(test)]) | WIN-8.12 | ported | — |
| `CodexConversationIndexTests.swift` | all | `src-tauri/src/conversations/codex.rs` (#[cfg(test)]; trailing-UUID rollout ids, added on the Mac by WIN-11.2 after the Windows port fixed it) | WIN-8.12 | ported | — |
| `ClaudeProcessTests.swift` | all | — | — | excluded | Tests `ClaudeProcess` (DEC-11 legacy chat, no caller; WIN-8.12) |
| `CommandPaletteNamingTests.swift` | all | `ui/src/model/commandPaletteNaming.test.ts` | WIN-6.6 | ported | — |
| `CommandPaletteOpenCoordinatorTests.swift` | all | `ui/src/state/commandPaletteOpenCoordinator.test.ts` | WIN-6.6 | ported | — |
| `CommandPaletteOrderTests.swift` | all | `ui/src/model/commandPaletteOrder.test.ts` | WIN-6.6 | ported | — |
| `CommandPalettePanelIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `ContentBlockSplitterTests.swift` | all | `ui/src/model/content.test.ts` | WIN-8.16 | ported | — |
| `ConversationModelTests.swift` | all | `ui/src/state/agentConversation.test.ts`, `ui/src/model/agentChatTranscript.test.ts`, `ui/src/model/agentChatSession.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Shared daemon fixtures, conversation actions, history and draft submission. |
| `DaemonClientParseTests.swift` | all | `ui/src/services/daemonConnection.test.ts` | WIN-6.0 | ported | The attach request case is asserted by `src-tauri/src/attach/session_tests.rs`; the three AppKit `ScrollableTerminal` cases are `it.todo` for the terminal view leaf |
| `DaemonCompatibilityTests.swift` | all | `src-tauri/src/daemon/lifecycle.rs` | WIN-5.3 | ported | Tests use the shared protocol constant and compare the image of a renamed Windows executable. |
| `DaemonTransportTests.swift` | all | `ui/src/services/daemonConnection.test.ts` | WIN-6.0 | ported | Platform-neutral cases only (`sendBlocking` as `send`); Unix-socket and macOS endpoint cases are the named-pipe tests in `src-tauri/src/daemon/client.rs`; stream cases in `src-tauri/src/subscriptions/tests.rs` and `src-tauri/src/attach/session_tests.rs`. Not yet ported: `AttachNotFoundPolicyTests` and the three `attachSession…NotFound`/suspension cases (PERF-NAV-ATTACH); the Windows session still reports AGENT_NOT_FOUND as gone at once |
| `DaemonWorkspaceServiceTests.swift` | all | `ui/src/services/workspaceService.test.ts` | WIN-6.0 | ported | — |
| `DateParsingTests.swift` | all | `src-tauri/src/conversations/util.rs` (#[cfg(test)]) | WIN-8.12 | ported | Shared RFC 3339 / ISO 8601 timestamp parsing (#58) |
| `DiffLayoutTests.swift` | all | `ui/src/views/diff/diffLayout.test.ts` | WIN-8.3 | ported | — |
| `DiffRenderingIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `DraggableSplitTests.swift` | all | `ui/src/model/paneSplit.test.ts` | WIN-6.2 | ported | — |
| `EditorIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `ErrorReportingTests.swift` | all | `ui/src/state/projectState.test.ts`, `ui/src/views/shell/DaemonErrorBanner.test.tsx`, `src-tauri/src/daemon/client.rs` | WIN-7.1 | ported | Tests cover quiet background failures, refusal toasts, safe retries and transport write tracking. |
| `FilePaneTests.swift` | all | `ui/src/views/filePane/FilePaneView.test.tsx`, `ui/src/state/editorState.test.ts` | WIN-8.5 | ported | Relevant cases only |
| `FileTreeOutlineIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `FileTreeStateTests.swift` | all | `ui/src/state/fileTreeState.test.ts`, `ui/src/views/filetree/fileTree.test.tsx`, `src-tauri/src/files/tree.rs` (`git check-ignore`) | WIN-8.4 | ported | — |
| `GitReviewTests.swift` | all | `src-tauri/src/git/tests/git_review.rs` | WIN-8.1 | ported | DiffState-only assertions go with WIN-6.0; WorktreeWatcher checks with WIN-5.6 |
| `HexEncodingTests.swift` | all | `ui/src/services/daemonConnection.test.ts` | WIN-6.0 | ported | — |
| `HotkeyKeyCommandTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `HotkeyRecorderTests.swift` | all | — | — | ios-only | Windows recorder tests: `ui/src/views/settings/hotkeyRecorder.test.ts`, `ui/src/views/settings/SettingsView.test.tsx` (WIN-8.11) |
| `IPadWindowingTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `KeyBindingStateTests.swift` | all | `ui/src/state/keyBindingStore.test.ts` | WIN-6.7 | ported | — |
| `LocalFilePresenterIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `MachineConnectionHardeningTests.swift` | all | `ui/src/model/machineConnectionPolicy.test.ts`, `ui/src/services/networkMonitor.test.ts`, `src-tauri/src/attach/session_tests.rs`, `src-tauri/src/subscriptions/tests.rs` | WIN-8.14 | ported | Tests reachability, equal jitter, cause, log history and attach recovery. |
| `MachinesTests.swift` | all | `ui/src/model/machine.test.ts`, `ui/src/state/machineState.test.ts`, `src-tauri/src/daemon/machine.rs` and `src-tauri/src/daemon/relay.rs` (#[cfg(test)]); `ProjectKeyTests` are `ui/src/model/projectKey.test.ts`, the remote layout cases `ui/src/model/workspacePersistence.test.ts`; the forward, pid-file and `forward.lock` cases have no Windows counterpart (WINAPP-013) | WIN-8.14 | ported | — |
| `MarkdownHTMLRendererTests.swift` | all | `ui/src/services/markdownHtml.test.ts`, `ui/src/views/filePane/MarkdownPreviewView.test.tsx` | WIN-8.6 | ported | — |
| `MeshDeviceCatalogFixtureTests.swift` | all | `ui/src/model/meshDeviceCatalogFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C44): the shared `docs/reference/fixtures/mesh-devices` table |
| `MeshDeviceJoinFixtureTests.swift` | all | `ui/src/model/meshDeviceJoinFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C46): the shared `docs/reference/fixtures/mesh-device-join` table |
| `MeshDeviceJoinStateTests.swift` | all | `ui/src/services/meshStream.test.ts`, `ui/src/views/settings/SettingsDevicesView.test.tsx` | WIN-9.5 | ported | MESH-APP (C46): pending joins from the stream, invite, Approve… and Refuse… |
| `MeshEndpointTests.swift` | all | `ui/src/model/projectKey.test.ts`, `src-tauri/src/daemon/mesh.rs` (`#[cfg(test)]`) | WIN-9.5 | ported | MESH-APP (C41): a mesh computer's endpoint is its virtual socket |
| `MeshDeviceSessionTests.swift` | all | — | — | excluded | Tests `MeshDeviceKeys`, `MeshDeviceWire` and `MeshDeviceSession`, excluded device-session files. |
| `MeshEnrollmentFixtures.swift` | all | — | — | excluded | Certificates and keys for `MeshEnrollmentTests.swift`, which tests excluded device-enrolment files. |
| `MeshEnrollmentTests.swift` | all | — | — | excluded | Tests `MeshInvite`, `MeshEnrollment` and `MeshEnrollClient`, excluded device-enrolment files. |
| `MeshMembershipTests.swift` | all | — | — | excluded | Tests `MeshMembership`, `MeshDeviceChannel`, `MeshDeviceConnection` and `MeshMembershipModel`, excluded device files. |
| `MeshErrorsFixtureTests.swift` | all | `ui/src/model/meshErrorsFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C43): the shared `docs/reference/fixtures/mesh-errors` table, also loaded by the iPhone and bridge tests in the mobile lane |
| `MeshGrantsFixtureTests.swift` | all | `ui/src/model/meshGrantsFixture.test.ts`, `src-tauri/src/daemon/mesh.rs` (`#[cfg(test)]`, presets and group ops against pu_core) | WIN-9.5 | ported | MESH-APP (C42–C44): the shared `docs/reference/fixtures/mesh-grants` table |
| `MeshGrantsMenuTests.swift` | all | `ui/src/model/sidebarMenu.test.ts`, `ui/src/views/sidebar/sidebarMenus.test.tsx`, `ui/src/views/sidebar/SidebarOutlineView.test.tsx`, `ui/src/views/settings/SettingsDevicesView.test.tsx` | WIN-9.5 | ported | MESH-APP (C43 greying, ruling 17 Grant… on a refusal, C44 admin actions) |
| `MeshMachinesTests.swift` | all | `ui/src/model/meshMachines.test.ts`, `ui/src/model/meshDeviceText.test.ts`, `ui/src/services/meshStream.test.ts`, `ui/src/state/machineDirectory.test.ts` | WIN-9.5 | ported | MESH-APP (C41, C44) |
| `MeshModelsTests.swift` | all | `ui/src/model/machineAddressFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C43, C28): the shared `docs/reference/fixtures/machine-address` table; the `MeshMemberID` cases are device-only. |
| `NavigationCacheTests.swift` | all | — | — | excluded | Tests the macOS-only caches (PERF-NAV-3/4); see `State/LRUCache.swift`. |
| `OptimisticAgentsTests.swift` | all | — | — | excluded | PERF-AG-1 follow-up: Windows has the same gap, a spawn or kill waits for the daemon before the sidebar shows it. Port to `ui/src/state/optimisticAgents.ts` beside `projectState.ts` (PERF epic, not a WIN leaf) |
| `OptimisticSpawnTests.swift` | all | — | — | excluded | PERF-AG-1 follow-up: Windows has the same gap, a spawn or kill waits for the daemon before the sidebar shows it. Port to `ui/src/state/optimisticAgents.ts` beside `projectState.ts` (PERF epic, not a WIN leaf) |
| `PaneTabDragIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `PaneTabStackTests.swift` | all | `ui/src/state/workspaceRegistry.tabs.test.ts` | WIN-6.2 | ported | — |
| `PointGuardAttachmentIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `PointGuardPlaysTests.swift` | all | `ui/src/model/pointGuardPlays.test.ts` | WIN-8.13 | ported | — |
| `PointGuardPresentationTests.swift` | all | `ui/e2e/specs/pointGuard.e2e.ts` | WIN-9.5 | ported | Disposable bundled Pi and ordinary-renderer captures; live Restore scoped to its originating Pi session. Paired-device grants and trust are iPad-only. |
| `PointGuardRoutingTests.swift` | all | `ui/src/state/pointGuardRouting.test.ts` | WIN-8.13 | ported | — |
| `PointGuardWorkspaceTests.swift` | all | `ui/src/state/pointGuardWorkspace.test.ts` | WIN-8.13 | ported | — |
| `ProjectGroupTests.swift` | all | `ui/src/model/projectGroup.test.ts` (with `ui/src/state/appState.test.ts` for the identity push and `ui/src/state/sidebarExpansionStore.test.ts` for the expansion migration) | WIN-6.5 | ported | MESH-PROJ.2, MESH-TREE.1, MESH-TREE.2 |
| `PushPayloadTests.swift` | all | — | — | excluded | Apple push client (PUSH-4.1): preview decryption, registration encoding, relay config. Windows is not an APNs push target. |
| `ProjectOrderTests.swift` | all | `ui/src/model/projectOrder.test.ts` | WIN-6.5 | ported | — |
| `ProjectSettingsTests.swift` | all | `ui/src/model/projectSettings.test.ts` | WIN-6.5 | ported | MESH-PROJ.6 |
| `ProjectRefreshTests.swift` | all | `ui/src/state/projectState.test.ts` | WIN-6.0 | ported | Tests cover the queued refresh, failure and stopping a project. |
| `ProjectGroupingFixtureTests.swift` | all | `ui/src/model/projectGroupingFixture.test.ts` | WIN-6.5 | ported | MESH-ISSUE.17: the shared `docs/reference/fixtures/project-grouping` table, also loaded by the iPhone tests and the phone bridge tests |
| `CheckoutDivergenceTests.swift` | all | `ui/src/model/checkoutDivergence.test.ts` | WIN-6.5 | ported | MESH-DIVERGE: the same C16 fixtures on both platforms |
| `LocationPickerTests.swift` | all | `ui/src/model/locationPicker.test.ts` (with `ui/src/state/appStateNewWorktree.test.ts` for the picker default, the request each location gets and the failure, and `ui/src/views/sidebar/NewWorktreeLocationDialog.test.tsx` for the dialog) | WIN-6.5 | ported | MESH-PROJ.5: the same C6 fixtures on both platforms |
| `OpenAtComputerTests.swift` | all | `ui/src/model/openAtComputer.test.ts` (with `ui/src/state/appStateOpenAt.test.ts` for the clone, join and pinned selection, `ui/src/views/sidebar/OpenAtComputerSheet.test.tsx` for the dialog, and the stream cases in `ui/src/services/daemonConnection.test.ts`) | WIN-6.5 | ported | MESH-PROJ.4: the same C5 fixtures on both platforms |
| `PublishProjectTests.swift` | all | `ui/src/model/publishProject.test.ts` (with `ui/src/state/appStatePublish.test.ts` for the regroup and the UI-state move, and `ui/src/views/sidebar/PublishProjectSheet.test.tsx` for the sheet) | WIN-6.5 | ported | MESH-PROJ.3: the same C4 request and result fixtures on both platforms |
| `RemoteFolderPickerTests.swift` | `FsBrowseRequestTests` | `ui/src/state/machineState.fsBrowse.test.ts` (the Windows picker's browsing: `ui/src/state/remoteFolderBrowser.test.ts`) | WIN-8.14 | ported | Only `FsBrowseRequestTests` is platform-neutral; the rest is `#if os(iOS)` |
| `SSHIdentityTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SSHMachineRegistryTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SSHTransportTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `ScrollableTerminalIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SessionListStateTests.swift` | all | `ui/src/state/sessions.test.ts` | WIN-8.16 | ported | — |
| `SidebarExpansionStoreTests.swift` | all | `ui/src/state/sidebarExpansionStore.test.ts` | WIN-6.5 | ported | — |
| `SidebarMenuModelTests.swift` | all | `ui/src/model/sidebarMenu.test.ts` | WIN-6.5 | ported | — |
| `SidebarOutlineModelTests.swift` | all | `ui/src/model/sidebarOutline.test.ts`, `ui/src/model/projectGroup.test.ts` (the project-first tree: Computers section, empty state, checkout rows and location badges) | WIN-6.5 | ported | MESH-TREE.1, MESH-TREE.2 |
| `SidebarOutlineViewControllerIOSMenuTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SidebarOutlineViewControllerIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SidebarOutlineViewControllerTests.swift` | all | `ui/src/views/sidebar/SidebarOutline.test.tsx` | WIN-7.2 | ported | Platform-neutral cases only |
| `SidebarVisibilityTests.swift` | all | `ui/src/state/sidebarVisibilityStore.test.ts` | WIN-6.5 | ported | — |
| `SidebarWidthTests.swift` | all | `ui/src/views/shell/ContentView.test.tsx` | WIN-7.1 | ported | Rail snap and window-dependent width limits. |
| `SpawnTargetResolverTests.swift` | all | `ui/src/state/spawnTargetResolver.test.ts` | WIN-6.6 | ported | — |
| `StreamAccumulatorTests.swift` | all | `ui/src/state/streamAccumulator.test.ts` | WIN-8.16 | ported | Timer cases use fake timers |
| `StreamEventTests.swift` | all | `src-tauri/src/conversations/stream_event.rs` (#[cfg(test)]) | WIN-8.12 | ported | — |
| `TabCloseConfirmationIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `TerminalFeedTests.swift` | all | — | — | excluded | Tests `Services/TerminalFeed.swift` (excluded: SwiftTerm feed buffering; xterm.js batches writes itself) |
| `TerminalOutputFilterTests.swift` | all | `ui/src/views/terminal/outputFilter.test.ts` | WIN-7.3 | ported | No filter ported: xterm.js implements DEC 2026 synchronized output and clamps cursor-up itself; the test runs the Swift inputs through `@xterm/headless` |
| `TerminalPrewarmTests.swift` | all | — | — | excluded | Tests `Views/Terminal/TerminalPrewarm.swift` (excluded: Mac-only hover prewarm) |
| `TranscriptParserTests.swift` | all | `src-tauri/src/conversations/transcript.rs` (#[cfg(test)]) | WIN-8.12 | ported | — |
| `WorkingTreeDiffTests.swift` | all | `src-tauri/src/git/tests/working_tree_diff.rs` | WIN-8.1 | ported | — |
| `WorkspaceFilesStateTests.swift` | all | `ui/src/state/workspaceFilesState.test.ts` (git scripted) | WIN-8.4 | ported | — |
| `WorkspaceFixtureTests.swift` | all | `ui/src/model/workspacePersistence.test.ts` | WIN-6.3 | ported | Swift side of the shared `docs/reference/fixtures/workspaces/` golden files; run in Xcode by WIN-11.2 |
| `WorkspaceModelTests.swift` | all | `ui/src/model/workspaceModel.test.ts` | WIN-6.1 | ported | — |
| `WorkspaceReconcilerTests.swift` | all | `ui/src/model/workspace.test.ts`, `ui/src/model/workspace.property.test.ts` | WIN-6.1 | ported | The `WorkspacePersistence` cases run against the WIN-6.3 port over an in-memory file |
| `WorkspaceRegistryTests.swift` | all | `ui/src/state/workspaceRegistry.test.ts` | WIN-6.2 | ported | — |
| `WorktreePaletteDestinationTests.swift` | all | `ui/src/state/projectState.test.ts`, `ui/src/views/palette/CommandPalettePanel.test.tsx` | WIN-7.5 | ported | Worktree creates at the project level wherever the selection is; only Child Worktree nests under the selected worktree. |
| `purepoint_macosTests.swift` | `GlobalAgentSettingsTests` | `ui/src/state/agentConfigState.test.ts` | WIN-8.7 | ported | — |
| `purepoint_macosTests.swift` | `PaneSplitNodeTests` | `ui/src/model/paneSplit.test.ts` | WIN-6.2 | ported | — |
| `purepoint_macosTests.swift` | `GridLayoutPersistenceTests` | `ui/src/model/workspacePersistence.test.ts` (legacy grid-layout.json migration) | WIN-6.3 | ported | — |

## SF Symbols

Every SF Symbol name in the Swift sources, mapped to a [Lucide](https://lucide.dev/icons/) icon (DEC-13). WIN-5.8 builds `ui/src/theme/icons.ts` from this table. Names are lucide-react 1.x canonical names, not deprecated aliases (`circle-exclamation-point`, not `circle-alert`); `ui/src/theme/icons.test.tsx` fails on a name lucide-react does not export. `.fill` variants map to the same Lucide icon, drawn with `fill="currentColor"` where the Mac shows a filled glyph. The checker finds symbols in `systemName:`, `systemImage:` and `systemSymbolName:` arguments, `icon:`/`symbol:` labels, `icon`/`symbol` properties and the symbol helper functions (`makeSymbolIcon`, `actionIcon` and similar).

| SF Symbol | Lucide icon | Used in |
|---|---|---|
| `arrow.clockwise` | `rotate-cw` | `Views/Chat/PiPointGuardChatView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` |
| `arrow.counterclockwise` | `rotate-ccw` | `Views/Settings/SettingsHotkeysView.swift` |
| `arrow.down` | `arrow-down` | `Views/Channel/ProjectChannelView.swift`, `Views/Chat/PiPointGuardChatView.swift` |
| `arrow.right.arrow.left` | `arrow-right-left` | `Models/EditorTab.swift` |
| `arrow.triangle.branch` | `git-branch` | `Models/AgentVariant.swift`, `Views/Chat/ConversationSidebarView.swift`, `Views/Detail/DetailView.swift` (+5) |
| `arrow.triangle.pull` | `git-pull-request` | `Views/Channel/ProjectChannelView.swift` |
| `arrow.turn.up.right` | `corner-up-right` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `arrow.up` | `arrow-up` | `Views/Channel/ProjectChannelView.swift`, `Views/Chat/PiPointGuardChatView.swift` |
| `arrow.up.circle` | `circle-arrow-up` | `Models/TriggerItem.swift` |
| `arrow.up.right.square` | `square-arrow-up-right-exit` | `Views/Detail/ReviewChangesView.swift` |
| `arrow.uturn.backward` | `undo-2` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `bolt` | `zap` | `Views/Triggers/TriggerDetailView.swift` |
| `bubble.left` | `message-circle` | `Views/Channel/ChannelHoverRow.swift` |
| `bubble.left.and.bubble.right` | `messages-square` | `Views/Channel/ProjectChannelView.swift`, `Views/Chat/PointGuardConversationLayout.swift`, `Views/Detail/DetailView.swift` (+2) |
| `bubble.left.and.bubble.right.fill` | `messages-square` | `Models/SidebarItem.swift` |
| `c.square` | `square-code` | `Models/EditorTab.swift` |
| `calendar` | `calendar` | `Models/SidebarItem.swift` |
| `chart.pie` | `chart-pie` | `apps/shared/AgentChat/AgentChatHeaderBar.swift` |
| `checkmark` | `check` | `Platform/MacControlStyles+iOS.swift`, `State/AppState+LibraryScope+iOS.swift`, `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `checkmark.circle` | `circle-check` | `Models/TriggerItem.swift`, `Views/Chat/PointGuardSetupView+iOS.swift`, `Views/Chat/PointGuardSetupView.swift` (+3) |
| `checkmark.circle.fill` | `circle-check` | `Views/Chat/PointGuardSetupView.swift`, `Views/Detail/PRRowView.swift` |
| `checkmark.shield` | `shield-check` | `Views/Settings/SettingsDevicesView+iOS.swift` |
| `checkmark.square.fill` | `square-check` | `apps/shared/AgentChat/AgentChatApprovalCards.swift` |
| `chevron.down` | `chevron-down` | `Views/Detail/DiffCardView.swift`, `Views/Detail/WorkspaceFilesSidebar.swift`, `Views/Settings/SettingsGeneralView.swift` |
| `chevron.left` | `chevron-left` | `Views/Detail/ReviewChangesView.swift`, `Views/Schedule/ScheduleHeaderView.swift`, `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `chevron.left.forwardslash.chevron.right` | `code` | `Models/AgentVariant.swift`, `Models/EditorTab.swift`, `Views/Channel/ProjectChannelView.swift` |
| `chevron.right` | `chevron-right` | `Views/Detail/DiffCardView.swift`, `Views/Detail/ProjectDetailView.swift`, `Views/Detail/RootCheckoutDetailView.swift` (+6) |
| `chevron.up` | `chevron-up` | `Views/Settings/SettingsGeneralView.swift` |
| `chevron.up.chevron.down` | `chevrons-up-down` | `State/AppState+LibraryScope+iOS.swift`, `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `circle` | `circle` | `Views/Chat/PointGuardSetupView+iOS.swift`, `Views/Chat/PointGuardSetupView.swift`, `Views/Detail/PRRowView.swift` |
| `circle.fill` | `circle` | `Models/AgentVariant.swift` |
| `clock` | `clock` | `Views/Schedule/ScheduleEventSheet.swift` |
| `command` | `command` | `Views/Agents/AgentsHubView.swift` |
| `cpu` | `cpu` | `Models/CommandPaletteItem.swift`, `Models/ScheduleEvent.swift`, `Models/SidebarItem.swift` (+3) |
| `cup.and.saucer` | `coffee` | `Models/EditorTab.swift` |
| `curlybraces` | `braces` | `Models/EditorTab.swift` |
| `delete.left` | `delete` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `desktopcomputer` | `monitor` | `State/AppState+LibraryScope+iOS.swift`, `Views/Chat/PointGuardSetupView+iOS.swift`, `Views/Settings/SettingsAgentsView.swift` (+5) |
| `desktopcomputer.trianglebadge.exclamationmark` | `monitor-x` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `diamond` | `diamond` | `Models/AgentVariant.swift`, `Models/EditorTab.swift` |
| `doc` | `file` | `Models/EditorTab.swift`, `Views/Editor/FileTreeOutlineViewController+iOSCells.swift`, `Views/Editor/FileTreeOutlineViewController.swift` |
| `doc.badge.gearshape` | `file-cog` | `Models/EditorTab.swift` |
| `doc.badge.minus` | `file-minus` | `Views/Detail/DiffCardView.swift` |
| `doc.badge.plus` | `file-plus` | `Views/Detail/DiffCardView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` |
| `doc.fill` | `file` | `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift`, `Views/FilePane/FilePaneView.swift` |
| `doc.on.doc` | `copy` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `doc.text` | `file-text` | `Models/EditorTab.swift`, `Views/Chat/PiPointGuardChatView.swift`, `Views/Detail/DiffCardView.swift` (+5) |
| `ellipsis` | `ellipsis` | `Views/Channel/ChannelHoverRow.swift`, `Views/Channel/ProjectChannelView.swift`, `Views/Chat/PointGuardPaneControls.swift` |
| `ellipsis.circle` | `circle-ellipsis` | `Views/Detail/WorkspaceFilesSidebar.swift` |
| `exclamationmark.circle` | `circle-exclamation-point` | `Views/Channel/ProjectChannelView.swift` |
| `exclamationmark.triangle` | `triangle-exclamation-point` | `Views/Chat/PointGuardView.swift`, `Views/Detail/DiffListView.swift`, `Views/Detail/ReviewChangesView.swift` (+2) |
| `exclamationmark.triangle.fill` | `triangle-exclamation-point` | `Views/ErrorViews.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` (+5) |
| `eye` | `eye` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `eye.slash` | `eye-off` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `folder` | `folder` | `Models/CommandPaletteItem.swift`, `Views/Chat/PiPointGuardChatView.swift`, `Views/Detail/ProjectDetailView.swift` (+4) |
| `folder.badge.questionmark` | `folder-search` | `Views/Settings/SettingsAgentsView.swift` |
| `folder.fill` | `folder` | `Views/Detail/DetailView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Editor/FileTreeOutlineViewController+iOSCells.swift` (+4) |
| `function` | `square-function` | `Models/EditorTab.swift` |
| `gauge.with.dots.needle.33percent` | `gauge` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `gear` | `settings` | `Views/Settings/SettingsSection.swift`, `Views/Sidebar/SidebarFooter.swift` |
| `gearshape` | `settings` | `Views/Chat/PiPointGuardChatView.swift` |
| `gearshape.2` | `cog` | `Models/EditorTab.swift` |
| `globe` | `globe` | `Models/CommandPaletteItem.swift`, `Models/EditorTab.swift`, `Views/Agents/AgentsHubView.swift` |
| `hand.raised` | `hand` | `Views/Browser/BrowserPaneView.swift` |
| `hand.thumbsup` | `thumbs-up` | `Views/Channel/ChannelHoverRow.swift` |
| `hourglass` | `hourglass` | `Views/PaneGrid/PaneTabBar.swift` |
| `info.circle` | `info` | `Views/Settings/SettingsSection.swift`, `Views/Sidebar/AddMachineSheet+iOS.swift` |
| `ipad` | `tablet` | `Views/Chat/PointGuardSetupView.swift` |
| `iphone` | `smartphone` | `Views/Chat/PointGuardSetupView.swift` |
| `key` | `key` | `apps/shared/AgentChat/AgentChatApprovalCards.swift` |
| `keyboard` | `keyboard` | `Views/Settings/SettingsSection.swift` |
| `keyboard.chevron.compact.down` | `keyboard-off` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `laptopcomputer.and.iphone` | `monitor-smartphone` | `Views/Settings/SettingsSection.swift` |
| `largecircle.fill.circle` | `circle-dot` | `apps/shared/AgentChat/AgentChatApprovalCards.swift` |
| `line.3.horizontal.decrease` | `list-filter` | `Views/Sidebar/SidebarView.swift` |
| `list.bullet.clipboard` | `clipboard-list` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `lock.fill` | `lock` | `Views/Chat/PiPointGuardChatView.swift`, `Views/Editor/EditorNoticeBanners.swift` |
| `lock.shield` | `shield-check` | `Views/Sidebar/AddMachineSheet+iOS.swift` |
| `magnifyingglass` | `search` | `Views/Channel/ProjectChannelView.swift`, `Views/PaneGrid/PaneTabBar.swift` |
| `minus.circle` | `circle-minus` | `Views/Triggers/TriggerCreationSheet.swift` |
| `minus.circle.fill` | `circle-minus` | `Views/Agents/SwarmCreationSheet.swift` |
| `moon` | `moon` | `Models/EditorTab.swift` |
| `moon.zzz` | `moon-star` | `Models/TriggerItem.swift` |
| `network` | `network` | `Models/DeviceCatalog.swift` |
| `number` | `hash` | `Models/EditorTab.swift` |
| `paintbrush` | `paintbrush` | `Models/EditorTab.swift`, `Views/Settings/SettingsSection.swift` |
| `paperclip` | `paperclip` | `Views/Terminal/TerminalPaneView+iOS.swift` |
| `pause.fill` | `pause` | `Views/Sidebar/SidebarOutlineModel.swift` |
| `pencil` | `pencil` | `apps/shared/AgentChat/AgentChatApprovalCards.swift` |
| `person` | `user` | `Views/Channel/ProjectChannelView.swift`, `Views/Detail/PRRowView.swift` |
| `person.2` | `users` | `Views/Channel/ProjectChannelView.swift` |
| `person.3` | `users-round` | `Models/CommandPaletteItem.swift` |
| `person.3.fill` | `users-round` | `Models/ScheduleEvent.swift` |
| `person.badge.key` | `key` | `Views/Browser/BrowserPaneView.swift` |
| `person.fill` | `user` | `Views/Browser/BrowserPaneView.swift` |
| `photo` | `image` | `Views/Chat/PiPointGuardChatView.swift` |
| `photo.on.rectangle` | `images` | `apps/shared/AgentChat/ChatImagePicker.swift` |
| `plus` | `plus` | `Views/Agents/AgentsHubView.swift`, `Views/Chat/PiPointGuardChatView.swift`, `Views/PaneGrid/PaneTabBar.swift` (+3) |
| `plus.bubble` | `message-circle-plus` | `Views/Chat/ConversationSidebarView.swift` |
| `plus.circle` | `circle-plus` | `Views/Agents/SwarmCreationSheet.swift`, `Views/Sidebar/SidebarOutlineViewController+iOSCells.swift`, `Views/Sidebar/SidebarOutlineViewController.swift` (+1) |
| `point.3.connected.trianglepath.dotted` | `git-commit-horizontal` | `Views/Channel/ProjectChannelView.swift`, `Views/Detail/ReviewChangesView.swift` |
| `rectangle.dashed` | `square-dashed` | `Views/PaneGrid/PaneCellView.swift` |
| `rectangle.split.1x2` | `rows-2` | `Views/PaneGrid/PaneTabBar.swift` |
| `rectangle.split.2x1` | `columns-2` | `Views/PaneGrid/PaneTabBar.swift` |
| `rectangle.split.2x2` | `grid-2x2` | `Views/Detail/DetailView.swift`, `Views/Sidebar/SidebarOutlineViewController+iOS.swift`, `Views/Sidebar/SidebarOutlineViewController.swift` |
| `s.square` | `square-code` | `Models/EditorTab.swift` |
| `safari` | `compass` | `Models/PointGuardPlays.swift` |
| `server.rack` | `server` | `Models/EditorTab.swift` |
| `shield` | `shield` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `shield.checkered` | `shield` | `Views/Triggers/TriggerDetailView.swift` |
| `sidebar.left` | `panel-left` | `ContentView.swift`, `Views/Chat/ConversationSidebarView.swift`, `Views/Chat/PointGuardConversationLayout.swift` (+5) |
| `sidebar.right` | `panel-right` | `Views/Detail/DiffListView.swift`, `Views/Detail/WorkspaceFilesLayout.swift` |
| `square` | `square` | `Views/Sidebar/SidebarOutlineModel.swift` |
| `square.and.pencil` | `square-pen` | `Views/Chat/PiPointGuardChatView.swift` |
| `square.grid.2x2` | `layout-grid` | `Models/PointGuardPlays.swift` |
| `square.stack` | `square-stack` | `Views/Sidebar/SidebarOutlineViewController+iOS.swift`, `Views/Sidebar/SidebarOutlineViewController.swift` |
| `square.stack.3d.up` | `layers` | `Models/PointGuardPlays.swift` |
| `stop.fill` | `square` | `Views/Chat/PiPointGuardChatView.swift` |
| `swift` | `bird` | `Models/EditorTab.swift` |
| `terminal` | `terminal` | `Models/AgentVariant.swift`, `Models/EditorTab.swift`, `Views/ErrorViews.swift` (+2) |
| `text.alignleft` | `text-align-start` | `Views/Agents/AgentsHubView.swift`, `Views/Chat/PiPointGuardChatView.swift` |
| `text.bubble` | `message-square-text` | `Models/PointGuardPlays.swift`, `Models/ScheduleEvent.swift`, `Views/Chat/ConversationSidebarView.swift` |
| `text.cursor` | `text-cursor` | `Views/Triggers/TriggerDetailView.swift` |
| `tray` | `inbox` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `tray.full` | `inbox` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `waveform.path.ecg` | `activity` | `Models/PointGuardPlays.swift` |
| `wifi` | `wifi` | `Models/DeviceCatalog.swift` |
| `xmark` | `x` | `Views/Channel/ProjectChannelView.swift`, `Views/Chat/PiPointGuardChatView.swift`, `Views/ErrorViews.swift` (+2) |
| `xmark.circle` | `circle-x` | `Views/PaneGrid/PaneTabBar.swift` |
| `xmark.circle.fill` | `circle-x` | `Views/Detail/PRRowView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` |
| `xmark.octagon` | `octagon-x` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `xmark.rectangle` | `square-x` | `Views/PaneGrid/PaneTabBar.swift` |
