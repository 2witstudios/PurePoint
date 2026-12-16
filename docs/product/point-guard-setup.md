# Point Guard setup and device access

**Maturity: SPECIFIED** | ID Prefix: PGSET | Dependencies: `architecture/distribution.md`, `architecture/desktop-app-integration.md`, `architecture/module-structure.md`, `architecture/daemon-engine.md`

## Purpose

A fresh supported Mac installs PurePoint, configures Pi through native provider login and chats without external Node/npm/Pi/repository setup. Phones and tablets that have joined the mesh use the same Point Guard through a mesh device session. This scoped spec governs Pi bridge setup and the bridge's side of device sessions, not mesh enrolment or daemon-to-daemon transport. Existing shell and split panes remain.

## Conceptual Model

The app owns a packaged Node bridge and its Pi child for the app's lifetime. Pi owns native durable credentials and sessions. A private per-user managed directory owns runtime selection, local principals and readiness. Owner admin and desktop chat are separate local channels with separate tokens. The bridge listens on no network port: phones and tablets are mesh devices (C46/C47) whose `pu-device/1` sessions the daemon's mesh edge terminates and hands to the bridge over the daemon's local `device.sock`. A device's mesh grants decide what it may do, including Point Guard chat (`point_guard`).

## Research Notes

**Researched: 2026-10-09**, baseline c0d14120ef0f62d7a8f7790bf022e7ebe7b2d856. Existing bridge preserves native sessions and central queue/Stop ownership; rewriting loses established behavior. Existing setup required developer skills/cwd.

