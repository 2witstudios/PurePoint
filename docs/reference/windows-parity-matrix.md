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
| `AppCommands.swift` | 421 | `ui/src/views/shell/appCommands.ts`, `ui/src/views/shell/MenuBar.tsx` (in-app menu bar in the title bar) | WIN-7.1 | ported | — |
| `Services/AppProof.swift` | 49 | — | — | excluded | Proves to a Mac's daemon that the app asks; Windows has no such message, and stays open (person-only-questions.md, section 6). |
| `Services/AppProofCheck.swift` | 29 | — | — | excluded | See `Services/AppProof.swift`. |
| `Services/ConversationEventCoalescer.swift` | 83 | — | — | excluded | macOS main-actor throttle for the conversation subscription stream (chat-lag Fix 1). Windows has no subscription transport: it polls `conversation_poll`, whose replies are already batches. |
| `Views/Simulator/SimPaneView.swift` | 51 | `ui/src/views/panegrid/PaneCellView.tsx` | WIN-7.4 | ported | — |
| `apps/shared/AgentChat/AgentChatApprovalCards.swift` | 750 | `ui/src/views/chat/AgentChatApprovals.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatApprovalModel.swift` | 492 | `ui/src/views/chat/AgentChatApprovals.tsx`, `ui/src/model/conversation.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatComposerBox.swift` | 426 | `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatComposerModel.swift` | 277 | `ui/src/model/agentChatComposer.ts`, `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatComputer.swift` | 115 | `ui/src/state/chatComputer.ts`, `ui/src/model/computerUse.ts` | WIN-8.16 | ported | HAND-5.7 |
| `apps/shared/AgentChat/AgentChatHeaderBar.swift` | 585 | `ui/src/views/chat/AgentChatHeader.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatHeaderModel.swift` | 225 | `ui/src/model/agentChatSession.ts`, `ui/src/views/chat/AgentChatHeader.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatReviewModel.swift` | 339 | `ui/src/model/agentChatReview.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatReviewViews.swift` | 278 | `ui/src/views/chat/AgentChatReview.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatScreen.swift` | 584 | `ui/src/views/chat/AgentChatView.tsx`, `ui/src/views/chat/AgentChatPlan.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatSessionViews.swift` | 732 | `ui/src/views/chat/AgentChatMore.tsx`, `ui/src/views/chat/AgentChatHeader.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTheme.swift` | 142 | `ui/src/theme/tokens.css`, `ui/src/views/chat/agentChat.css` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTranscriptModel.swift` | 720 | `ui/src/model/agentChatTranscript.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/KnownAgent.swift` | 41 | `ui/src/model/agentChatSession.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTranscriptViews.swift` | 1493 | `ui/src/views/chat/AgentChatTranscript.tsx`, `ui/src/views/chat/AgentChatCards.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTriggers.swift` | 84 | `ui/src/state/chatTriggers.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTriggersModel.swift` | 407 | `ui/src/model/agentChatTriggers.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatTriggersViews.swift` | 747 | `ui/src/views/chat/AgentChatTriggers.tsx`, `ui/src/views/triggers/TriggerFields.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/CommitChecksModel.swift` | 96 | `ui/src/protocol/generated/`, `ui/src/views/settings/SettingsCommitChecksView.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/TriggerTypes.swift` | 247 | `ui/src/protocol/generated/` | WIN-5.2 | ported | — |
| `apps/shared/AgentChat/AgentChatVirtualTranscript.swift` | 640 | — | — | excluded | macOS AppKit `NSTableView` viewport virtualization (feature-flagged under `PU_VIRTUAL_TRANSCRIPT` / `PP_virtualTranscript`); Windows uses React DOM rendering for `AgentChatTranscript.tsx`. |
| `apps/shared/AgentChat/AgentChatView.swift` | 111 | `ui/src/views/chat/AgentChatView.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentConversationControls.swift` | 164 | `ui/src/state/agentConversation.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatComposerInput.swift` | 113 | `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatComposerTextView.swift` | 617 | `ui/src/views/chat/AgentChatComposer.tsx`, `ui/src/views/chat/AgentChatApprovals.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatFuzzyMatch.swift` | 59 | `ui/src/model/agentChatComposer.ts`, `ui/src/views/palette/paletteFilter.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatImagePicker.swift` | 97 | `ui/src/services/attachmentImport.ts`, `ui/src/views/chat/AgentChatComposer.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/ChatRegexHighlighter.swift` | 220 | `ui/src/views/chat/ChatMarkdown.tsx`, `ui/src/services/codeHighlight.ts` | WIN-8.16 | ported | — |
| `apps/shared/AgentControl/AgentControlDomain.swift` | 1008 | — | — | excluded | The iPhone's and iPad's agent model over their `pu-device/3` session; Windows drives agents through its own daemon client. |
| `apps/shared/AgentControl/AgentControlModel.swift` | 977 | — | — | excluded | The iPhone's and iPad's agent model over their `pu-device/3` session; Windows drives agents through its own daemon client. |
| `apps/shared/AgentControl/AgentControlView+iOS.swift` | 392 | — | — | excluded | `+iOS` file: the agent terminal screen the iPhone and iPad share. Windows has its own terminal pane. |
| `apps/shared/AgentControl/AgentService.swift` | 105 | — | — | excluded | What the iPhone's and iPad's agent model asks of the mesh. Windows is a machine in the mesh, not a device (C45). |
| `apps/shared/AgentControl/AgentStateMigration.swift` | 63 | — | — | excluded | Moves the drafts and pins an iPhone or iPad saved per machine to the mesh, once. Windows never kept them that way. |
| `apps/shared/AgentControl/AgentTerminalView+iOS.swift` | 302 | — | — | excluded | `+iOS` file: the SwiftTerm terminal on UIKit for the shared agent screen. Windows has its own terminal pane. |
| `apps/shared/AgentControl/DeviceMachines.swift` | 760 | — | — | excluded | The agent model's requests as daemon requests over a `pu-device/3` session. Windows is a machine in the mesh, not a device (C45). |
| `apps/shared/AgentControl/MeshAgentControl.swift` | 85 | — | — | excluded | The phone's and tablet's mesh (`DeviceMesh`): a `pu-device/3` session driving the shared agent model. Windows is a machine in the mesh, not a device (C45). |
| `apps/shared/AgentControl/MeshSessionKeeper.swift` | 136 | — | — | excluded | Keeps the phone's or tablet's one `pu-device/3` session open and moves it between machines. Windows is a machine in the mesh, not a device (C45). |
| `apps/shared/AgentControl/PhoneConversation.swift` | 534 | — | — | excluded | The iPhone's and iPad's agent model over their `pu-device/3` session; Windows drives agents through its own daemon client. |
| `apps/shared/AgentControl/ScriptedDaemon.swift` | 97 | — | — | excluded | A made-up daemon for the iPhone's and iPad's demo and tests. Windows always has its own daemon. |
| `apps/shared/AgentControl/WorkspaceLayoutFile.swift` | 285 | — | — | excluded | Reads and changes a machine's saved workspaces from an iPhone or iPad. Windows owns the file itself (`ui/src/model/workspaceLayout.ts`). |
| `apps/shared/Browser/BrowserCanvas+iOS.swift` | 268 | — | — | excluded | `+iOS` file (iPad and iPhone touch and UIKit input). |
| `apps/shared/Browser/BrowserInput.swift` | 89 | `ui/src/model/browser.ts`, `ui/src/protocol/generated/` | WIN-5.2 | ported | Browser tab info and input events, moved from `Services/DaemonProtocol+Browser.swift`. |
| `apps/shared/ChatMarkdown/ChatMarkdown.swift` | 336 | `ui/src/model/chatMarkdown.ts` | WIN-9.6 | ported | — |
| `apps/shared/ChatMarkdown/ChatMarkdownView.swift` | 280 | `ui/src/views/chat/ChatMarkdown.tsx` | WIN-9.6 | ported | — |
| `apps/shared/ChatMarkdown/RenderPreview.swift` | 53 | — | — | excluded | Apple-only standalone SwiftUI/AppKit preview harness. |
| `apps/shared/Demo/DemoContent.swift` | 262 | — | — | excluded | The iPhone's and iPad's demo, for when no computer is connected. Windows always has its own daemon. |
| `apps/shared/Demo/DemoMachines.swift` | 559 | — | — | excluded | The iPhone's and iPad's demo, for when no computer is connected. Windows always has its own daemon. |
| `apps/shared/Demo/DemoViews+iOS.swift` | 57 | — | — | excluded | `+iOS` file: the demo bar the iPhone and iPad share. |
| `apps/shared/Notifications/NotificationService.swift` | 43 | — | — | excluded | iOS Notification Service Extension entry point. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/PushDevice.swift` | 143 | — | — | excluded | Push registration, settings and relay client. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/PushKeys.swift` | 52 | — | — | excluded | Preview key in the Apple Keychain. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/PushPayload.swift` | 88 | — | — | excluded | Opening sealed `pp1` push previews with CryptoKit. Windows is not an APNs push target: these are the iOS and iPad push client (PUSH-4.x). The daemon's push requests reach Windows only as generated protocol bindings. |
| `apps/shared/Notifications/checks/PushChecks.swift` | 43 | — | — | excluded | Standalone CI check for the Apple push sources (`check-push.sh`). |
| `apps/shared/Signing/PhoneConnectView.swift` | 122 | — | — | excluded | Answers that an iPhone or iPad signs for a PC with its Secure Enclave (HAND-5.3). A PC answers in the chat or in thirdhand’s own window, and signs nothing. |
| `apps/shared/Signing/PhoneConnecting.swift` | 181 | — | — | excluded | Answers that an iPhone or iPad signs for a PC with its Secure Enclave (HAND-5.3). A PC answers in the chat or in thirdhand’s own window, and signs nothing. |
| `apps/shared/Signing/SignedAnswering.swift` | 203 | — | — | excluded | Answers that an iPhone or iPad signs for a PC with its Secure Enclave (HAND-5.3). A PC answers in the chat or in thirdhand’s own window, and signs nothing. |
| `apps/shared/Signing/SignedQuestion.swift` | 258 | — | — | excluded | Answers that an iPhone or iPad signs for a PC with its Secure Enclave (HAND-5.3). A PC answers in the chat or in thirdhand’s own window, and signs nothing. |
| `apps/shared/Signing/SignedQuestionView.swift` | 182 | — | — | excluded | Answers that an iPhone or iPad signs for a PC with its Secure Enclave (HAND-5.3). A PC answers in the chat or in thirdhand’s own window, and signs nothing. |
| `apps/shared/Signing/SigningKeys.swift` | 159 | — | — | excluded | Answers that an iPhone or iPad signs for a PC with its Secure Enclave (HAND-5.3). A PC answers in the chat or in thirdhand’s own window, and signs nothing. |
| `ContentView.swift` | 405 | `ui/src/views/shell/ContentView.tsx`, `ui/src/views/shell/bootstrap.ts`, `ui/src/views/shell/sidebarWidth.ts` | WIN-7.1 | ported | — |
| `Models/AgentSignalPendingTaps.swift` | 21 | `ui/src/model/agentSignalPendingTaps.ts` | WIN-7.7 | ported | — |
| `Models/AgentSignalPolicy.swift` | 59 | `ui/src/model/agentSignalPolicy.ts` | WIN-7.7 | ported | — |
| `Models/AgentSignalRouting.swift` | 59 | `ui/src/model/agentSignalRouting.ts` | WIN-7.7 | ported | — |
| `Models/AgentSignalSnapshot.swift` | 85 | `ui/src/model/agentSignalSnapshot.ts` (`AgentModel.signalPresentation` is `agentSignalPresentation` in `ui/src/model/workspaceModel.ts`) | WIN-7.7 | ported | — |
| `Models/AgentStatus.swift` | 48 | `ui/src/model/agentStatus.ts` | WIN-6.0 | ported | — |
| `Models/AgentVariant.swift` | 73 | `ui/src/model/agentVariant.ts` | WIN-6.6 | ported | — |
| `Models/ChatMessage.swift` | 56 | `ui/src/model/content.ts` | WIN-8.16 | ported | — |
| `Models/CommandPaletteItem.swift` | 229 | `ui/src/model/commandPalette.ts` | WIN-6.6 | ported | — |
| `Models/ContentBlockSplitter.swift` | 81 | `ui/src/model/content.ts` | WIN-8.16 | ported | — |
| `Models/Conversation.swift` | 47 | `src-tauri/src/conversations/model.rs` | WIN-8.12 | ported | — |
| `Models/Definitions.swift` | 161 | `ui/src/model/library.ts` | WIN-8.7 | ported | — |
| `Models/DiffModel.swift` | 180 | `ui/src/model/diff.ts` (review data types are `ui/src/services/git.ts`, decoded in Rust by WIN-8.1) | WIN-6.0 | ported | — |
| `Models/EditorTab.swift` | 142 | `ui/src/model/editorTab.ts` (`EditorTab`, `editorLanguageIcon`), `ui/src/model/editorLanguage.ts` (`detect`) | WIN-8.5 | ported | — |
| `Models/FileNode.swift` | 38 | `ui/src/model/fileNode.ts` (immutable nodes, rebuilt each refresh; path helpers) | WIN-8.4 | ported | — |
| `Models/KeyBinding+iOS.swift` | 128 | — | — | excluded | `+iOS` file (iPad build only) |
| `Models/KeyBinding+macOS.swift` | 45 | — | — | excluded | Corrects Mac shortcuts saved by the character Shift gives, from the Mac's keyboard layouts. Windows saves the physical key (`event.code`), which Shift doesn't change. |
| `Models/KeyBinding.swift` | 449 | `ui/src/model/keyBinding.ts` | WIN-6.7 | ported | — |
| `Models/LibraryList.swift` | 134 | `ui/src/model/library.ts`, `ui/src/views/library/LibraryList.tsx`, `ui/src/views/library/library.css` | WIN-8.7 | ported | — |
| `Models/MachinesPage.swift` | 548 | `ui/src/model/machinesPage.ts` | WIN-9.5 | ported | V5: what Machines & devices says; the shared `docs/reference/fixtures/machines-page` table |
| `Models/MachineUpdates.swift` | 238 | `ui/src/model/machineUpdate.ts`, `ui/src/services/machineUpdates.ts` | WIN-9.5 | ported | MESH-ADMIN: what a machine's page says about updating it, and following the update; the shared `docs/reference/fixtures/machine-update` table |
| `Models/UpstreamStatus.swift` | 54 | `ui/src/model/upstreamStatus.ts` (`upstream` on `ProjectIdentity`, read by `identityFromWire` in `ui/src/model/projectGroup.ts`) | WIN-6.5 | ported | C16: the wire form. The generated `UpstreamStatus` is read leniently (`upstreamFromWire`). |
| `Models/LocationPicker.swift` | 202 | `ui/src/model/locationPicker.ts` (the C6 flags and `worktree_fetch_failed` shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; the per-project default from the hub-side settings in `ui/src/model/projectSettings.ts`; the picker, fetch-first create and failure in `AppState.beginNewWorktree`, `showWorktreeFetchFailure` and `ProjectState.createWorktreeFetchFirst`) | WIN-6.5 | ported | MESH-PROJ.5. The C6 wire fields are hand-written until the daemon lane generates them (protocol 24). |
| `Models/Machine.swift` | 16 | `ui/src/model/machine.ts` (a mesh member's ID and name) | WIN-8.14 | ported | — |
| `Models/MachineCheckoutSnapshot.swift` | 163 | `ui/src/state/machineCheckoutSnapshotStore.ts` (seeded and saved by `ui/src/state/machineState.ts`) | WIN-6.5 | ported | MESH-TREE.1 (#449 ruling): each machine's last report seeds greyed rows at launch. Windows keeps it in localStorage (`purepoint.machineCheckouts`) rather than UserDefaults, and a seeded worktree reads `active` (the wire has no neutral status). |
| `Models/ManifestModel.swift` | 100 | `ui/src/protocol/generated/` (replaced by generated types; Swift's lenient decoding in `ui/src/services/daemonConnection.ts`) | WIN-6.0 | ported | — |
| `Models/MeshDeviceCatalog.swift` | 239 | `ui/src/model/meshDeviceCatalog.ts` | WIN-9.5 | ported | MESH-APP (C44): the device list's mesh rows, pure until `SubscribeMesh` lands; the shared `docs/reference/fixtures/mesh-devices` table |
| `Models/MeshDeviceJoin.swift` | 300 | `ui/src/model/meshDeviceJoin.ts` | WIN-9.5 | ported | MESH-APP (C46, rulings 28 and 31): the invite, the pending joins from `SubscribeMesh`, the fingerprint and the words; the shared `docs/reference/fixtures/mesh-device-join` table |
| `Models/MeshDeviceText.swift` | 73 | `ui/src/model/meshDeviceText.ts` | WIN-9.5 | ported | MESH-APP (C44): Settings › Machines & devices' words for a mesh row, the same strings |
| `Models/MeshAddressRule.swift` | 108 | — | — | excluded | The phones' and iPads' mesh address rule (LANP-1). Nothing in the Windows app connects to such an address. |
| `Models/MeshDeviceKeys.swift` | 71 | — | — | excluded | The device's key arrangement (C45, ruling 20): outcome A or B2 and B2's `device_proof` line (ruling 34). Windows is a machine and never holds a `d-` device key (C45/C46). |
| `Models/MeshDeviceWire.swift` | 58 | — | — | excluded | The phone's check of a machine (C45): its certificate against the pinned root and the cached policy, and the newer-policy notice. Windows is a machine; it never dials as a `d-` device (C45/C46). |
| `Models/MeshMembership.swift` | 180 | — | — | excluded | What an enrolled phone or tablet keeps of its mesh (C45, C46): the approval, the invite's routes, the roster's machines and the key mode read from its certificate. Windows is a machine and never joins as a `d-` device (C45/C46). |
| `Models/MeshEnrollment.swift` | 504 | — | — | excluded | The phone's side of pu-enroll/1 (C46): its device key, signed join request and the checks on the machine's certificate and the approved bundle. Windows is a machine and never enrols as a `d-` device (C45/C46). |
| `Models/MeshAdminList.swift` | 69 | `ui/src/model/meshAdminList.ts` | WIN-9.5 | ported | MESH-ISSUE.23: the admins a daemon lists, and naming several machines |
| `Models/MeshAdmins.swift` | 400 | `ui/src/model/meshAdmins.ts`, `ui/src/views/settings/AdminDialogs.tsx` (the check) | WIN-9.5 | ported | MESH-ISSUE.23: roles, who can make or stop an admin, and who stays one when the recovery key is used |
| `Models/MeshErrors.swift` | 159 | `ui/src/model/meshErrors.ts` | WIN-9.5 | ported | MESH-APP (C43): the shared `docs/reference/fixtures/mesh-errors` table |
| `Models/MeshGrants.swift` | 328 | `ui/src/model/meshGrants.ts`, `ui/src/services/meshStream.ts` (effective grants per mesh machine, admin requests), `ui/src/views/settings/MachineDetail.tsx`, `ui/src/views/settings/MeshDialogs.tsx` | WIN-9.5 | ported | MESH-APP (C42–C44, rulings 16–17): presets, greying, grant and ungrant requests, Grant… on a refusal; the shared `docs/reference/fixtures/mesh-grants` table |
| `Models/MeshInvite.swift` | 265 | — | — | excluded | The device's invite parser (C46, `docs/reference/fixtures/mesh-invite`). Windows is a machine and never enrols as a `d-` device (C45/C46); the machine mints invites in pu-core. |
| `Models/MeshMachines.swift` | 438 | `ui/src/model/meshMachines.ts`, `src-tauri/src/daemon/mesh.rs` (the virtual socket path, the probe) | WIN-9.5 | ported | MESH-APP (C41): roster machines as machines; macOS keys them by a UUID derived from the member ID, Windows by the member ID itself; R14 merge by `Health.machine_id` |
| `Models/MeshNames.swift` | 33 | `ui/src/model/meshName.ts` | WIN-9.5 | ported | MESH-NAME: a machine's name (its roster name; outside a mesh this Mac's own, this PC's host name) and Rename…'s check; the shared `docs/reference/fixtures/mesh-grants` `nameCases` |
| `Models/MeshModels.swift` | 203 | `ui/src/model/machineAddress.ts` | WIN-9.5 | ported | MESH-APP (C43 Labels, C28): the `<machine>:<id>` grammar, resolution order and roster-name rule over `docs/reference/fixtures/machine-address`. `MeshMemberID` (a device deriving its `d-` ID) is device-only. |
| `Models/MeshRefusals.swift` | 61 | `ui/src/model/meshErrors.ts` | WIN-9.5 | ported | MESH-APP (C43): a refusal's text with the machine it is about, by roster name. Split from `MeshMachines.swift` so the iPhone compiles it. |
| `Models/OwnTools.swift` | 521 | `ui/src/model/ownTools.ts` | WIN-8.7 | ported | — |
| `Models/PRModel.swift` | 33 | `ui/src/model/pr.ts` (`PullRequestInfo` from `ui/src/services/git.ts`) | WIN-6.0 | ported | — |
| `Models/OpenAtComputerModel.swift` | 218 | `ui/src/model/openAtComputer.ts` (the C5 request and reply shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; the machines offered, the clone, the refresh and the pinned selection in `AppState.openAtTargets`, `suggestCloneDir`, `cloneProject` and `cancelClone`) | WIN-6.5 | ported | MESH-PROJ.4. The C5 wire types are hand-written until the daemon lane generates them (protocol 24); the clone's frames come through the backend's streamed request (`backendStreamRequester`, the default `cloneStreams`); placement requests go only to a daemon at `PROJECT_PLACEMENT_PROTOCOL` (24) or later. |
| `Models/PublishProjectModel.swift` | 107 | `ui/src/model/publishProject.ts` (the C4 request and result shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; sent and applied by `AppState.publishProject`, which carries the project's order, closed row and selection from its `l-` ID to its `p-` ID) | WIN-6.5 | ported | MESH-PROJ.3. The C4 wire types are hand-written until the daemon lane generates them (protocol 24). |
| `Models/Roles.swift` | 187 | `ui/src/model/roles.ts` | WIN-6.6 | ported | — |
| `Models/ProjectGroup.swift` | 397 | `ui/src/model/projectGroup.ts` (identity decoding, locations, grouping, order and the expansion migration; the order is the hub-side one, sent by `ui/src/state/appState.ts` (MESH-PROJ.6)) | WIN-6.5 | ported | MESH-PROJ.2, MESH-TREE.1, MESH-TREE.2. The Windows sidebar has no location filter. |
| `Models/ProjectIdentity.swift` | 108 | `ui/src/model/projectGroup.ts` (identity decoding, locations, grouping, order and the expansion migration; the order is the hub-side one, sent by `ui/src/state/appState.ts` (MESH-PROJ.6)) | WIN-6.5 | ported | MESH-PROJ.1: a checkout's git identity. Split from `ProjectGroup.swift` so the iPhone compiles it. |
| `Models/ProjectKey.swift` | 159 | `ui/src/model/projectKey.ts` | WIN-6.5 | ported | — |
| `Models/ProjectOrder.swift` | 67 | `ui/src/model/projectOrder.ts` | WIN-6.5 | ported | — |
| `Models/ProjectSettings.swift` | 106 | `ui/src/model/projectSettings.ts` (followed by `MeshFollower` in `ui/src/services/meshStream.ts`, sent by `ui/src/state/appState.ts`) | WIN-6.5 | ported | MESH-PROJ.6: the hub-side project order and last locations, from `SubscribeMesh`. |
| `Models/SidebarItem.swift` | 136 | `ui/src/model/sidebarItem.ts` | WIN-6.5 | ported | — |
| `Models/StreamEvent.swift` | 122 | `src-tauri/src/conversations/stream_event.rs` | WIN-8.12 | ported | — |
| `Models/Workspace.swift` | 594 | `ui/src/model/workspace.ts`, `ui/src/model/paneSplit.ts` (the tree operations it uses) | WIN-6.1 | ported | — |
| `Models/WorkspaceModel.swift` | 73 | `ui/src/model/workspaceModel.ts` | WIN-6.1 | ported | — |
| `Models/WorktreePlacement.swift` | 76 | `ui/src/model/locationPicker.ts` (the C6 flags and `worktree_fetch_failed` shapes in `ui/src/services/subscriptions.ts`, decoded by `ui/src/services/daemonConnection.ts`; the per-project default from the hub-side settings in `ui/src/model/projectSettings.ts`; the picker, fetch-first create and failure in `AppState.beginNewWorktree`, `showWorktreeFetchFailure` and `ProjectState.createWorktreeFetchFirst`) | WIN-6.5 | ported | MESH-PLACE: a failed base fetch and a project's checkouts by machine. Split from `LocationPicker.swift` so the iPhone compiles it. |
| `PerfFixture.swift` | 294 | — | — | excluded | Debug-only macOS perf UI-test fixture (PERF-MEASURE-2); Windows has its own perf marks and test fixtures. |
| `Platform/AppActivity+iOS.swift` | 104 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/AppKitShims+iOS.swift` | 81 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/AppLifecycleHooks.swift` | 27 | `ui/src/services/appLifecycle.ts` (Open Project defaults to the folder picker, `ui/src/services/dialog.ts`; reveal and open-in-default-app are `ui/src/services/opener.ts`; `scenePhaseChanged` and `presentPalette` are iPad-only) | WIN-8.15 | ported | — |
| `Platform/HSplitView+iOS.swift` | 25 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/LocalFilePresenter+iOS.swift` | 113 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/MacControlStyles+iOS.swift` | 299 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/MacTextStyles+iOS.swift` | 22 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/NSApplication+iOS.swift` | 39 | — | — | excluded | `+iOS` file (iPad build only) |
| `Platform/PlatformTypes.swift` | 28 | `ui/src/model/platformTypes.ts` | WIN-6.0 | ported | — |
| `PurePointiPadApp.swift` | 95 | — | — | excluded | Whole-file `#if os(iOS)` (iPad app entry point) |
| `Services/AgentSignalNotifications.swift` | 173 | `ui/src/services/agentSignalNotifications.ts` (AppState glue in `ui/src/state/appState.ts`), `src-tauri/src/taskbar.rs` (taskbar overlay badge); toasts through `tauri-plugin-notification`, routed when the window next gains focus (the plugin delivers no toast click on Windows desktop) | WIN-7.7 | ported | — |
| `Services/AttachmentUpload.swift` | 102 | `ui/src/services/attachmentUpload.ts` (Command-only paste is Ctrl-only) | WIN-9.7 | ported | — |
| `Services/CLIInstaller.swift` | 215 | `src-tauri/src/installer/cli.rs`, `src-tauri/src/installer/user_path.rs`, `src-tauri/src/installer/mod.rs`, `ui/src/services/installer.ts` | WIN-10.1 | ported | — |
| `Services/ChatSyntaxHighlighting.swift` | 50 | — | — | excluded | CHAT-3.1: injects tree-sitter into the shared chat code view (`apps/shared/AgentChat`); Windows chat code is highlighted in its own port (CHAT epic, not a WIN leaf) |
| `Services/CheckForUpdatesViewModel.swift` | 25 | `src-tauri/src/updater.rs` (tauri-plugin-updater; the daemon stops before the installer runs), `ui/src/services/updater.ts`, `ui/src/state/updaterStore.ts`, `ui/src/views/shell/UpdateDialog.tsx` (Sparkle's update window as an in-app dialog, and the About status) | WIN-10.3 | ported | — |
| `Services/AppUpdateRegistration.swift` | 180 | `src-tauri/src/remote_update.rs` | WIN-10.3 | ported | MESH-ADMIN: offers the app to its daemon as what installs updates |
| `Services/DaemonIntroduction.swift` | 156 | — | — | excluded | XPC to thirdhand on a Mac. |
| `Services/DaemonProcess.swift` | 129 | — | — | excluded | Audit tokens and a suspended start are macOS's; `src-tauri/src/daemon/lifecycle.rs` starts the daemon there. |
| `Services/ReplyDeadline.swift` | 45 | — | — | excluded | Swift concurrency helper: a time limit on one reply, for Mac, iPad and iPhone |
| `Services/RequestedUpdate.swift` | 356 | `src-tauri/src/remote_update.rs` | WIN-10.3 | ported | MESH-ADMIN: installs the update another machine asked for and reports each phase |
| `Services/UpdateUserDriver.swift` | 241 | `src-tauri/src/updater.rs` | WIN-10.3 | ported | MESH-ADMIN: Sparkle's steps, shown to the person or answered by a requested update; tauri-plugin-updater asks nothing by itself |
| `Services/FirstWindow.swift` | 42 | — | — | excluded | Holds Sparkle's question back until SwiftUI has opened its window; tauri-plugin-updater asks nothing by itself |
| `Services/ClaudeConversationIndex.swift` | 497 | `src-tauri/src/conversations/claude.rs`, `src-tauri/src/conversations/util.rs`, `ui/src/services/conversations.ts` | WIN-8.12 | ported | — |
| `Services/ClaudeProcess.swift` | 175 | — | — | excluded | DEC-11: legacy chat; nothing constructs it (its only caller, `State/ChatState.swift`, was deleted in CHAT-3.1, which moved `ClaudeProcessProvider` here) and only `ClaudeProcessTests` uses it |
| `Services/CodexConversationIndex.swift` | 160 | `src-tauri/src/conversations/codex.rs` | WIN-8.12 | ported | — |
| `Services/DaemonAttachSession.swift` | 354 | `src-tauri/src/attach/session.rs`, `src-tauri/src/attach/mod.rs`, `ui/src/services/attach.ts` | WIN-5.4 | ported | — |
| `Services/DaemonClient.swift` | 138 | `src-tauri/src/daemon/client.rs`, `src-tauri/src/daemon/relay.rs`, `ui/src/services/daemon.ts` | WIN-5.3 | ported | — |
| `Services/DaemonClient+Endpoint.swift` | 36 | `src-tauri/src/daemon/client.rs`, `src-tauri/src/daemon/relay.rs`, `ui/src/services/daemon.ts` | WIN-5.3 | ported | Which transport a socket path names. Split from `DaemonClient.swift` so the iPhone compiles the client without it. |
| `Services/DaemonCompatibility.swift` | 154 | `src-tauri/src/daemon/compatibility.rs`, `src-tauri/src/daemon/lifecycle.rs` | WIN-5.3 | ported | — |
| `Services/DaemonConnection.swift` | 80 | `ui/src/services/daemonConnection.ts` | WIN-6.0 | ported | — |
| `Services/DaemonConversationSubscription.swift` | 85 | `ui/src/state/agentConversation.ts` | WIN-8.16 | ported | Windows polls revisions with bounded reads and resyncs after a gap. |
| `Services/DaemonWorkspaceSubscription.swift` | 138 | `src-tauri/src/subscriptions/workspace.rs`, `ui/src/state/appState.ts` (`handleWorkspaceEvent`), `ui/src/state/workspaceRegistry.ts` (`applyWorkspaceCommand`) | WIN-6.4 | ported | WIN-5.5 ported the stream (`workspace.rs`: same backoff, 20 retries; `workspace-event {projectRoot, requestId, caller, workspace, command}`); answers go back on the same connection through `subscriptions_answer_workspace`. WIN-6.4: `AppState.handleWorkspaceEvent` applies each event to the registry for the project it names and sends the answer, as the Swift subscription does. Every command, the placement rule and the split guard are tested in `ui/src/state/workspaceCommands.test.ts`. |
| `Services/DaemonLifecycle.swift` | 285 | `src-tauri/src/daemon/lifecycle.rs` | WIN-5.3 | ported | — |
| `Services/DaemonProjectsSubscription.swift` | 69 | `src-tauri/src/subscriptions/projects.rs`, `ui/src/services/subscriptions.ts` | WIN-5.5 | ported | 0.5 s doubling to 10 s, never gives up; `projects-changed {projects}`; `subscriptions_start_projects` ensures the daemon first (`followLocalProjects`) |
| `Services/DebugLaunchArguments+iOS.swift` | 132 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/MeshDeviceSession.swift` | 425 | — | — | excluded | The phone's `pu-device/3` dialer over Network.framework (C45, C47 route race) and its Secure Enclave keychain. Windows is a machine and never dials as a `d-` device (C45/C46). |
| `Services/DeviceMux.swift` | 551 | — | — | excluded | The device's side of the `pu-device/3` mux (MACH-013). The mesh's own links multiplex in Rust (`crates/pu-transport`), and Windows never dials as a `d-` device (C45/C46). |
| `Services/MeshDeviceConnection.swift` | 367 | — | — | excluded | The phone's and tablet's one `pu-device/3` session at a time: open, reopen, state, grants, newer-policy notice, background close. Windows never dials as a `d-` device (C45/C46). |
| `Services/MeshEnrollClient.swift` | 476 | — | — | excluded | The phone's pu-enroll/1 client over Network.framework (C46, C47 route race). Windows is a machine and never enrols as a `d-` device (C45/C46). |
| `Services/MeshMembershipModel.swift` | 210 | — | — | excluded | The phone's and tablet's join (scan, pending with fingerprint, resume, leave) and session opening (C46, rulings 20 and 28). Windows is a machine and never enrols as a `d-` device (C45/C46). |
| `Services/MeshSubscription.swift` | 65 | `src-tauri/src/subscriptions/mesh.rs`, `ui/src/services/meshStream.ts` | WIN-9.5 | ported | MESH-APP (C44): raw `MeshFrame` lines, `mesh-changed`; followed for the app's lifetime (R18: one stream, no polling) |
| `Services/DaemonProtocol+Browser.swift` | 189 | `ui/src/protocol/generated/` | WIN-5.2 | ported | Browser operations and events use generated protocol types. |
| `Services/DaemonProtocol+Triggers.swift` | 114 | `ui/src/protocol/generated/` | WIN-5.2 | ported | Trigger, preset and commit check requests use generated protocol types. |
| `Services/DaemonProtocol+Workspace.swift` | 243 | `ui/src/protocol/generated/` | WIN-5.2 | ported | Workspace commands, answers and snapshots use generated protocol types. |
| `Services/DaemonProtocol.swift` | 2091 | `ui/src/protocol/generated/` (from pu-core via ts-rs; drift-checked in CI) | WIN-5.2 | ported | — |
| `Services/DaemonStatusSubscription.swift` | 143 | `src-tauri/src/subscriptions/status.rs`, `ui/src/services/subscriptions.ts` | WIN-5.5 | ported | Per project root; 0.5 s doubling to 5 s, an `error` reply retried up to 30 s apart for as long as the project is followed, `subscription-state` `daemon_lost` on a dropped stream or the 4th failure; `status-event` carries the raw payload (AgentModel mapping goes with WIN-6.0); no iOS foreground handling |
| `Services/DaemonTransport.swift` | 197 | `src-tauri/src/daemon/client.rs` (replaces the Swift transport), `ui/src/services/daemonConnection.ts` (`DaemonTransport` seam, `DaemonRequester` per endpoint) | WIN-6.0 | ported | — |
| `Services/DaemonWorkspaceService.swift` | 73 | `ui/src/services/workspaceService.ts` | WIN-6.0 | ported | — |
| `Services/FileIOService.swift` | 175 | `ui/src/services/fileHost.ts` (reads, binary detection, conditional writes; local and daemon), `src-tauri/src/files/text.rs` (`fs_read_document`) (remote Open Local Copy not ported) | WIN-8.5 | ported | — |
| `Services/FileIndex.swift` | 52 | `src-tauri/src/files/index.rs`, `ui/src/services/fileIndex.ts` | WIN-6.6 | ported | — |
| `Services/FileTreeWatcher.swift` | 96 | `src-tauri/src/watchers/file_tree.rs` | WIN-5.6 | ported | One recursive `notify` watch per root (not one source per expanded dir), skipping `FileTreeState` hidden names; `file-tree-changed {root, paths}` via `ui/src/services/watchers.ts` |
| `Services/GitService.swift` | 891 | `src-tauri/src/git/{service,review,pr,patch,runner,model,commands}.rs`, `ui/src/services/git.ts` | WIN-8.1 | ported | — |
| `Services/HotkeyMonitor+iOS.swift` | 136 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/HotkeyMonitor.swift` | 49 | `ui/src/services/hotkeys.ts` (one window `keydown` handler runs every action, menu commands included; bubble phase, so a control that handled a key keeps it; WebView2 browser keys and zoom off in every build, `src-tauri/src/webview.rs`) | WIN-7.6 | ported | — |
| `Services/LaunchAtLogin.swift` | 53 | `ui/src/services/launchAtLogin.ts`, `src-tauri/src/launch_at_login.rs` | WIN-8.11 | ported | HAND-ISSUE.17: Windows' Run value instead of macOS's login items |
| `Services/LaunchSnapshot.swift` | 185 | — | — | excluded | PERF-LAUNCH-1: macOS-only launch perf path that draws the last session from the local daemon's files before it answers; Windows has its own startup perf work |
| `Services/MachineConnection.swift` | 220 | `src-tauri/src/daemon/mesh.rs` and `machine.rs` (`health` probe through the mesh), `ui/src/services/machines.ts` (`MachineConnection` supervision) | WIN-8.14 | ported | — |
| `Services/MachineConnectivity.swift` | 63 | `src-tauri/src/daemon/gate.rs`, `src-tauri/src/subscriptions/status.rs` | WIN-8.14 | ported | — |
| `Services/MachineNetworkWatcher.swift` | 86 | `ui/src/services/networkMonitor.ts`, `ui/src/services/machines.ts` | WIN-8.14 | ported | — |
| `Services/ManifestWatcher.swift` | 116 | `src-tauri/src/watchers/manifest.rs` | WIN-5.6 | ported | Watches `.pu` by name, 50 ms debounce, one event per rename burst; `manifest-changed {projectRoot}`; WIN-3.13 release in `watchers/mod.rs` |
| `Services/MarkdownHTMLRenderer.swift` | 245 | `ui/src/services/markdownHtml.ts` (page adds a no-script CSP) | WIN-8.6 | ported | — |
| `Services/MeshMachineConnection+iOS.swift` | 151 | — | — | excluded | `+iOS` file: a mesh machine's row over the iPad's own mesh session. Windows reaches mesh machines through its daemon. |
| `Services/MeshMachineSessions+iOS.swift` | 57 | — | — | excluded | `+iOS` file: the iPad's one mesh session, shared by everything that reaches a mesh machine |
| `Services/NSView+Constraints+iOS.swift` | 18 | — | — | excluded | `+iOS` file (iPad build only) |
| `Services/NSView+Constraints.swift` | 18 | `ui/src/views/shell/layout.css` (CSS layout replaces Auto Layout pinning) | WIN-7.1 | ported | — |
| `Services/OpenCodeConversationIndex.swift` | 116 | `src-tauri/src/conversations/opencode.rs` | WIN-8.12 | ported | — |
| `Services/ProjectHost.swift` | 736 | `src-tauri/src/git/host.rs` (`GitExec` daemon client wired by WIN-5.3; directory watchers live with `watchers/` and `subscriptions/`) | WIN-8.1 | ported | — |
| `Services/PurePointApplicationDelegate.swift` | 34 | — | — | excluded | macOS application delegate: installs the notification responder and the CLI before the first window; Windows does both in its Tauri setup. |
| `Services/PushRegistrar+iOS.swift` | 209 | — | — | excluded | `+iOS` file (iPad push registration, PUSH-4.1) |
| `Services/ReconnectBackoff.swift` | 53 | `ui/src/model/machineConnectionPolicy.ts` | WIN-8.14 | ported | — |
| `Services/ShellUtilities.swift` | 15 | `ui/src/model/shellEscape.ts`, `src-tauri/src/conversations/util.rs` (`parse_json_line`) | WIN-6.0 | ported | — |
| `Services/SignInReturn.swift` | 199 | `ui/src/services/signIn.ts`, `src-tauri/src/sign_in.rs`, `crates/pu-transport/src/sign_in.rs` | WIN-8.7 | ported | — |
| `Services/SyntaxHighlightManager.swift` | 513 | `ui/src/services/syntaxHighlight.ts` (CodeMirror grammars from `codeHighlight.ts` for every tree-sitter language, plus C and Java) | WIN-8.5 | ported | — |
| `Services/TerminalFeed.swift` | 86 | — | — | excluded | PERF-NAV-2/6: buffers a Mac/iPad SwiftTerm pane's output off the main thread and feeds it once per frame; xterm.js on Windows already batches `write()` into animation frames and draws hidden terminals lazily |
| `Services/TextHost.swift` | 78 | `ui/src/state/definitionSession.ts` | WIN-8.7 | ported | — |
| `Services/TranscriptParser.swift` | 222 | `src-tauri/src/conversations/transcript.rs` | WIN-8.12 | ported | — |
| `Services/UnixSocketTransport.swift` | 204 | `src-tauri/src/daemon/client.rs` (pu-transport named pipe) | WIN-6.0 | ported | — |
| `Services/WorkspaceService.swift` | 13 | `ui/src/services/workspaceService.ts` | WIN-6.0 | ported | — |
| `Services/WorktreeWatcher.swift` | 69 | `src-tauri/src/watchers/worktree.rs` | WIN-5.6 | ported | Same metadata paths (`.git`, HEAD, index, packed-refs, refs), 500 ms debounce; `worktrees-changed {worktreePath}` |
| `State/AgentConfigState.swift` | 243 | `ui/src/state/agentConfigState.ts` (added agents are the store's `addedAgents`, not a static) | WIN-8.7 | ported | — |
| `State/AgentIndex.swift` | 51 | — | — | excluded | SwiftUI Observation granularity for panes (PERF-NAV-1); the Windows UI has its own state store and render scoping |
| `State/AgentConversation+Composer.swift` | 57 | `ui/src/views/chat/AgentChatComposer.tsx`, `ui/src/views/chat/AgentChatView.tsx` | WIN-8.16 | ported | — |
| `State/AgentConversation+Signing+iOS.swift` | 5 | — | — | excluded | `+iOS` file (iPad build only) |
| `State/AgentConversation.swift` | 227 | `ui/src/state/agentConversation.ts`, `ui/src/model/agentChatSession.ts` | WIN-8.16 | ported | — |
| `State/AppState+LibraryScope+iOS.swift` | 132 | — | — | excluded | `+iOS` file (iPad build only) |
| `State/AppState+Machines.swift` | 89 | `ui/src/views/settings/MachinesView.tsx` | WIN-9.5 | ported | V5: the rows of the list, read from the roster, the mesh stream and the live sessions |
| `State/AppState+Mesh.swift` | 470 | `ui/src/services/meshStream.ts` (`MeshFollower`), `ui/src/state/machineState.ts` (`TauriMachineDirectory`) | WIN-9.5 | ported | MESH-APP (C41, C44): the roster read at start, on each snapshot and on an event for an unlisted member; mesh machines merged into the machines list |
| `State/AppState.swift` | 1728 | `ui/src/state/appState.ts` | WIN-6.0 | ported | — |
| `State/BrowserSession.swift` | 460 | `ui/src/state/browserSession.ts`, `src-tauri/src/browser/session.rs` | WIN-7.4 | ported | Reconnection and stream ownership apply to the existing Windows remote browser client. |
| `State/CommandPaletteOpenCoordinator.swift` | 18 | `ui/src/state/commandPaletteOpenCoordinator.ts` | WIN-6.6 | ported | — |
| `State/ComputerRolesState.swift` | 91 | `ui/src/views/settings/SettingsComputerRoles.tsx`, `ui/src/model/computerUse.ts` | WIN-8.11 | ported | HAND-5.7 |
| `State/ComputerUseState.swift` | 95 | `ui/src/views/settings/SettingsComputerUseView.tsx`, `ui/src/model/computerUse.ts` | WIN-8.11 | ported | HAND-5.7 |
| `State/DefinitionSession.swift` | 326 | `ui/src/model/library.ts`, `ui/src/state/definitionSession.ts` | WIN-8.7 | ported | — |
| `State/DefinitionsState.swift` | 255 | `ui/src/state/definitionsState.ts` | WIN-8.7 | ported | — |
| `State/DiffState.swift` | 281 | `ui/src/state/diffState.ts` | WIN-6.0 | ported | — |
| `State/EditorState.swift` | 309 | `ui/src/state/editorState.ts` (every save conditional, local too; `OpenEditors` is the registry's file tab sessions) | WIN-8.5 | ported | — |
| `State/FileTabStore.swift` | 62 | `ui/src/state/workspaceRegistry.ts` | WIN-6.2 | ported | — |
| `State/FileTreeState.swift` | 208 | `ui/src/state/fileTreeState.ts`, `ui/src/services/fileHost.ts` (local: `src-tauri/src/files/tree.rs` `fs_list_dir` with `git check-ignore`; remote: daemon `fs_list`; remote watching is a 5 s poll while active) | WIN-8.4 | ported | — |
| `State/KeyBindingState.swift` | 138 | `ui/src/state/keyBindingStore.ts` | WIN-6.7 | ported | — |
| `State/LRUCache.swift` | 42 | — | — | excluded | macOS-only switch-latency cache (PERF-NAV-3/4). The Windows UI has no per-root Files or review cache yet; a port would be a separate Windows task. |
| `State/LibraryState.swift` | 534 | `ui/src/state/libraryState.ts`, `ui/src/state/skillFiles.ts` | WIN-8.7 | ported | — |
| `State/MachineConnectionLog.swift` | 77 | `ui/src/model/machineConnectionPolicy.ts`, `ui/src/state/machineState.ts` | WIN-8.14 | ported | — |
| `State/MachineHomeState.swift` | 20 | `ui/src/state/machineHome.ts` | WIN-8.14 | ported | Home discovery and Git project registration |
| `State/MachineState+OpenProject.swift` | 67 | `ui/src/state/machineStateOpenProject.ts` (with `fsBrowseRequest`; the picker is `ui/src/state/remoteFolderBrowser.ts`, `ui/src/views/sidebar/RemoteFolderPicker.tsx`) | WIN-8.14 | ported | — |
| `State/MachineState.swift` | 706 | `ui/src/state/machineState.ts` (`LiveMachineState`, `TauriMachineDirectory`; the project list is polled, not streamed) | WIN-8.14 | ported | — |
| `State/OptimisticAgents.swift` | 208 | — | — | excluded | PERF-AG-1 follow-up: Windows has the same gap, a spawn or kill waits for the daemon before the sidebar shows it. Port to `ui/src/state/optimisticAgents.ts` beside `projectState.ts` (PERF epic, not a WIN leaf) |
| `State/PointGuardCleanup.swift` | 61 | — | — | excluded | Launch deletes what Point Guard saved on a Mac or iPad before it was removed. The Windows app deletes its own (C4). |
| `State/ProjectState.swift` | 1421 | `ui/src/state/projectState.ts`, `ui/src/state/remoteLayoutSaver.ts`, `ui/src/state/cachedWorkspacePersistence.ts`, `ui/src/services/fs.ts`, `src-tauri/src/files/text.rs` | WIN-6.0 | ported | Not yet ported: the optimistic spawn placeholder and kill (PERF-AG-1, `State/OptimisticAgents.swift`) |
| `State/RemoteFolderBrowser.swift` | 240 | `ui/src/state/remoteFolderBrowser.ts` | WIN-8.14 | ported | Shared folder browser |
| `State/SessionListState.swift` | 164 | `ui/src/state/sessions.ts` | WIN-8.16 | ported | — |
| `State/SettingsState.swift` | 111 | `ui/src/state/settingsState.ts` (appearance, terminal font size and hotkeys through their own stores: `ui/src/theme/themeStore.ts`, `ui/src/views/terminal/terminalFontStore.ts`, `ui/src/state/keyBindingStore.ts`; the palette reads its preferences here) | WIN-8.11 | ported | — |
| `State/SidebarExpansionStore.swift` | 45 | `ui/src/state/sidebarExpansionStore.ts` | WIN-6.5 | ported | — |
| `State/SidebarVisibility.swift` | 38 | `ui/src/state/sidebarVisibilityStore.ts` | WIN-6.5 | ported | — |
| `State/SidebarWidth.swift` | 30 | `ui/src/views/shell/sidebarWidth.ts` | WIN-7.1 | ported | Rail snap, bounds and persisted widths. |
| `State/SkillsState.swift` | 333 | `ui/src/state/skillsState.ts` | WIN-8.7 | ported | — |
| `State/SpawnTargetResolver.swift` | 31 | `ui/src/state/spawnTargetResolver.ts` | WIN-6.6 | ported | — |
| `State/SSHMachineCleanup.swift` | 111 | — | — | excluded | Deletes what the Apple apps kept for machines over SSH; Windows cleans up its own |
| `State/StreamAccumulator.swift` | 193 | `ui/src/state/sessions.ts` | WIN-8.16 | ported | — |
| `State/MeshProjectOrder.swift` | 91 | — | — | excluded | The iPad's reads and moves of the mesh's project order on the hub (MESH-PROJ.6). Windows asks its own daemon (`ui/src/state/appState.ts`). |
| `State/TabletMesh+iOS.swift` | 63 | — | — | excluded | `+iOS` file: the iPad's mesh session, for its machines and Settings. Windows never dials as a `d-` device (C45/C46). |
| `State/ToolsState.swift` | 228 | `ui/src/state/toolsState.ts`, `ui/src/state/toolSession.ts` | WIN-8.7 | ported | — |
| `State/TriggerSettingsState.swift` | 86 | `ui/src/state/definitionsState.ts`, `ui/src/views/settings/SettingsCommitChecksView.tsx` | WIN-8.9 | ported | — |
| `State/WhoseAgentsState.swift` | 93 | `ui/src/views/settings/WhoseAgents.tsx` | WIN-9.5 | ported | HAND-5.15 |
| `State/WorkspaceFilesState.swift` | 139 | `ui/src/state/workspaceFilesState.ts` (Files half: `fileTree`, `expandedFolders`, `expandedPreviews`; inline tree and previews in `ui/src/views/detail/WorkspaceFilesSidebar.tsx`) | WIN-8.4 | ported | — |
| `State/WorkspaceCommandSupport.swift` | 131 | `ui/src/state/workspaceCommands.ts` | WIN-6.4 | ported | Pane regions, reading order, the split guard and the snapshot. |
| `State/WorkspaceFilesCache.swift` | 21 | — | — | excluded | macOS-only switch-latency cache (PERF-NAV-3/4). The Windows UI has no per-root Files or review cache yet; a port would be a separate Windows task. |
| `State/WorkspaceRegistry.swift` | 1029 | `ui/src/state/workspaceRegistry.ts` | WIN-6.2 | ported | — |
| `State/WorktreeReviewCache.swift` | 22 | — | — | excluded | macOS-only switch-latency cache (PERF-NAV-3/4). The Windows UI has no per-root Files or review cache yet; a port would be a separate Windows task. |
| `Theme/EditorTheme.swift` | 49 | `ui/src/theme/tokens.css` (`--pp-editor-*`) | WIN-5.8 | ported | — |
| `Theme/PurePointTheme.swift` | 52 | `ui/src/theme/tokens.css` (metrics, fonts) | WIN-5.8 | ported | — |
| `Theme/TerminalTheme.swift` | 118 | `ui/src/theme/tokens.css` (`--pp-terminal-*`) | WIN-5.8 | ported | — |
| `Theme/Theme.swift` | 141 | `ui/src/theme/tokens.css` (colors) | WIN-5.8 | ported | — |
| `Utilities/AppPerf.swift` | 475 | — | — | excluded | macOS-only perf instrumentation (os_signpost + `~/.pu/perf/macos.jsonl`, PERF-MEASURE-2); Windows has its own perf marks. |
| `Utilities/DateParsing.swift` | 28 | `src-tauri/src/conversations/util.rs` (`parse_timestamp`) | WIN-8.12 | ported | Shared RFC 3339 / ISO 8601 timestamp helper (#58) |
| `Utilities/WorktreeNameNormalizer.swift` | 24 | `ui/src/model/worktreeName.ts` | WIN-6.0 | ported | — |
| `Views/Browser/BrowserCanvas.swift` | 219 | `ui/src/views/browser/BrowserPaneView.tsx`, `ui/src/model/browser.ts` | WIN-7.4 | ported | — |
| `Views/Browser/BrowserPaneView.swift` | 234 | `ui/src/views/browser/BrowserPaneView.tsx`, `ui/src/views/browser/browser.css` | WIN-7.4 | ported | — |
| `Views/Chat/AgentChatPane.swift` | 262 | — | — | excluded | CHAT-3.1: the Mac/iPad host of the shared `apps/shared/AgentChat/AgentChatView.swift`; Windows has its own port, `ui/src/views/chat/AgentChatView.tsx`, under the CHAT epic (CHAT-4.x), not a WIN leaf |
| `Views/Mesh/MeshMembershipViews+iOS.swift` | 212 | — | — | excluded | `+iOS` file (iPhone and iPad builds only) |
| `Views/Mesh/TabletDemoViews+iOS.swift` | 43 | — | — | excluded | `+iOS` file: the iPad's demo buttons and bar. |
| `Views/CommandPalette/CommandPalettePanel+iOS.swift` | 195 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/CommandPalette/CommandPalettePanel+iOSContent.swift` | 809 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/CommandPalette/CommandPalettePanel.swift` | 887 | `ui/src/views/palette/CommandPalettePanel.tsx`, `ui/src/views/palette/paletteStore.ts`, `ui/src/views/palette/paletteFilter.ts`, `ui/src/views/palette/openPalette.ts` (in-window overlay; entry points from AppCommands, SidebarFooter, sidebar callbacks and EmptyTabView) | WIN-7.5 | ported | — |
| `Views/CommandPalette/CommandPaletteRowView+iOS.swift` | 92 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/CommandPalette/CommandPaletteRowView.swift` | 88 | `ui/src/views/palette/CommandPaletteRowView.tsx` | WIN-7.5 | ported | — |
| `Views/CommandPalette/PaletteRole.swift` | 189 | `ui/src/views/palette/PaletteRole.tsx` | WIN-7.5 | ported | — |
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
| `Views/Editor/EditorNoticeBanners.swift` | 58 | `ui/src/views/editor/EditorNoticeBanners.tsx` | WIN-8.5 | ported | — |
| `Views/Editor/EditorTextView+iOS.swift` | 98 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/EditorTextView.swift` | 54 | `ui/src/views/editor/EditorTextView.ts` (CodeMirror extensions: undo, find, Ctrl+S, Tab) | WIN-8.5 | ported | — |
| `Views/Editor/FileEditorView.swift` | 144 | `ui/src/views/filePane/FileEditorContent.tsx` | WIN-8.7 | ported | — |
| `Views/Editor/FileTreeOutlineView+iOS.swift` | 41 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineView.swift` | 48 | `ui/src/views/filetree/FileTreeOutlineView.tsx`, `ui/src/views/filetree/FileTreeDialogs.tsx` (remote Open Local Copy not offered) | WIN-8.4 | ported | — |
| `Views/Editor/FileTreeOutlineViewController+iOS.swift` | 421 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineViewController+iOSCells.swift` | 138 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineViewController+iOSKeys.swift` | 132 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/FileTreeOutlineViewController.swift` | 255 | `ui/src/views/filetree/FileTreeOutlineViewController.tsx`, `ui/src/views/filetree/fileTreeRows.ts` (virtualized rows; menu adds Open, Open in Default App, Rename…, Delete…) | WIN-8.4 | ported | — |
| `Views/Editor/FileTreeSidebarView.swift` | 46 | `ui/src/views/filetree/FileTreeSidebarView.tsx` (the search field filters the listed rows) | WIN-8.4 | ported | — |
| `Views/Editor/LineNumberRulerView+iOS.swift` | 144 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Editor/LineNumberRulerView.swift` | 135 | `ui/src/views/editor/LineNumberRulerView.ts` (CodeMirror line-number gutter) | WIN-8.5 | ported | — |
| `Views/FilePane/FilePaneView.swift` | 76 | `ui/src/views/filePane/FilePaneView.tsx` (in `PaneCellView`'s file tabs) | WIN-8.5 | ported | — |
| `Views/FilePane/MarkdownPreviewView+iOS.swift` | 98 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/FilePane/MarkdownPreviewView.swift` | 68 | `ui/src/views/filePane/MarkdownPreviewView.tsx` (iframe sandboxed without scripts; links through the opener or into the pane; relative images not loaded) | WIN-8.6 | ported | — |
| `Views/Library/LibraryColumn.swift` | 352 | `ui/src/views/library/LibraryList.tsx`, `ui/src/views/library/library.css` | WIN-8.7 | ported | — |
| `Views/Library/LibraryDetail.swift` | 432 | `ui/src/views/library/LibraryDetail.tsx`, `ui/src/views/library/libraryControls.tsx` | WIN-8.7 | ported | — |
| `Views/Library/LibraryFields.swift` | 308 | `ui/src/views/library/DefinitionFields.tsx`, `ui/src/views/triggers/PresetTriggers.tsx` | WIN-8.7 | ported | — |
| `Views/Library/LibraryPageView.swift` | 76 | `ui/src/views/library/LibraryPageView.tsx` | WIN-8.7 | ported | — |
| `Views/Library/LibrarySheet.swift` | 161 | `ui/src/views/library/LibrarySheets.tsx` | WIN-8.7 | ported | — |
| `Views/Library/LibraryToolDetail.swift` | 319 | `ui/src/views/library/ToolDetail.tsx` | WIN-8.7 | ported | — |
| `Views/Library/LibraryToolSheets.swift` | 187 | `ui/src/views/library/ToolSheets.tsx` | WIN-8.7 | ported | — |
| `Views/Library/SkillConflictsSheet.swift` | 181 | `ui/src/views/library/LibrarySheets.tsx` | WIN-8.7 | ported | — |
| `Views/PaneGrid/DraggableSplit.swift` | 160 | `ui/src/views/panegrid/DraggableSplit.tsx` (geometry in `ui/src/model/paneSplit.ts`; arrow keys on the handle are the adjustable action) | WIN-7.4 | ported | — |
| `Views/PaneGrid/PaneCellView.swift` | 325 | `ui/src/views/panegrid/PaneCellView.tsx` (file tabs are placeholders until WIN-8.4/8.5; the empty tab's palette is a WIN-7.5 stub; tab drop overlay for centre and edge drops) | WIN-7.4 | ported | — |
| `Views/PaneGrid/PaneGridView.swift` | 74 | `ui/src/views/panegrid/PaneGridView.tsx`, `ui/src/views/panegrid/paneCommands.ts` (Panes and Tabs menu commands, Close Tab) | WIN-7.4 | ported | — |
| `Views/PaneGrid/PaneSplitNode.swift` | 223 | `ui/src/model/paneSplit.ts` | WIN-6.2 | ported | — |
| `Views/PaneGrid/PaneTabBar.swift` | 439 | `ui/src/views/panegrid/PaneTabBar.tsx`, `ui/src/views/panegrid/tabDrag.ts` (HTML5 drag and drop), `ui/src/views/panegrid/tabCloseConfirmation.tsx` (in-page alert), `ui/src/model/workspace.ts` (`dropTabOnEdge`) | WIN-7.4 | ported | The PurePoint logo marks live AI agent tabs on the dark strip. Shell tabs use the terminal icon, and dead AI agent tabs show a red x. |
| `Views/PaneGrid/PaneTabDragInteraction+iOS.swift` | 172 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/PaneGrid/WorkspacePersistence.swift` | 562 | `ui/src/model/workspacePersistence.ts`, `ui/src/model/swiftJson.ts`, `ui/src/model/workspaceSelection.ts` | WIN-6.3 | ported | — |
| `Views/PresentedControlDefaults.swift` | 17 | — | — | excluded | DEC-11: unreferenced |
| `Views/Settings/DeviceQRScanner+iOS.swift` | 108 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/LaunchAtLoginRow.swift` | 31 | `ui/src/views/settings/LaunchAtLoginRow.tsx` | WIN-8.11 | ported | See `Services/LaunchAtLogin.swift` |
| `Views/Settings/MachineComputerUse+iOS.swift` | 73 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/MachineDetail.swift` | 401 | `ui/src/views/settings/MachineDetail.tsx`, `ui/src/views/settings/MeshDialogs.tsx` | WIN-9.5 | ported | V5, V5.1: a machine, this machine, a phone or tablet |
| `Views/Settings/MachineParts.swift` | 300 | `ui/src/views/settings/settingsParts.tsx`, `ui/src/views/settings/MachineDetail.tsx` | WIN-9.5 | ported | V5: the list, the detail header and the connection card, shared with the iPad |
| `Views/Settings/MachinesSheets.swift` | 643 | `ui/src/views/settings/MeshJoinSheets.tsx`, `ui/src/views/settings/MeshDialogs.tsx`, `ui/src/views/settings/AdminDialogs.tsx`, `ui/src/views/settings/MemberAdminSheet.tsx` (rename and remove, for Settings and the sidebar's machine menu) | WIN-9.5 | ported | V5: add, join, approve, rename, access and recovery key dialogs |
| `Views/Settings/MachinesView+iOS.swift` | 268 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/MachinesView.swift` | 424 | `ui/src/views/settings/MachinesView.tsx`, `ui/src/views/settings/settings.css` | WIN-9.5 | ported | V5: list and detail, waiting joins, first run |
| `Views/Settings/QRCodeImage.swift` | 19 | `ui/src/views/settings/InviteQrCode.tsx` (`uqr` SVG), shown by `ui/src/views/settings/MeshJoinSheets.tsx` | WIN-9.5 | ported | the Core Image QR of the C46 device invite (LANP pairing is gone, C47) |
| `Views/Settings/PushSettingsGroup+iOS.swift` | 39 | — | — | excluded | `+iOS` file (iPad push settings, PUSH-4.1) |
| `Views/Settings/SettingsAboutView.swift` | 74 | `ui/src/views/settings/SettingsAboutView.tsx` (Build is the commit, `__PUREPOINT_BUILD__`) | WIN-8.11 | ported | — |
| `Views/Settings/SettingsAgentsView.swift` | 356 | `ui/src/views/settings/SettingsAgentsView.tsx` | WIN-8.11 | ported | — |
| `Views/Settings/SettingsCommitChecksView.swift` | 31 | `ui/src/views/settings/SettingsCommitChecksView.tsx` | WIN-8.7 | ported | — |
| `Views/Settings/SettingsComputerRoles.swift` | 237 | `ui/src/views/settings/SettingsComputerRoles.tsx` | WIN-8.11 | ported | HAND-5.7 |
| `Views/Settings/SettingsComputerParts.swift` | 88 | `ui/src/views/settings/SettingsComputerUseView.tsx` | WIN-8.11 | ported | HAND-5.7 |
| `Views/Settings/SettingsComputerUseView.swift` | 206 | `ui/src/views/settings/SettingsComputerUseView.tsx` | WIN-8.11 | ported | HAND-5.7 |
| `Views/Settings/SettingsDisplayView.swift` | 46 | `ui/src/views/settings/SettingsDisplayView.tsx` | WIN-8.11 | ported | — |
| `Views/Settings/SettingsGeneralView.swift` | 132 | `ui/src/views/settings/SettingsGeneralView.tsx` (notification sound toggles not ported: toasts play the Windows sound) | WIN-8.11 | ported | — |
| `Views/Settings/SettingsHotkeysView+iOS.swift` | 106 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Settings/SettingsHotkeysView.swift` | 215 | `ui/src/views/settings/SettingsHotkeysView.tsx`, `ui/src/views/settings/hotkeyRecorder.ts` (records `KeyboardEvent.code`; refuses reserved terminal chords) | WIN-8.11 | ported | — |
| `Views/Settings/SettingsPageParts.swift` | 293 | `ui/src/views/settings/SettingsGroup.tsx`, `ui/src/views/settings/settings.css` | WIN-8.11 | ported | V4: header, cards, buttons and notices of Settings |
| `Views/Settings/SettingsSection.swift` | 46 | `ui/src/views/settings/SettingsSection.ts` | WIN-8.11 | ported | — |
| `Views/Settings/SettingsView.swift` | 175 | `ui/src/views/settings/SettingsView.tsx`, `ui/src/views/settings/SettingsGroup.tsx`, `ui/src/views/settings/settings.css` | WIN-8.11 | ported | A dialog over the workspace, at most 1100 × 760; closed through `AppState.closeSettings` |
| `Views/Settings/WhoseAgentsCard.swift` | 94 | `ui/src/views/settings/WhoseAgents.tsx` | WIN-9.5 | ported | HAND-5.15 |
| `Views/Sidebar/MachineHomeLauncher.swift` | 184 | `ui/src/views/palette/openPalette.ts`, `ui/src/views/sidebar/RemoteFolderPicker.tsx` | WIN-7.5 | ported | Home launcher and directory picker |
| `Views/Sidebar/MachineConnectionLogView.swift` | 64 | `ui/src/views/sidebar/ConnectionLogDialog.tsx` | WIN-8.14 | ported | — |
| `Views/Sidebar/NewWorktreeSheet.swift` | 56 | `ui/src/views/sidebar/NewWorktreeLocationDialog.tsx` (shown by the shell from `ui/src/state/newWorktreeDialog.ts`, so it is there while the sidebar is hidden) | WIN-6.5 | ported | MESH-PROJ.5 |
| `Views/Sidebar/OpenAtComputerSheet.swift` | 68 | `ui/src/views/sidebar/OpenAtComputerSheet.tsx` (opened from the project row's menu through `ui/src/views/sidebar/machineSheets.ts`) | WIN-6.5 | ported | MESH-PROJ.4 |
| `Views/Sidebar/PublishProjectSheet.swift` | 61 | `ui/src/views/sidebar/PublishProjectSheet.tsx` (opened from the sidebar menus through `ui/src/views/sidebar/machineSheets.ts`) | WIN-6.5 | ported | MESH-PROJ.3 |
| `Views/Sidebar/RemoteFolderPicker+iOS.swift` | 503 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarFooter.swift` | 208 | `ui/src/views/sidebar/SidebarFooter.tsx` | WIN-7.2 | ported | — |
| `Views/Sidebar/SidebarMenuModel.swift` | 263 | `ui/src/model/sidebarMenu.ts` | WIN-6.5 | ported | — |
| `Views/Sidebar/SidebarOutlineModel.swift` | 310 | `ui/src/model/sidebarOutline.ts` | WIN-6.5 | ported | — |
| `Views/Sidebar/SidebarOutlineView+Callbacks.swift` | 144 | `ui/src/views/sidebar/sidebarOutlineViewCallbacks.ts` | WIN-7.2 | ported | — |
| `Views/Sidebar/SidebarOutlineView+iOS.swift` | 43 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineView.swift` | 45 | `ui/src/views/sidebar/SidebarOutlineView.tsx` | WIN-7.2 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+Actions.swift` | 128 | `ui/src/views/sidebar/sidebarOutlineViewControllerActions.ts`, `ui/src/views/sidebar/SidebarContextMenu.tsx` (in-page context and worktree add menus; right-click, the menu key or Shift+F10) | WIN-7.8 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+ConnectionLog.swift` | 34 | `ui/src/views/sidebar/sidebarOutlineViewCallbacks.ts`, `ui/src/views/sidebar/machineSheets.ts` | WIN-8.14 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+MacCells.swift` | 328 | — | — | excluded | Native AppKit row drawing. |
| `Views/Sidebar/SidebarOutlineViewController+ProjectDrag.swift` | 54 | `ui/src/views/sidebar/sidebarOutlineViewControllerProjectDrag.ts` (HTML5 drag and drop; a project row's top or bottom half drops before or after it) | WIN-7.8 | ported | — |
| `Views/Sidebar/SidebarOutlineViewController+iOS.swift` | 593 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController+iOSCells.swift` | 372 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController+iOSKeys.swift` | 109 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController+iOSMenus.swift` | 219 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/Sidebar/SidebarOutlineViewController.swift` | 841 | `ui/src/views/sidebar/SidebarOutlineViewController.tsx` | WIN-7.2 | ported | Windows uses the same row metrics, status glyphs, collapsed attention and counts, and neutral selection. Disclosure and Add appear on hover, selection, or keyboard focus and stay visible on touch. |
| `Views/Sidebar/SidebarRowStyle.swift` | 84 | — | — | excluded | Native color and animation adapters. Shared theme tokens are recorded in Windows. |
| `Views/Sidebar/SidebarResizeHandle.swift` | 107 | `ui/src/views/shell/ContentView.tsx`, `ui/src/views/shell/layout.css` | WIN-7.1 | ported | Pointer and keyboard resize. |
| `Views/Sidebar/SidebarView.swift` | 93 | `ui/src/views/sidebar/SidebarView.tsx` | WIN-7.2 | ported | No navigation rows or filter above the tree; the book button in the footer opens the Agents & skills page. |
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
| `Views/WindowChrome+iOS.swift` | 102 | — | — | excluded | `+iOS` file (iPad build only) |
| `Views/WindowChrome.swift` | 42 | `ui/src/views/shell/WindowChrome.tsx`, `src-tauri/src/chrome.rs`, `src-tauri/src/window_state.rs` | WIN-7.1 | ported | — |
| `apps/shared/Simulator/SimCanvas+iOS.swift` | 222 | — | — | excluded | The iPad and iPhone touch canvas (UIKit). Windows draws and takes touch, pen and mouse in one pointer canvas (`ui/src/views/sim/SimPaneView.tsx`, ported from `SimCanvas.swift`), with the same finger tracker (`ui/src/model/sim.ts`). |
| `apps/shared/Simulator/SimCanvas.swift` | 168 | `ui/src/views/sim/SimPaneView.tsx` | WIN-7.4 | ported | — |
| `apps/shared/Simulator/SimInput.swift` | 193 | `ui/src/model/sim.ts` | WIN-7.4 | ported | — |
| `apps/shared/Simulator/SimPick.swift` | 125 | `ui/src/model/sim.ts` | WIN-7.4 | ported | — |
| `apps/shared/Simulator/SimPicker.swift` | 144 | `ui/src/views/sim/SimPicker.tsx` | WIN-7.4 | ported | — |
| `apps/shared/Simulator/SimSession.swift` | 388 | `ui/src/state/simSession.ts`, `src-tauri/src/sim/session.rs` | WIN-7.4 | ported | — |
| `apps/shared/Simulator/SimSelectionView.swift` | 93 | `ui/src/views/sim/SimPaneView.tsx`, `ui/src/views/sim/sim.css` | WIN-7.4 | ported | — |
| `apps/shared/Simulator/SimTypes.swift` | 274 | `ui/src/model/sim.ts` | WIN-7.4 | ported | Wire types come from `ui/src/protocol/generated`. |
| `apps/shared/Simulator/SimView.swift` | 326 | `ui/src/views/sim/SimPaneView.tsx`, `ui/src/views/sim/sim.css` | WIN-7.4 | ported | — |
| `apps/shared/Viewer/ViewerFrame.swift` | 54 | `ui/src/views/browser/liveFrames.ts` | WIN-7.4 | ported | — |
| `apps/shared/Viewer/ViewerStream.swift` | 286 | `src-tauri/src/viewer/stream.rs`, `ui/src/state/liveSession.ts`, `ui/src/services/liveStream.ts` | WIN-7.4 | ported | — |
| `purepoint_macosApp.swift` | 234 | `ui/src/main.tsx`, `src-tauri/src/main.rs` | WIN-5.1 | ported | — |

## Tests

Test files in `apps/purepoint-macos/purepoint-macosTests/` and `apps/shared/`. Status is `todo`, `ported`, `ios-only` (whole-file `#if os(iOS)`, nothing to port) or `excluded` (tests an excluded source file). A file with suites that port to different leaves has one row per suite. Ported cases keep their Swift case names in the test title (DoD).

| Test file | Suites | Windows test | Leaf | Status | Note |
|---|---|---|---|---|---|
| `ActiveProjectRoutingTests.swift` | all | `ui/src/model/sidebarOutline.test.ts` | WIN-6.5 | ported | — |
| `AgentConversationReceiveTests.swift` | all | — | — | excluded | Tests one `@Observable` snapshot publish per batch (chat-lag Fix 2). Not a parity gap: Windows already renders once per batch because it folds each `conversation_poll` reply in `ui/src/model/conversation.ts`; single-publish, delta-join and the item index are macOS subscription-path performance. |
| `AgentIndexTests.swift` | all | — | — | excluded | Tests `State/AgentIndex.swift`, which is excluded (SwiftUI Observation only) |
| `AgentSignalBadgeTests.swift` | all | — | — | ios-only | Badge-count rules re-expressed as new vitest cases in WIN-7.7 (`ui/src/model/agentSignalPolicy.test.ts`, `ui/src/services/agentSignalNotifications.test.ts`) |
| `AppLifecycleTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` (`AppActivityTests`), though WIN-6.0 lists it; nothing to port |
| `AppProofTests.swift` | all | — | — | excluded | See `Services/AppProof.swift`. |
| `AppPerfTests.swift` | all | — | — | excluded | Tests macOS-only perf instrumentation (`AppPerf`, PERF-MEASURE-2); Windows has its own perf marks. |
| `ConversationBatchApplyTests.swift` | all | — | — | excluded | Tests batched `apply(events:)` with delta-run joining against sequential apply (chat-lag Fix 2). Not a parity gap: Windows already renders once per batch because it folds each `conversation_poll` reply in `ui/src/model/conversation.ts`; single-publish, delta-join and the item index are macOS subscription-path performance. |
| `ConversationEventCoalescerTests.swift` | all | — | — | excluded | Tests `ConversationEventCoalescer` (excluded). Not a parity gap: Windows polls `conversation_poll`, whose replies are already batches, so it renders once per batch without a coalescer. |
| `ConversationItemIndexTests.swift` | all | — | — | excluded | Tests the snapshot item id index (chat-lag Fix 3). Not a parity gap: Windows already renders once per batch because it folds each `conversation_poll` reply in `ui/src/model/conversation.ts`; single-publish, delta-join and the item index are macOS subscription-path performance. |
| `DefinitionsStateTests.swift` | all | `ui/src/state/definitionsState.test.ts` | WIN-8.7 | ported | — |
| `DefinitionsTests.swift` | all | `ui/src/model/library.test.ts` | WIN-8.7 | ported | — |
| `LaunchSnapshotTests.swift` | all | — | — | excluded | Tests `Services/LaunchSnapshot.swift` (PERF-LAUNCH-1, macOS-only launch perf path) |
| `LibraryDaemon.swift` | all | `ui/src/state/library.fixtures.ts` | WIN-8.7 | ported | — |
| `LibraryListTests.swift` | all | `ui/src/model/library.test.ts`, `ui/src/views/library/LibraryPageView.test.tsx` | WIN-8.7 | ported | — |
| `LibraryPageTests.swift` | all | `ui/src/views/shell/ContentView.test.tsx`, `ui/src/views/library/LibraryPageView.test.tsx` | WIN-8.7 | ported | — |
| `LibraryStateTests.swift` | all | `ui/src/state/libraryState.test.ts`, `ui/src/state/definitionSession.test.ts` | WIN-8.7 | ported | — |
| `ProjectLaunchTests.swift` | all | — | — | excluded | PERF-LAUNCH-1 macOS-only launch perf: drawing the last session provisionally, the single first status and the sidebar menu awaiting the daemon |
| `SimulatorInputTests.swift` | all | `ui/src/model/sim.test.ts` | WIN-7.4 | ported | — |
| `SimulatorPaneTests.swift` | all | `ui/src/state/simSession.test.ts`, `ui/src/views/sim/SimPaneView.test.tsx`, `src-tauri/src/sim/session_tests.rs` | WIN-7.4 | ported | — |
| `apps/shared/AgentChat/AgentChatControlsTests.swift` | all | `ui/src/model/agentChatComposer.test.ts`, `ui/src/model/agentChatSession.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Windows chat control and composer behavior. |
| `apps/shared/AgentChat/AgentChatTriggersTests.swift` | all | `ui/src/model/agentChatTriggers.test.ts`, `ui/src/model/triggerFixtures.test.ts`, `ui/src/views/chat/AgentChatTriggers.test.tsx` | WIN-8.16 | ported | — |
| `apps/shared/AgentChat/AgentChatComputerTests.swift` | all | `ui/src/state/chatComputer.test.ts`, `ui/src/views/chat/AgentChatHeader.test.tsx` | WIN-8.16 | ported | HAND-5.7 |
| `apps/shared/AgentChat/AgentChatTests.swift` | all | `ui/src/state/agentConversation.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Windows state and chat presentation. |
| `apps/shared/AgentChat/AgentChatTranscriptTests.swift` | all | `ui/src/model/agentChatTranscript.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Windows transcript projection, image retrieval and history pagination. |
| `apps/shared/Signing/SigningTests.swift` | all | — | — | excluded | Tests `apps/shared/Signing`, which is excluded (an iPhone or iPad signs) |
| `apps/shared/ChatMarkdown/ChatMarkdownTests.swift` | all | `ui/src/model/chatMarkdown.test.ts`, `ui/src/views/chat/ChatMarkdown.test.tsx` | WIN-9.6 | ported | Windows parser and renderer. The shared suite runs via `check-markdown.py` and includes render-script fixtures. |
| `AttachmentPhotoTests.swift` | all | `ui/src/services/attachmentImport.test.ts` | WIN-9.7 | ported | Canvas bounds and bad images; platform-specific Photos naming stays with iPad. |
| `AttachmentTypingTests.swift` | all | `ui/src/services/attachmentUpload.test.ts`, `ui/src/views/terminal/terminalPaneView.test.ts` | WIN-9.7 | ported | Quotes and spaces paths; reads and uploads in sequence; delivers without submitting. |
| `AttachmentUploadTests.swift` | all | `ui/src/services/attachmentUpload.test.ts` | WIN-9.7 | ported | Platform-neutral cases only; the attach-session input case is WIN-5.4's |
| `BrowserPaneTests.swift` | all | `ui/src/model/browser.test.ts`, `ui/src/views/browser/BrowserPaneView.test.tsx`, `src-tauri/src/browser/session_tests.rs` | WIN-7.4 | ported | Existing remote browser client. |
| `ChatSyntaxHighlightingTests.swift` | all | — | — | excluded | Tests the Mac/iPad tree-sitter injection for chat code (CHAT-3.1) |
| `ChannelDefaultsCleanupTests.swift` | all | `ui/src/state/channelStorageRemoval.test.ts` | WIN-8.10 | ported | Launch deletes the removed project channel's saved `channel.*` keys |
| `ClaudeConversationIndexTests.swift` | all | `src-tauri/src/conversations/claude.rs` (#[cfg(test)]) | WIN-8.12 | ported | — |
| `CodexConversationIndexTests.swift` | all | `src-tauri/src/conversations/codex.rs` (#[cfg(test)]; trailing-UUID rollout ids, added on the Mac by WIN-11.2 after the Windows port fixed it) | WIN-8.12 | ported | — |
| `ClaudeProcessTests.swift` | all | — | — | excluded | Tests `ClaudeProcess` (DEC-11 legacy chat, no caller; WIN-8.12) |
| `CloseShortcutTests.swift` | all | — | — | excluded | ⌘W on a real `NSWindow`; the Windows app has one window, whose close-tab shortcut is Ctrl+Shift+W |
| `CommandPaletteNamingTests.swift` | all | `ui/src/model/commandPaletteNaming.test.ts` | WIN-6.6 | ported | — |
| `CommandPaletteOpenCoordinatorTests.swift` | all | `ui/src/state/commandPaletteOpenCoordinator.test.ts` | WIN-6.6 | ported | — |
| `CommandPaletteOrderTests.swift` | all | `ui/src/model/commandPaletteOrder.test.ts` | WIN-6.6 | ported | — |
| `CommandPalettePanelIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `ComputerRolesTests.swift` | all | `ui/src/views/settings/SettingsComputerRoles.test.tsx` | WIN-8.11 | ported | HAND-5.7 |
| `ComputerUseTests.swift` | all | `ui/src/views/settings/SettingsComputerUseView.test.tsx` | WIN-8.11 | ported | HAND-5.7 |
| `ContentBlockSplitterTests.swift` | all | `ui/src/model/content.test.ts` | WIN-8.16 | ported | — |
| `ConversationModelTests.swift` | all | `ui/src/state/agentConversation.test.ts`, `ui/src/model/agentChatTranscript.test.ts`, `ui/src/model/agentChatSession.test.ts`, `ui/src/views/chat/AgentChatView.test.tsx` | WIN-8.16 | ported | Shared daemon fixtures, conversation actions, history and draft submission. |
| `TriggerSettingsStateTests.swift` | all | `ui/src/state/definitionsState.test.ts`, `ui/src/views/settings/SettingsCommitChecksView.test.tsx` | WIN-8.9 | ported | — |
| `ToolsStateTests.swift` | all | `ui/src/views/library/Tools.test.tsx`, `crates/pu-transport/src/sign_in.rs` | WIN-8.7 | ported | — |
| `DaemonClientParseTests.swift` | all | `ui/src/services/daemonConnection.test.ts` | WIN-6.0 | ported | The attach request case is asserted by `src-tauri/src/attach/session_tests.rs`; the three AppKit `ScrollableTerminal` cases are `it.todo` for the terminal view leaf |
| `DaemonCompatibilityTests.swift` | all | `src-tauri/src/daemon/lifecycle.rs` | WIN-5.3 | ported | Tests use the shared protocol constant and compare the image of a renamed Windows executable. |
| `DaemonProcessTests.swift` | all | — | — | excluded | See `Services/DaemonProcess.swift` and `Services/DaemonIntroduction.swift`. |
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
| `KeyBindingRecorderTests.swift` | all | — | — | excluded | Tests how the Mac recorder names a key pressed with Shift (`NSEvent`). Windows records the physical key (`event.code`), which Shift doesn't change. |
| `KeyBindingStateTests.swift` | all | `ui/src/state/keyBindingStore.test.ts` | WIN-6.7 | ported | — |
| `LocalFilePresenterIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `MachineConnectionHardeningTests.swift` | all | `ui/src/model/machineConnectionPolicy.test.ts`, `ui/src/services/networkMonitor.test.ts`, `src-tauri/src/attach/session_tests.rs`, `src-tauri/src/subscriptions/tests.rs` | WIN-8.14 | ported | Tests reachability, equal jitter, cause, log history and attach recovery. |
| `MachinesTests.swift` | all | `ui/src/model/machine.test.ts`, `ui/src/state/machineState.test.ts`, `src-tauri/src/daemon/machine.rs` and `src-tauri/src/daemon/relay.rs` (#[cfg(test)]); `ProjectKeyTests` are `ui/src/model/projectKey.test.ts`, the remote layout cases `ui/src/model/workspacePersistence.test.ts`; the forward, pid-file and `forward.lock` cases have no Windows counterpart (WINAPP-013) | WIN-8.14 | ported | — |
| `MarkdownHTMLRendererTests.swift` | all | `ui/src/services/markdownHtml.test.ts`, `ui/src/views/filePane/MarkdownPreviewView.test.tsx` | WIN-8.6 | ported | — |
| `MachinesPageFixtureTests.swift` | all | `ui/src/model/machinesPageFixture.test.ts` | WIN-9.5 | ported | V5: the shared `docs/reference/fixtures/machines-page` table |
| `MachinesPageTests.swift` | all | `ui/src/views/settings/MachinesView.test.tsx`, `ui/src/services/meshStream.test.ts` | WIN-9.5 | ported | V5: list grouping, waiting joins, and what the page sends the daemon |
| `MachineUpdateTests.swift` | all | `ui/src/model/machineUpdateFixture.test.ts`, `ui/src/services/machineUpdates.test.ts` | WIN-9.5 | ported | MESH-ADMIN: the shared `docs/reference/fixtures/machine-update` table, and following an update |
| `MeshDeviceCatalogFixtureTests.swift` | all | `ui/src/model/meshDeviceCatalogFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C44): the shared `docs/reference/fixtures/mesh-devices` table |
| `MeshDeviceJoinFixtureTests.swift` | all | `ui/src/model/meshDeviceJoinFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C46): the shared `docs/reference/fixtures/mesh-device-join` table |
| `MeshDeviceJoinStateTests.swift` | all | `ui/src/services/meshStream.test.ts`, `ui/src/views/settings/MachinesView.test.tsx` | WIN-9.5 | ported | MESH-APP (C46): pending joins from the stream, invite, Approve… and Refuse… |
| `MeshEndpointTests.swift` | all | `ui/src/model/projectKey.test.ts`, `src-tauri/src/daemon/mesh.rs` (`#[cfg(test)]`) | WIN-9.5 | ported | MESH-APP (C41): a mesh machine's endpoint is its virtual socket |
| `MeshDeviceSessionTests.swift` | all | — | — | excluded | Tests `MeshDeviceKeys` and `MeshDeviceSession`, excluded device-session files. |
| `DeviceMuxTests.swift` | all | — | — | excluded | Tests `DeviceMux`, an excluded device-session file. The Rust side reads the same `docs/reference/fixtures/mux` frames (`crates/pu-transport/src/mux/frame.rs`). |
| `HomeReopeningTests.swift` | all | — | — | excluded | The button for what the Mac app paused in Home as it quit. The Windows app pauses only what runs in projects; for an ended terminal it has the button (`PaneCellView.tsx`). |
| `LaunchAtLoginTests.swift` | all | `ui/src/views/settings/LaunchAtLoginRow.test.tsx`, `src-tauri/src/launch_at_login.rs` | WIN-8.11 | ported | Its tests of quitting are the Mac app's alone |
| `MuxDaemon.swift` | all | — | — | excluded | The scripted daemon and in-memory pipe the device-session tests share. |
| `MeshFleet.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `MeshEnrollmentFixtures.swift` | all | — | — | excluded | Certificates and keys for `MeshEnrollmentTests.swift`, which tests excluded device-enrolment files. |
| `MeshEnrollmentTests.swift` | all | — | — | excluded | Tests `MeshInvite`, `MeshEnrollment` and `MeshEnrollClient`, excluded device-enrolment files. |
| `MeshProjectOrderTests.swift` | all | — | — | excluded | Tests `MeshProjectOrder`, an excluded device file. |
| `MeshMembershipTests.swift` | all | — | — | excluded | Tests `MeshMembership`, `MeshDeviceConnection` and `MeshMembershipModel`, excluded device files. |
| `MeshErrorsFixtureTests.swift` | all | `ui/src/model/meshErrorsFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C43): the shared `docs/reference/fixtures/mesh-errors` table, also loaded by the iPhone tests in the mobile lane |
| `MeshGrantsFixtureTests.swift` | all | `ui/src/model/meshGrantsFixture.test.ts`, `src-tauri/src/daemon/mesh.rs` (`#[cfg(test)]`, presets and group ops against pu_core) | WIN-9.5 | ported | MESH-APP (C42–C44): the shared `docs/reference/fixtures/mesh-grants` table |
| `MeshAdminsTests.swift` | all | `ui/src/views/settings/MeshAdmins.test.tsx` | WIN-9.5 | ported | MESH-ISSUE.23 |
| `MeshGrantsMenuTests.swift` | all | `ui/src/model/sidebarMenu.test.ts`, `ui/src/views/sidebar/sidebarMenus.test.tsx`, `ui/src/views/sidebar/SidebarOutline.test.tsx`, `ui/src/views/settings/MachinesView.test.tsx` | WIN-9.5 | ported | MESH-APP (C43 greying, ruling 17 Grant… on a refusal, C44 admin actions) |
| `MeshMachinesTests.swift` | all | `ui/src/model/meshMachines.test.ts`, `ui/src/model/meshDeviceText.test.ts`, `ui/src/services/meshStream.test.ts`, `ui/src/state/machineDirectory.test.ts` | WIN-9.5 | ported | MESH-APP (C41, C44) |
| `MeshModelsTests.swift` | all | `ui/src/model/machineAddressFixture.test.ts` | WIN-9.5 | ported | MESH-APP (C43, C28): the shared `docs/reference/fixtures/machine-address` table; the `MeshMemberID` cases are device-only. |
| `NavigationCacheTests.swift` | all | — | — | excluded | Tests the macOS-only caches (PERF-NAV-3/4); see `State/LRUCache.swift`. |
| `OptimisticAgentsTests.swift` | all | — | — | excluded | PERF-AG-1 follow-up: Windows has the same gap, a spawn or kill waits for the daemon before the sidebar shows it. Port to `ui/src/state/optimisticAgents.ts` beside `projectState.ts` (PERF epic, not a WIN leaf) |
| `OptimisticSpawnTests.swift` | all | — | — | excluded | PERF-AG-1 follow-up: Windows has the same gap, a spawn or kill waits for the daemon before the sidebar shows it. Port to `ui/src/state/optimisticAgents.ts` beside `projectState.ts` (PERF epic, not a WIN leaf) |
| `OutlineClickTests.swift` | all | — | — | excluded | Clicks through a SwiftUI border drawn over a card (macOS 26). Windows draws borders in CSS, which take no clicks. |
| `PaneTabDragIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `PaneTabStackTests.swift` | all | `ui/src/state/workspaceRegistry.tabs.test.ts` | WIN-6.2 | ported | — |
| `ProjectGroupTests.swift` | all | `ui/src/model/projectGroup.test.ts` (with `ui/src/state/appState.test.ts` for the identity push and `ui/src/state/sidebarExpansionStore.test.ts` for the expansion migration) | WIN-6.5 | ported | MESH-PROJ.2, MESH-TREE.1, MESH-TREE.2 |
| `PushPayloadTests.swift` | all | — | — | excluded | Apple push client (PUSH-4.1): preview decryption, registration encoding, relay config. Windows is not an APNs push target. |
| `ProjectOrderTests.swift` | all | `ui/src/model/projectOrder.test.ts` | WIN-6.5 | ported | — |
| `ProjectSettingsTests.swift` | all | `ui/src/model/projectSettings.test.ts` | WIN-6.5 | ported | MESH-PROJ.6 |
| `ProjectRefreshTests.swift` | all | `ui/src/state/projectState.test.ts` | WIN-6.0 | ported | Tests cover the queued refresh, failure and stopping a project. |
| `ProjectGroupingFixtureTests.swift` | all | `ui/src/model/projectGroupingFixture.test.ts` | WIN-6.5 | ported | MESH-ISSUE.17: the shared `docs/reference/fixtures/project-grouping` table, also loaded by the iPhone tests |
| `SSHMachineCleanupTests.swift` | all | — | — | excluded | Deletes what the Apple apps kept for machines over SSH; Windows cleans up its own |
| `UpstreamStatusTests.swift` | all | `ui/src/model/upstreamStatus.test.ts` | WIN-6.5 | ported | C16: the same wire fixtures on both platforms |
| `LocationPickerTests.swift` | all | `ui/src/model/locationPicker.test.ts` (with `ui/src/state/appStateNewWorktree.test.ts` for the picker default, the request each location gets and the failure, and `ui/src/views/sidebar/NewWorktreeLocationDialog.test.tsx` for the dialog) | WIN-6.5 | ported | MESH-PROJ.5: the same C6 fixtures on both platforms |
| `OpenAtComputerTests.swift` | all | `ui/src/model/openAtComputer.test.ts` (with `ui/src/state/appStateOpenAt.test.ts` for the clone, join and pinned selection, `ui/src/views/sidebar/OpenAtComputerSheet.test.tsx` for the dialog, and the stream cases in `ui/src/services/daemonConnection.test.ts`) | WIN-6.5 | ported | MESH-PROJ.4: the same C5 fixtures on both platforms |
| `PointGuardCleanupTests.swift` | all | — | — | excluded | Tests `State/PointGuardCleanup.swift`, which deletes Mac and iPad data. |
| `ProjectRestoreTests.swift` | all | — | — | excluded | Which projects the Mac and iPad reopen at launch, from what they saved. |
| `PublishProjectTests.swift` | all | `ui/src/model/publishProject.test.ts` (with `ui/src/state/appStatePublish.test.ts` for the regroup and the UI-state move, and `ui/src/views/sidebar/PublishProjectSheet.test.tsx` for the sheet) | WIN-6.5 | ported | MESH-PROJ.3: the same C4 request and result fixtures on both platforms |
| `RemoteFolderPickerTests.swift` | `FsBrowseRequestTests` | `ui/src/state/machineState.fsBrowse.test.ts` (the Windows picker's browsing: `ui/src/state/remoteFolderBrowser.test.ts`) | WIN-8.14 | ported | Only `FsBrowseRequestTests` is platform-neutral; the rest is `#if os(iOS)` |
| `RequestedUpdateTests.swift` | all | `src-tauri/src/remote_update.rs` (#[cfg(test)]), `src-tauri/tests/updater.rs` | WIN-10.3 | ported | MESH-ADMIN |
| `FirstWindowTests.swift` | all | — | — | excluded | See `Services/FirstWindow.swift` |
| `RolesTests.swift` | all | `ui/src/model/roles.test.ts`, `ui/src/views/palette/PaletteRole.test.tsx` | WIN-7.5 | ported | ROLE-13 |
| `OwnToolsTests.swift` | all | `ui/src/model/ownTools.test.ts` | WIN-8.7 | ported | — |
| `ScheduleColorCleanupTests.swift` | all | `ui/src/views/shell/bootstrap.test.ts` | WIN-7.1 | ported | Launch deletes the calendar's saved `scheduleColor:*` keys |
| `ScrollableTerminalIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SessionListStateTests.swift` | all | `ui/src/state/sessions.test.ts` | WIN-8.16 | ported | — |
| `SidebarExpansionStoreTests.swift` | all | `ui/src/state/sidebarExpansionStore.test.ts` | WIN-6.5 | ported | — |
| `SidebarMenuModelTests.swift` | all | `ui/src/model/sidebarMenu.test.ts` | WIN-6.5 | ported | — |
| `SidebarOutlineModelTests.swift` | all | `ui/src/model/sidebarOutline.test.ts`, `ui/src/model/projectGroup.test.ts` (the project-first tree: Machines section, empty state, checkout rows and location badges) | WIN-6.5 | ported | MESH-TREE.1, MESH-TREE.2 |
| `SidebarOutlineViewControllerIOSMenuTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SidebarOutlineViewControllerIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `SidebarOutlineViewControllerTests.swift` | all | `ui/src/views/sidebar/SidebarOutline.test.tsx` | WIN-7.2 | ported | Platform-neutral cases only |
| `SidebarVisibilityTests.swift` | all | `ui/src/state/sidebarVisibilityStore.test.ts` | WIN-6.5 | ported | — |
| `SidebarWidthTests.swift` | all | `ui/src/views/shell/ContentView.test.tsx` | WIN-7.1 | ported | Rail snap and window-dependent width limits. |
| `SkillsStateTests.swift` | all | `ui/src/state/skillsState.test.ts`, `ui/src/views/library/LibraryPageView.test.tsx` | WIN-8.7 | ported | — |
| `SpawnTargetResolverTests.swift` | all | `ui/src/state/spawnTargetResolver.test.ts` | WIN-6.6 | ported | — |
| `StaleWorktreeTests.swift` | all | `ui/src/state/projectState.test.ts`, `ui/src/state/machineState.test.ts` | WIN-6.0 | ported | A worktree removed on another machine: the status poll and removing a worktree already gone. |
| `StreamAccumulatorTests.swift` | all | `ui/src/state/streamAccumulator.test.ts` | WIN-8.16 | ported | Timer cases use fake timers |
| `StreamEventTests.swift` | all | `src-tauri/src/conversations/stream_event.rs` (#[cfg(test)]) | WIN-8.12 | ported | — |
| `TabCloseConfirmationIOSTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `TabletMeshTests.swift` | all | — | — | ios-only | Whole-file `#if os(iOS)` |
| `TerminalFeedTests.swift` | all | — | — | excluded | Tests `Services/TerminalFeed.swift` (excluded: SwiftTerm feed buffering; xterm.js batches writes itself) |
| `TerminalOutputFilterTests.swift` | all | `ui/src/views/terminal/outputFilter.test.ts` | WIN-7.3 | ported | No filter ported: xterm.js implements DEC 2026 synchronized output and clamps cursor-up itself; the test runs the Swift inputs through `@xterm/headless` |
| `TerminalPrewarmTests.swift` | all | — | — | excluded | Tests `Views/Terminal/TerminalPrewarm.swift` (excluded: Mac-only hover prewarm) |
| `TranscriptParserTests.swift` | all | `src-tauri/src/conversations/transcript.rs` (#[cfg(test)]) | WIN-8.12 | ported | — |
| `WhoseAgentsTests.swift` | all | `ui/src/views/settings/WhoseAgents.test.tsx` | WIN-9.5 | ported | HAND-5.15 |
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
| `WorkspacePersistenceTests.swift` | all | `ui/src/model/workspacePersistence.test.ts` | WIN-6.3 | ported | Loading a layout drops Point Guard's tabs and workspaces |

## SF Symbols

Every SF Symbol name in the Swift sources, mapped to a [Lucide](https://lucide.dev/icons/) icon (DEC-13). WIN-5.8 builds `ui/src/theme/icons.ts` from this table. Names are lucide-react 1.x canonical names, not deprecated aliases (`circle-exclamation-point`, not `circle-alert`); `ui/src/theme/icons.test.tsx` fails on a name lucide-react does not export. `.fill` variants map to the same Lucide icon, drawn with `fill="currentColor"` where the Mac shows a filled glyph. The checker finds symbols in `systemName:`, `systemImage:` and `systemSymbolName:` arguments, `icon:`/`symbol:` labels, `icon`/`symbol` properties and the symbol helper functions (`makeSymbolIcon`, `actionIcon` and similar).

| SF Symbol | Lucide icon | Used in |
|---|---|---|
| `arrow.clockwise` | `rotate-cw` | `Views/Browser/BrowserPaneView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` |
| `arrow.counterclockwise` | `rotate-ccw` | `Views/Settings/SettingsHotkeysView.swift`, `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `arrow.down` | `arrow-down` | `Views/Library/LibraryFields.swift`, `apps/shared/AgentChat/AgentChatTranscriptViews.swift`, `apps/shared/AgentChat/AgentChatVirtualTranscript.swift` |
| `arrow.right.arrow.left` | `arrow-right-left` | `Models/EditorTab.swift` |
| `arrow.triangle.branch` | `git-branch` | `Models/AgentVariant.swift`, `Views/Detail/DetailView.swift`, `Views/Detail/PRRowView.swift` (+4) |
| `arrow.turn.up.right` | `corner-up-right` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `arrow.up` | `arrow-up` | `Views/Library/LibraryFields.swift`, `Views/Sidebar/MachineHomeLauncher.swift`, `apps/shared/AgentChat/AgentChatComposerBox.swift` (+1) |
| `arrow.up.circle` | `circle-arrow-up` | — |
| `arrow.up.right.square` | `square-arrow-up-right-exit` | `Views/Detail/ReviewChangesView.swift` |
| `arrow.uturn.backward` | `undo-2` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `bolt` | `zap` | — |
| `bolt.fill` | `zap` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift`, `apps/shared/AgentChat/AgentChatTriggersViews.swift` |
| `book` | `book-open` | `Views/Sidebar/SidebarFooter.swift` |
| `bubble.left` | `message-circle` | `Views/Settings/SettingsAgentsView.swift` |
| `bubble.left.and.bubble.right` | `messages-square` | — |
| `bubble.left.and.bubble.right.fill` | `messages-square` | — |
| `c.square` | `square-code` | `Models/EditorTab.swift` |
| `camera` | `camera` | `apps/shared/Simulator/SimView.swift` |
| `chart.pie` | `chart-pie` | `apps/shared/AgentChat/AgentChatHeaderBar.swift` |
| `checkmark` | `check` | `Platform/MacControlStyles+iOS.swift`, `State/AppState+LibraryScope+iOS.swift`, `Views/Settings/MachineParts.swift` (+7) |
| `checkmark.circle` | `circle-check` | `Views/Detail/DiffListView.swift` |
| `checkmark.circle.fill` | `circle-check` | `Views/Detail/PRRowView.swift`, `Views/Mesh/MeshMembershipViews+iOS.swift` |
| `checkmark.shield` | `shield-check` | `Views/Settings/SettingsSection.swift` |
| `checkmark.square.fill` | `square-check` | `apps/shared/ChatMarkdown/ChatMarkdownView.swift` |
| `chevron.backward` | `chevron-left` | — |
| `chevron.down` | `chevron-down` | `Views/Detail/DiffCardView.swift`, `Views/Detail/WorkspaceFilesSidebar.swift`, `Views/Settings/SettingsGeneralView.swift` (+3) |
| `chevron.left` | `chevron-left` | `Views/Browser/BrowserPaneView.swift`, `Views/Detail/ReviewChangesView.swift`, `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `chevron.left.forwardslash.chevron.right` | `code` | `Models/AgentVariant.swift`, `Models/EditorTab.swift` |
| `chevron.right` | `chevron-right` | `Views/Browser/BrowserPaneView.swift`, `Views/Detail/DiffCardView.swift`, `Views/Detail/ProjectDetailView.swift` (+10) |
| `chevron.up` | `chevron-up` | `Views/Settings/SettingsGeneralView.swift` |
| `chevron.up.chevron.down` | `chevrons-up-down` | `State/AppState+LibraryScope+iOS.swift`, `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `circle` | `circle` | `Views/Detail/PRRowView.swift`, `Views/Sidebar/SidebarOutlineModel.swift` |
| `circle.fill` | `circle` | `Models/AgentVariant.swift` |
| `circle.lefthalf.filled` | `contrast` | `apps/shared/Simulator/SimView.swift` |
| `clock` | `clock` | `apps/shared/AgentChat/AgentChatHeaderBar.swift`, `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `command` | `command` | — |
| `cpu` | `cpu` | `Models/CommandPaletteItem.swift`, `Views/Settings/SettingsSection.swift`, `Views/Sidebar/MachineHomeLauncher.swift` |
| `cup.and.saucer` | `coffee` | `Models/EditorTab.swift` |
| `curlybraces` | `braces` | `Models/EditorTab.swift` |
| `delete.left` | `delete` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `desktopcomputer` | `monitor` | `State/AppState+LibraryScope+iOS.swift`, `Views/Detail/DetailView.swift`, `Views/Mesh/MeshMembershipViews+iOS.swift` (+6) |
| `desktopcomputer.trianglebadge.exclamationmark` | `monitor-x` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `diamond` | `diamond` | `Models/AgentVariant.swift`, `Models/EditorTab.swift` |
| `doc` | `file` | `Models/EditorTab.swift`, `Views/Editor/FileTreeOutlineViewController+iOSCells.swift`, `Views/Editor/FileTreeOutlineViewController.swift` (+4) |
| `doc.badge.gearshape` | `file-cog` | `Models/EditorTab.swift` |
| `doc.badge.minus` | `file-minus` | `Views/Detail/DiffCardView.swift` |
| `doc.badge.plus` | `file-plus` | `Views/Detail/DiffCardView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` |
| `doc.fill` | `file` | `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift`, `Views/Editor/FileEditorView.swift` |
| `doc.on.doc` | `copy` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `doc.text` | `file-text` | `Models/EditorTab.swift`, `Views/Detail/DiffCardView.swift`, `Views/Detail/DiffListView.swift` (+4) |
| `ellipsis` | `ellipsis` | `Views/Library/LibraryDetail.swift`, `Views/Settings/MachineParts.swift`, `Views/Sidebar/SidebarOutlineModel.swift` (+1) |
| `ellipsis.circle` | `circle-ellipsis` | `Views/Detail/WorkspaceFilesSidebar.swift` |
| `exclamationmark.circle` | `circle-exclamation-point` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `exclamationmark.triangle` | `triangle-exclamation-point` | `Views/Detail/DiffListView.swift`, `Views/Detail/ProjectDetailView.swift`, `Views/Detail/ReviewChangesView.swift` (+6) |
| `exclamationmark.triangle.fill` | `triangle-exclamation-point` | `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift`, `Views/Editor/EditorNoticeBanners.swift` (+8) |
| `eye` | `eye` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `eye.slash` | `eye-off` | `Views/Sidebar/RemoteFolderPicker+iOS.swift` |
| `folder` | `folder` | `Models/CommandPaletteItem.swift`, `Views/Detail/ProjectDetailView.swift`, `Views/Detail/WorkspaceFilesSidebar.swift` (+7) |
| `folder.badge.questionmark` | `folder-search` | `Views/Settings/SettingsAgentsView.swift` |
| `folder.fill` | `folder` | `Views/Detail/DetailView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Editor/FileTreeOutlineViewController+iOSCells.swift` (+2) |
| `function` | `square-function` | `Models/EditorTab.swift` |
| `gauge.with.dots.needle.33percent` | `gauge` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `gear` | `settings` | `Views/Settings/SettingsSection.swift` |
| `gearshape` | `settings` | `Views/Sidebar/SidebarFooter.swift`, `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `gearshape.2` | `cog` | `Models/EditorTab.swift` |
| `globe` | `globe` | `Models/CommandPaletteItem.swift`, `Models/EditorTab.swift`, `Views/Browser/BrowserPaneView.swift` (+2) |
| `hand.raised` | `hand` | `Views/Browser/BrowserPaneView.swift` |
| `hourglass` | `hourglass` | `Views/PaneGrid/PaneTabBar.swift` |
| `house` | `house` | — |
| `info.circle` | `info` | `Views/Settings/SettingsSection.swift` |
| `ipad` | `tablet` | `Views/Settings/MachinesView+iOS.swift` |
| `iphone` | `smartphone` | `Views/Settings/MachineDetail.swift`, `Views/Settings/MachinesView.swift` |
| `iphone.radiowaves.left.and.right` | `vibrate` | `apps/shared/Simulator/SimView.swift` |
| `iphone.slash` | `phone-off` | `apps/shared/Simulator/SimPicker.swift` |
| `key` | `key` | `apps/shared/AgentChat/AgentChatApprovalCards.swift` |
| `keyboard` | `keyboard` | `Views/Settings/SettingsSection.swift` |
| `keyboard.chevron.compact.down` | `keyboard-off` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `laptopcomputer` | `laptop` | — |
| `laptopcomputer.and.iphone` | `monitor-smartphone` | `Views/Settings/SettingsSection.swift`, `Views/Sidebar/SidebarFooter.swift` |
| `largecircle.fill.circle` | `circle-dot` | — |
| `line.3.horizontal.decrease` | `list-filter` | — |
| `link` | `link` | `apps/shared/Simulator/SimView.swift` |
| `list.bullet.clipboard` | `clipboard-list` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `location` | `map-pin` | `apps/shared/Simulator/SimView.swift` |
| `lock` | `lock` | `apps/shared/Simulator/SimView.swift` |
| `lock.fill` | `lock` | `Views/Editor/EditorNoticeBanners.swift` |
| `lock.shield` | `shield-check` | — |
| `magnifyingglass` | `search` | `Views/PaneGrid/PaneTabBar.swift` |
| `macwindow` | `app-window` | `Views/Settings/SettingsSection.swift` |
| `minus.circle` | `circle-minus` | — |
| `minus.circle.fill` | `circle-minus` | — |
| `minus` | `minus` | `Views/Settings/MachineParts.swift` |
| `moon` | `moon` | `Models/EditorTab.swift` |
| `moon.zzz` | `moon-star` | — |
| `network` | `network` | — |
| `number` | `hash` | `Models/EditorTab.swift` |
| `paintbrush` | `paintbrush` | `Models/EditorTab.swift`, `Views/Settings/SettingsSection.swift` |
| `paperclip` | `paperclip` | `Views/Terminal/TerminalPaneView+iOS.swift` |
| `pause.fill` | `pause` | `Views/Sidebar/SidebarOutlineModel.swift` |
| `pencil` | `pencil` | `apps/shared/AgentChat/AgentChatApprovalCards.swift` |
| `person` | `user` | `Views/Detail/PRRowView.swift` |
| `person.3` | `users-round` | `Models/CommandPaletteItem.swift` |
| `person.badge.key` | `key` | `Views/Browser/BrowserPaneView.swift` |
| `person.fill` | `user` | `Views/Browser/BrowserPaneView.swift` |
| `photo` | `image` | `Views/Terminal/TerminalPaneView+iOS.swift`, `apps/shared/AgentChat/AgentChatComposerBox.swift`, `apps/shared/AgentChat/AgentChatTranscriptViews.swift` (+2) |
| `photo.on.rectangle` | `images` | `apps/shared/AgentChat/ChatImagePicker.swift` |
| `plus` | `plus` | `Views/PaneGrid/PaneTabBar.swift`, `Views/Settings/SettingsAgentsView.swift`, `Views/Sidebar/SidebarFooter.swift` (+4) |
| `plus.bubble` | `message-circle-plus` | — |
| `plus.circle` | `circle-plus` | — |
| `point.3.connected.trianglepath.dotted` | `git-commit-horizontal` | `Views/Detail/ReviewChangesView.swift`, `Views/Settings/MachinesView.swift` |
| `power` | `power` | `apps/shared/Simulator/SimPicker.swift` |
| `record.circle` | `circle-dot` | `apps/shared/Simulator/SimView.swift` |
| `rectangle.dashed` | `square-dashed` | `Views/PaneGrid/PaneCellView.swift` |
| `rectangle.split.1x2` | `rows-2` | `Views/PaneGrid/PaneTabBar.swift` |
| `rectangle.split.2x1` | `columns-2` | `Views/PaneGrid/PaneTabBar.swift` |
| `rectangle.split.2x2` | `grid-2x2` | `Views/Detail/DetailView.swift`, `Views/Sidebar/SidebarOutlineModel.swift` |
| `rotate.right` | `rotate-cw-square` | `apps/shared/Simulator/SimView.swift` |
| `s.square` | `square-code` | `Models/EditorTab.swift` |
| `safari` | `compass` | — |
| `server.rack` | `server` | `Models/EditorTab.swift` |
| `shield` | `shield` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `shield.checkered` | `shield` | — |
| `sidebar.left` | `panel-left` | `ContentView.swift`, `Views/Detail/DetailView.swift`, `Views/Detail/RootCheckoutDetailView.swift` (+3) |
| `sidebar.right` | `panel-right` | `Views/Detail/DiffListView.swift`, `Views/Detail/WorkspaceFilesLayout.swift` |
| `speaker.minus` | `volume-1` | `apps/shared/Simulator/SimView.swift` |
| `speaker.plus` | `volume-2` | `apps/shared/Simulator/SimView.swift` |
| `square` | `square` | `Views/Sidebar/SidebarOutlineModel.swift` |
| `square.and.pencil` | `square-pen` | — |
| `square.grid.2x2` | `layout-grid` | — |
| `square.stack` | `square-stack` | `Views/Sidebar/SidebarOutlineModel.swift` |
| `square.stack.3d.up` | `layers` | — |
| `stop.circle.fill` | `circle-stop` | `apps/shared/Simulator/SimView.swift` |
| `stop.fill` | `square` | `apps/shared/AgentChat/AgentChatComposerBox.swift` |
| `swift` | `bird` | `Models/EditorTab.swift` |
| `terminal` | `terminal` | `Models/AgentVariant.swift`, `Models/EditorTab.swift`, `Views/ErrorViews.swift` (+2) |
| `text.alignleft` | `text-align-start` | — |
| `text.bubble` | `message-square-text` | — |
| `text.cursor` | `text-cursor` | — |
| `textformat.size` | `a-large-small` | `apps/shared/Simulator/SimView.swift` |
| `tray` | `inbox` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `tray.full` | `inbox` | `apps/shared/AgentControl/AgentControlView+iOS.swift` |
| `viewfinder` | `scan` | `apps/shared/Simulator/SimView.swift` |
| `waveform.path.ecg` | `activity` | — |
| `wifi` | `wifi` | — |
| `xmark` | `x` | `Views/Browser/BrowserPaneView.swift`, `Views/Library/LibraryColumn.swift`, `Views/Library/LibraryFields.swift` (+7) |
| `xmark.circle` | `circle-x` | `Views/PaneGrid/PaneTabBar.swift` |
| `xmark.circle.fill` | `circle-x` | `Views/Detail/PRRowView.swift`, `Views/Detail/RootCheckoutDetailView.swift`, `Views/Detail/WorktreeDetailView.swift` |
| `xmark.octagon` | `octagon-x` | `apps/shared/AgentChat/AgentChatTranscriptViews.swift` |
| `xmark.rectangle` | `square-x` | `Views/PaneGrid/PaneTabBar.swift` |