Pinned installed Pi 1.1.0 declarations/implementation (runtime builder) expose CredentialStore/AuthStorage read/list/modify/delete and provider.auth.oauth/apiKey.login interactions, not AuthStorage.login. Provider capabilities must come from pinned catalog. Auth updates need cancellation/generation check inside credential lock, private canonical auth storage and sanitized errors. Source: [Pi v1.1.0](https://github.com/earendil-works/pi/tree/v1.1.0/packages/ai).

App Process supervision fits approved app lifetime; launchd would add continuous service scope. State outside bundle and exclusive startup ownership preserve updates and prevent collision adoption. Distribution research compares migration and supervision alternatives; ad-hoc artifact CI and protected Developer ID proof are separate.

## Decisions

! [PGSET-001] Reuse Pi 1.1.0 bridge with supported packaged Node, all npm transitive/resources and versioned Point Guard/pu instructions — preserves Pi behavior and removes end-user development dependencies.
! [PGSET-002] The app owns the exclusive bridge and bundled Pi child and waits for them before update replacement. The local daemon owns selected ACP chat processes under CONV-014.
! [PGSET-003] Native provider auth uses catalog capabilities and guarded asynchronous SDK interaction — no unsupported OAuth promise or stale credential overwrite.
! [PGSET-004] Phones and tablets reach Point Guard only as mesh devices, over a `pu-device/1` session the daemon terminates and hands to the bridge on `device.sock` — the bridge has no network listener, pairing, enrollment or device credential of its own, so the mesh is the one way a device reaches a computer (C47).
! [PGSET-005] Owner admin and local desktop chat are separate local channels; separate private admin-token and desktop-chat-token are provisioned — device sessions never gain setup/provider admin rights. Desktop stable client identity is bound to its local credential, not an arbitrary incoming header.
! [PGSET-006] Preserve native session/auth and runtime selection outside the bundle — update restores durable state without replaying uncertain prompts.

## Requirements

- Given empty HOME and no external Node/npm/Pi/skills, should launch the relocated complete artifact with native default home or selected valid cwd.
- Given missing credentials, should offer only supported provider OAuth/API-key flows with native prompts, cancel, expiry and provider-change handling; never log credentials.
- Given stale/canceled/expired login, should reject its credential commit under the storage lock even when newer credentials exist.
- Given app/service restart or bundle replacement, should restore selected session/provider/cwd; owned children stop before replacement; uncertain messages remain manual recovery.
- Given startup lock/listener collision, should fail closed and show actionable recovery without adopting/killing another process.
- Given a device session, should take the device's identity from the daemon's `device_session` line (its mesh member ID), refuse an upgrade carrying `Authorization` or a client ID other than that member ID, and refuse any request whose client ID differs.
- Given a device session, should deny provider/config/admin access and never expose local owner credentials.
- Given composed candidate, should pass independent complete exact-head review and applicable CI, both advertised package architectures, nested ad-hoc signing/entitlements/launch and state-preserving replacement fixture; human Developer ID/notarization/device acceptance stays pending.

### Point Guard chat access from device grants

Terminal and workspace grants bound a device's direct controls, but Point Guard itself has a shell and the bundled `pu` CLI. Chat is therefore gated by the device's mesh grants, enforced by the bridge before any chat op reaches Pi and before any snapshot or editor offer is broadcast. The bridge asks the daemon for them (`check_grant`, any project) on a connection bound to the device's session, before each request and whenever the daemon applies a new policy.

! [PGSET-012] Point Guard chat follows the device's grants: reading needs `point_guard` and View (`attach`); sending needs `point_guard`, Control (`input`) and management (`create_worktree`) — chat send is effectively full control of the computer, so it takes the broadest grant. The View preset holds `point_guard`, so View and Control read and Manage sends. Tagging Point Guard's own `pu` calls with the requesting device is a separate defense-in-depth item.

- REQ-PGSET-001: Given a device chat op, should derive the device's chat access from its current grants and check it before dispatch: `sync`, `sessions` and `history` need read; `send` (every mode), `stop`, `new`, `resume` and `answer` need send; any other non-terminal op is rejected without dispatch.
- REQ-PGSET-002: Given a chat snapshot or editor offer, should deliver it only to device sockets whose chat access is read or send.
- REQ-PGSET-003: Given a policy that changes a device's grants, should re-ask them for its open sockets at once, stop its chat broadcasts when chat drops to off, and push the derived chat access to its connections.
- REQ-PGSET-004: Given a grant check the daemon refuses, should treat chat as off (fail closed); given one the daemon can't answer, should fail the request and keep the grants as they were; loopback desktop chat is the owner and always sends.
- REQ-PGSET-005: Given device access management, should offer it in Settings › Devices (Mac, Windows) and `pu mesh grant`/`ungrant`/`revoke`, not in Point Guard setup.
- REQ-PGSET-006: Given a device with read-only chat, should show the conversation and history with sending, new/resume and extension answers disabled and explained; given off, should lock chat with an explanation while the session stays up; a live change should apply without reconnecting.

Device: `permissions` results and events include the derived `chat: off|read|send`. `device_hello` lists the `point_guard` feature only when the bridge runs Point Guard (the managed runtime, not the daemon's own headless bridge).

### Choosing an ACP backend

- The owner can choose **Pi**, **Pi (ACP)**, **Claude Code (ACP)** or **Custom ACP agent** under Settings › Point Guard. Existing configurations select Pi. Apply an absolute adapter executable and optional arguments, one per line. Only the local owner setup endpoint accepts configuration.
- Pi (ACP) uses a compatible adapter, for example `pi-acp` from `@rivet-dev/pi-acp`, which launches Pi in native RPC mode. Claude Code (ACP) uses `claude-agent-acp` from `@agentclientprotocol/claude-agent-acp`, which uses the Claude Agent SDK. This is a separate route from the native Claude Code stream-json driver used by ordinary chat agents. Install the adapter and configure authentication on the host using its documented, provider-supported setup. For Claude Code, provision API authentication in the adapter's environment outside PurePoint and follow [Anthropic's Claude Code authentication guidance](https://code.claude.com/docs/en/legal-and-compliance). Keep all credentials out of Point Guard's command and arguments. PurePoint does not collect, store, forward or broker Claude subscription credentials. Adapter-specific controls appear once the host negotiates them. The private ACP route accepts one active submission through the selected session's grant-checked send path. Managed-chat native follow-up is a separate route. Bundled Pi handles steering and follow-up through its own RPC queue.
- A backend change preserves each backend and folder's selected conversation and history. If the current turn is active, stop it or wait for it to finish before applying a different backend. Owners can switch back to bundled Pi and reopen existing Pi conversations with their prior provider and working folder.
- A supported model or mode change can reopen the selected ACP conversation after idle eviction or a daemon restart. The adapter's session response confirms the reopen. A failed or timed-out reopen preserves the selected conversation and its history.
- An ACP Point Guard read requires chat read access. Every action requires send. The bridge rechecks the device's current grants before dispatch and after the daemon reply, including for queued bridge requests. It always uses the local daemon and owner-selected folder. Device-supplied agent, machine, command and folder fields cannot select a target. The bridge publishes the desktop owner's selected adapter, folder and conversation catalog to a private daemon-state file. It holds distinct read and mutation credentials in memory and rotates them on selection changes. Devices receive transcript and feature metadata without IPC credentials. Reads and polls never start a process, including the login-shell probe. A detached or older device must refresh the selected conversation before its next action.

### Chat agent conversations from device grants (CHAT-5.1)

Chat agents have no terminal, so a device reaches them through the daemon's conversation IPC, relayed by the bridge (`bridge/conversations.js`) to the agent's machine on daemon connections bound to the device's session, so the daemon also checks each request against the device's grants. DEC-6: the bridge's own gate follows the terminals grant, not management, because acting on a chat agent is the same reach as typing into its terminal.

| Preset | Terminals | Read conversations | Act on conversations | Point Guard chat |
|---|---|---|---|---|
| Manage | Control + management | yes | yes | send |
| Control | Control | yes | yes | read |
| View | View | yes | no | read |
| No grant | Off | no | no | off |

- REQ-PGSET-007: Given a conversation op from a device, should check its access before contacting any daemon: `conversation_get`, `conversation_poll` and `conversation_files` (the agent's files for the `@` menu, read-only through `fs_list`) need View or Control; `conversation_send`, `conversation_respond`, `conversation_interrupt`, `conversation_set_model`, `conversation_set_mode`, `conversation_steer`, `conversation_unqueue`, `conversation_compact`, `conversation_retry` and `conversation_attach` need Control; Off gets nothing.
- REQ-PGSET-008: Given an allowed op, should forward its payload unchanged to the named machine's daemon as that request type and return the daemon's reply, or its refusal message and code, unchanged.
- REQ-PGSET-011: Given a read reply larger than the device's message size, should keep it within 3 MiB: a snapshot drops its oldest items (counted in `omitted_items`), a lone huge item has its long strings cut, and changes too large to send whole are replaced by a fresh snapshot; a daemon frame beyond the bridge's 16 MiB read bound is asked for again with fewer items.
- REQ-PGSET-009: Given a downgrade, should cancel the device's conversation acts in flight, withhold their results and refuse further acts, and push `conversations: off|read|act` with its permissions.
- REQ-PGSET-010: Given an attachment for a chat agent, should relay its chunks to the agent's machine (`attach_file`) and return the stored path for `conversation_send.attachments`.

The device polls (CONV-016): every 1 s while a turn is starting or working or a request awaits an answer, every 3 s otherwise while on screen; the mobile README holds the client protocol notes.

### Existing native Pi directory permissions

Given an existing user-owned native Pi agent directory with group/other read or traverse permissions but no group/other write permissions, should reuse it without changing its mode or canonical auth/settings/session data. New native directories are created owner-only (0700). Existing native directories must be real directories, not symlinks, and owned by the current user; reject group/other-writable directories with sanitized actionable recovery. Native auth files remain strictly owner-only regular files with valid JSON; unsafe/corrupt files are never silently repaired. Managed Point Guard directories remain strictly owner-only.

Pi 1.1.0 settings initialization can create the native directory using the process umask; typical 0755 permissions are compatible with a private 0600 auth file. Requiring managed-state directory permissions for this existing Pi directory incorrectly rejects normal terminal installations.

## Sum Sheet

packaged ∧ nativeAuth ∧ durableState ∧ appOwned ∧ meshDevicesOnly ∧ grantGatedChat ∧ noReplay ∧ independentReview ∧ exactHeadCI. ProductionActivation ⇒ ownerAcceptance ∧ protectedSigning.

## Interfaces

**Bundle (macOS).** `Contents/Resources/PointGuard/{runtime-manifest.json,bridge/,docs/,support/,node_modules/}`; executables `Contents/Helpers/{point-guard-node,pu,point-guard-lock}`. Manifest `schemaVersion: 1`, `contractVersion: 1`, `piVersion`, `nodeVersion`, `architecture` (`arm64`|`x64`), `sourceSHA`, and paths relative to the manifest: `node` `../../Helpers/point-guard-node`, `pu` `../../Helpers/pu`, `lockHelper` `../../Helpers/point-guard-lock`, `entry` `bridge/main.js`, `instructions` `docs/point-guard.md`, `workflowPackage` `support/pointguard-workflows`, `skills` `support/{pu,pu-cli}/SKILL.md`. All referenced support files are vendored and versioned; the manifest is written before signing. Linux: the phone access payload (DIST-008, `product/linux-phone-host.md`).

Windows (WIN-9.3): the same launch from `<resource dir>\PointGuard\` (`bin\node.exe`, `layout: "windows"` manifest with a SHA-256 seal in place of the code signature), state in `%LOCALAPPDATA%\PurePoint\point-guard`, admin over the owner pipe, stdin as the app lifetime channel; see `docs/product/windows-app.md` (Point Guard runtime).

**Launch.** The app runs the explicit Node path with `bridge/main.js --managed`. Env: `POINT_GUARD_STATE_DIR` (default `~/Library/Application Support/PurePoint/PointGuard`), `POINT_GUARD_PU_PATH` (absolute bundled `pu`), `POINT_GUARD_PU_HOME` (`~/.pu`), `POINT_GUARD_LOCK_HELPER_PATH`, `POINT_GUARD_INSTANCE_ID`, `POINT_GUARD_APP_LIFETIME=stdin`, and optional `PI_MOBILE_CWD`. The app removes `PU_AGENT_ID`, `PU_PROJECT_ROOT`, `NODE_OPTIONS`, `NODE_PATH`, `PI_MOBILE_SESSION`, `PI_MOBILE_TOKEN_FILE` and `PI_MOBILE_PU_SKILL` and puts the bundled `pu` directory first on `PATH`. The Pi child gets no `POINT_GUARD_*` variable except `POINT_GUARD_PU_PATH`, `POINT_GUARD_MANAGED`, `POINT_GUARD_PERSONAL_DIR` and `POINT_GUARD_WORKFLOW_SOURCE`. The native Pi agent directory is unchanged.

**State** (directory 0700, files 0600): `runtime.json` (`schemaVersion`, `desktopClientId`, `selectedSessionPath`, `provider`, `model`, `cwd`); `admin-token`; `desktop-chat-token`; `admin.json` (`schemaVersion`, `phase`, `instanceId`, `pid`, `contractVersion`, `nativeChatURL`, `hostKind`, `hostLabel`, `desktopClientId`, `sessionId?`, `provider?`, `model?`, `cwd`, `recovery?`, and `adminURL` or `adminSocket`); `error.json` on startup failure (`schemaVersion`, `code`, `message`, `recovery`, sanitized, never SDK raw text or secrets); `personal/`. No token appears in a descriptor or on stdout. The app reads the private tokens and `admin.json` directly. `runtime.json`'s `desktopClientId` is authoritative once stored; `POINT_GUARD_CLIENT_ID` seeds only its first creation.

**Owner admin.** macOS: a loopback HTTP server on `127.0.0.1` and an ephemeral port (`adminURL`); Linux: a Unix socket `<state>/admin/admin.sock` (`adminSocket`, LPH-006); Windows: the owner pipe. `POST /admin/v1` with `Authorization: Bearer <admin-token>` and JSON `{operation, …}`. Requests with `Origin` are refused, other methods get 405, bodies are at most 64 KiB; errors are `{ok:false,error:{code,message}}`, success `{ok:true,result}`. Device sessions never reach it. Operations:
- `status` → the `admin.json` status fields.
- `backend.get`, `backend.configure` → the ACP backend choice (idle-only).
- `providers` → `{providers:[{id,name,oauth,apiKey,configured,models:[{id,name}]}]}`.
- `auth.start {provider,type:oauth|api_key}` → `{attemptId,expiresAt}`; starts the async SDK flow (API-key and OAuth use the same interaction).
- `auth.status {attemptId}` → `{attemptId,provider,type,status:pending|complete|canceled|expired|failed,expiresAt,events:[],prompt?,error?}`; events carry SDK auth URLs and device codes only, never credential values, and are never persisted or logged. A complete attempt includes `restartRequired: true`.
- `auth.respond {attemptId,promptId,value}`; a stale prompt is rejected. Credentials are input only on the admin channel.
- `auth.cancel {attemptId}`. A provider change or new attempt supersedes the active one; the generation is checked inside the credential lock.
- `model.select {provider,model}`: idle-only RPC `set_model`, then durable state.
- `runtime.configure {cwd}` and `runtime.restart` → `{restartRequired:true}`, idle-only; the app stops the exact owned process and relaunches it, preserving the selected session, never adopting a PID from an earlier descriptor and never replaying prompts.
- `runtime.stop`: graceful owned exit, idle-only (the app waits for the process).

**Desktop chat.** A separate loopback WebSocket listener (`nativeChatURL`) authorized only by `desktop-chat-token`, with the client ID fixed to `desktopClientId`; the header and message client IDs must match it. The admin-token never authorizes chat.

**Devices.** The bridge parks connections at `<POINT_GUARD_PU_HOME>/mesh/device.sock` (on Windows, the daemon's pipe named from it). For each session the daemon writes one `device_session` line (`session`, `member_id`, `mesh_id`, `computer`, `policy_version`, …) and then the device's bytes: the bridge's v1 WebSocket wire (`GET /v1`). The bridge answers `device_hello` first, then serves terminals, workspaces, browsers, conversations, push, `policy_get`, `mesh.presence` and (here) Point Guard chat through the same handler as desktop chat, under the device's grants. The daemon side is DAEMON-017 (device sessions) in `architecture/daemon-engine.md`.

## Edge Cases

Refuse insecure/malformed/unknown-schema existing state instead of resetting it. No descriptor adoption unless it belongs to the exact owned child and startup instance. App update/restart cannot erase auth, session selection or local recovery receipts. No credential in public readiness stdout. Reconnect never resends prompts.

### Native setup-only persistence edge case

**Researched: 2026-10-09**, pinned Pi 1.1.0 producer artifact proof. The SDK intentionally defers creating an empty new session file until conversation and can report unknown/unknown as a no-credential placeholder model. Persisting that placeholder then restoring via set_model causes a clean-install second launch to fail. Only catalog-valid selections are durable provider/model choices; an invalid old selection shows a setup notice. The managed adapter explicitly persists the native empty session tree with a small version-pinned SessionManager adapter, without fake user/assistant messages or changing nonmanaged Pi behavior. Prove native empty-tree roundtrip and relocated restart before first prompt as well as after conversation; preserve queue ownership and never replay prompts.

Actionable startup errors are sanitized code/message/recovery with schemaVersion, exact pid and instanceId; the native app displays only the matching owned launch. No old error descriptor may identify a current recovery action.

### Uncertain auth cleanup and folder recovery

Native setup retains pending auth cleanup IDs until an explicit successful cancel receipt; transport failure reports uncertainty and exposes retry, without replacing newer active UI. Missing saved cwd is recoverable via an explicit owner-selected folder before readiness; next owned launch validates durable schema/private state before accepting the override. Corrupt/unknown runtime state is never edited by folder recovery.

### Owned cleanup lifetime

The Mac launch supplies a private stdin pipe with `POINT_GUARD_APP_LIFETIME=stdin` and retains its writer for the owned child. The bridge observes EOF/error before startup awaits and follows its SIGTERM cleanup path when the app exits, including forced updates/restarts that bypass the native Quit delegate. Cleanup fences requests, stops RPC, drains accepted writes and releases both kernel locks before replacement. An app-owned replacement retries kernel acquisition for up to five seconds while its predecessor drains; a remaining live owner still fails closed. Normal Quit still waits for the exact owned child and preserves the busy-run confirmation. Terminal launches without this app-only marker do not watch stdin. No stale PID adoption, foreign process termination or lock-file deletion is permitted.

Pending OAuth cleanup belongs to the exact app-owned launch. Only confirmed exit of that owned child invalidates the SDK attempts; foreign exit notifications never discard cleanup. Fence late start/cleanup responses by launch lifetime as well as UI generation, so an exited runtime cannot resurrect IDs or block a new runtime. A folder override selected before readiness is one-shot: clear it after owned readiness, and clear it after an accepted ready runtime.configure so durable cwd remains authoritative on the next launch.

### PR192 recovery and native termination reconciliation

Crash recovery uses kernel-managed advisory exclusive locks on permanent private regular-file inodes, held by an app-owned packaged helper until explicit close or owner EOF. Never unlink a marker because its PID is absent/dead; private-file validation and kernel acquisition, not metadata, establish ownership. Before durable mutations assert the holder is still owned/live; unexpected holder loss invalidates setup writes and closes the bridge's listeners and device connections. Preserve existing runtime state when reacquiring after a crash. Concurrent startup, symlink/public/foreign files and unknown schemas fail closed. Runtime owns the packaged helper/API/CI.

A rejected idle-only stop during Quit must offer visible native feedback with Cancel and an explicit Stop Pi and Quit choice. Only that deliberate choice may request SIGTERM of the exact app-owned child during busy work; await owned child/RPC/helper exit before replying termination may proceed. Timeout keeps termination/update paused with visible error; no unconditional terminate-true fallback. Pi-session/draft recovery persists; uncertain prompts never replay.

Advisory helper contract: manifest.paths.lockHelper is ../../Helpers/point-guard-lock; native passes explicit POINT_GUARD_LOCK_HELPER_PATH. Runtime-only separate pu-cli binary pu-point-guard-lock avoids shared main.rs. bridge/lock-helper.js acquirePrivateLock({file,helperPath:env.POINT_GUARD_LOCK_HELPER_PATH,onLost}) returns held/assertHeld/release/holderPid/identity/lost.

The Node owner opens and RETAINS the private nofollow lock file descriptor; helper inherits that same open-file description at stdio fd3 and acquires flock on it. Helper never explicitly LOCK_UN. Kernel ownership therefore survives unexpected helper exit while Node still holds its descriptor: queued/submitted writes drain before parent descriptor closes, preventing another writer from reacquiring during a stale in-flight rename. Observed helper loss still fences new operations and closes sockets; uncertain IO is never replayed. Parent crash closes its descriptor and helper stdin; helper exits and last descriptor close releases ownership. Other child processes must not inherit the retained lock descriptor. Do not accept a helper-only descriptor or documented concurrent-commit window as an equivalent implementation. Prove helper crash plus delayed owner IO excludes a second writer until drained release, and prove bridge crash permits same-inode restart preserving state.

Platform research: [Apple flock(2)](https://developer.apple.com/library/archive/documentation/System/Conceptual/ManPages_iPhoneOS/man2/flock.2.html) confirms dup/fork descriptors share one advisory lock and explicit unlock in the child removes the parent's protection. Retaining the parent descriptor and never sending LOCK_UN is therefore part of the contract, verified by actual macOS helper-loss/exclusion tests rather than inferred from PID metadata.

### Simulator Keychain proof and signing boundary

The exact4f50765 CI host built successfully but failed before XCTest launch: exported Apple crash diagnostics report SIGKILL, CODESIGNING/Taskgated Invalid Signature. Xcode's linker embedded its simulator application identifier in `__TEXT,__entitlements`; adding iOS access entitlements afterwards to the host macOS ad-hoc signature made that host unlaunchable. This is a CI signing defect, not proof that Keychain is working.

Provide the private Keychain access group through a simulator-only Xcode entitlement input, expanded with Xcode's application prefix and bundle identifier. Keep device/production signing separate. Verification is read-only: inspect every simulator executable slice's embedded identity/group and its normal ad-hoc signature, never repair by attaching restricted iOS rights to the host signature. The real save/read/delete/migration XCTest must still run and pass; parser/signature checks cannot replace it. Preserve failure diagnostics and exact candidate attribution. Apple documents entitlement expansion/diagnosis in [TN2415](https://developer.apple.com/library/archive/technotes/tn2415/_index.html); the simulator-section and failure evidence here comes from actual Apple Xcode build/crash output, not an assumption about Developer ID/notarization.

### Dispatched controller work is part of the ownership drain

Independent GitHub Codex review at4f50765 found that an unused `controller.accepting` assignment did not fence requests and shutdown did not await the controller serialization queue. The retained-FD barrier therefore must cover accepted controller requests and administrative exclusive actions as well as store writes. Fence new requests, queued actions and RPC writes immediately on shutdown/loss; close listeners and cancel the owned RPC transport to unblock pending work; await all accepted controller work before closing runtime holders. Concurrent shutdown callers share the same drain promise. Already uncertain prompts are never retried. A disposable real-runtime delayed-action/helper-kill test must show the second writer remains excluded until that action drains. Bundled helper/CLI crate and workspace dependency changes must route through architecture/signing/relocated package proofs, not only macOS compilation.

## Personal assistant prompt and native workflows (PGSET-SOUL-1)

**Researched: 2026-10-10**, Pi 1.1.0 installed declarations and implementation are the versioned API authority. [Hermes personality](https://hermes-agent.nousresearch.com/docs/user-guide/features/personality/) separates global identity from project context and seeds only missing personal files. [OpenClaw system prompt](https://docs.openclaw.ai/concepts/system-prompt) distinguishes tool availability from skill instructions. [Viktor caching](https://viktor.com/research/how-we-built-viktor-around-prompt-caching) describes stable compositional prompts (vendor account, no inspected harness). These patterns inform the scoped personal-file feature; they do not advance the immature daemon memory architecture or authorize background extraction.

! [PGSET-007] Point Guard is a general personal assistant with candid, curious, practical, warm and resourceful judgment — mundane questions, computer tasks and coding are all valid work, with response and checkpoint size adapted to the actual request and existing authorization. No rigid autonomy modes, sports identity or emotional-state machine.
! [PGSET-008] Private managed personal/SOUL.md and personal/USER.md are editable, seeded only when absent, independent of selected project and preserved on upgrades — product-owned operating guidance stays bundled and separate. USER.md stores only explicitly stated lasting preferences when the user requests saving them; no automatic rewriting or extraction.
! [PGSET-009] Use supported Pi before_agent_start structured sections and command-context reload — preserve default prompt/tool/skill guidance and native session transitions/deltas without watchers or in-flight mutation. Fresh reads occur at each new user-run boundary; resumed and compacted conversations get current sections on their next run.
! [PGSET-010] Bundle complete pinned Pointguard trees, licenses and separate explicit Pi adapters in native package format — progressive native skill discovery and package identity/dedup remain authoritative. An explicitly configured local Pi package root replaces the bundled workflow counterpart, never silently adds a second copy. Native same-name skill resolution and diagnostics remain visible; optional missing dependencies do not hide workflows.
! [PGSET-011] /pointguard info reports personal paths, workflow source/revision, native skill collisions, registered versus active tools and executable dependencies; The info report is display-only: it persists in the transcript but a Pi context handler filters it out of every model request. /pointguard reload waits for idle then uses Pi reload — no custom RPC-invisible overlay, public HTTP API or new settings UI. Restricted managed PATH means PageSpace/browser/desktop dependencies require explicit setup, not assumed installed connectors.

### Requirements

- Given a storage question, should use actual shell evidence and answer directly without mandatory plan/task records; given supported noncoding work, should use the relevant available tools.
- Given requested checkpoints, should honor them; given coding delivery, should load relevant project policies/specs/skills and complete authorized delivery without a new permission relay.
- Given new, resumed or compacted conversation and edited personal files, should apply current relevant structured sections exactly once at the next run boundary while preserving native prompt/tool/skill guidance.
- Given restart or bundle update, should preserve existing personal customizations, auth, native settings and sessions; given unsafe personal file symlink/permissions/type/size, should report actionable failure without overwriting it.
- Given a clean home and relocated complete bundle, should load default prompts and all packaged workflows without external checkout, Node or Pi; imported source bytes, scripts and relative references should survive relocation.
- Given same-name/local/symlink packages, should select the explicit local package counterpart once using native package resolution, preserve native skill deduplication and report source/collision diagnostics.
- Given optional absent AIDD/PageSpace/browser dependencies, should keep useful workflows discoverable and state actual limitations at use; should never claim unavailable connectors or silently install/configure them.
- Given /pointguard info or reload over RPC, should emit supported notices/plain content and use the native idle/reload lifecycle; existing dialogs, tool outputs, cancellation and teardown should retain their contracts.

### Interface and edge cases

POINT_GUARD_WORKFLOW_SOURCE is an explicit absolute local Pi package root for development; package.json must declare the pi manifest. POINT_GUARD_PERSONAL_DIR passes only the managed personal directory to the child; service secrets and builder PU identity remain excluded. Bundled Point Guard extension/package and selected workflow package load through native package resource resolution without changing personal Pi settings. /pointguard info distinguishes presence, registration and active capabilities; credentials are never included. Empty personal files are deliberate edits and remain empty. Files are bounded, owner-private regular files. Edits during an active model request take effect only at the next prompt boundary; reload waits for idle. Native skill duplicate-name warnings determine winner rather than a parallel search registry.

Marketplace packages require published artifact/engine/dependency/RPC qualification before bundling. No new third-party browser/desktop package is activated as part of core soul delivery; exact packed candidate findings and remaining host permission proofs accompany the handoff.
