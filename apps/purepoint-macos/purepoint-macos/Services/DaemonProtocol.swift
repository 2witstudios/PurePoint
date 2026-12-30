import Foundation

// MARK: - Protocol types matching crates/pu-core/src/protocol.rs

nonisolated enum KillTarget: Encodable {
    case agent(String)
    case worktree(String)
    case all

    func encode(to encoder: Encoder) throws {
        switch self {
        case .agent(let id):
            var container = encoder.container(keyedBy: DynamicCodingKey.self)
            try container.encode(id, forKey: .key("agent"))
        case .worktree(let id):
            var container = encoder.container(keyedBy: DynamicCodingKey.self)
            try container.encode(id, forKey: .key("worktree"))
        case .all:
            var container = encoder.singleValueContainer()
            try container.encode("all")
        }
    }
}

nonisolated enum SuspendTarget: Encodable {
    case agent(String)
    case all

    func encode(to encoder: Encoder) throws {
        switch self {
        case .agent(let id):
            var container = encoder.container(keyedBy: DynamicCodingKey.self)
            try container.encode(id, forKey: .key("agent"))
        case .all:
            var container = encoder.singleValueContainer()
            try container.encode("all")
        }
    }
}

nonisolated struct SwarmRosterEntryPayload: Codable {
    let agentDef: String
    let role: String
    let quantity: Int

    enum CodingKeys: String, CodingKey {
        case agentDef = "agent_def"
        case role, quantity
    }
}

nonisolated extension DaemonRequest {
    /// Whether the daemon doing this request twice leaves the same result as doing it once,
    /// without a second answer being an error, so a request that may already have reached it
    /// can be sent again. Status reads, renames and killing one named agent qualify (killing
    /// an agent that is already gone succeeds). A broad kill (`.all`, `.worktree`) does not:
    /// the daemon resolves its targets from the manifest on each call, so a resend could kill
    /// agents spawned between the two attempts. Nor does anything that creates, spawns or
    /// deletes.
    var isIdempotent: Bool {
        switch self {
        case .health, .openMachineHome, .spawnMachineHome, .status, .rename, .kill(_, .agent), .pushRegister,
            .pushUnregister: true
        default: false
        }
    }

    /// The request's case name, for logs: never its payload, which can hold a prompt.
    var logName: String {
        Mirror(reflecting: self).children.first?.label ?? String(describing: self)
    }
}

nonisolated enum DaemonRequest: Encodable, Sendable {
    case health
    /// Whether the daemon of this Mac takes this app's proof that it asks (`AppProof.check`).
    case appProof
    /// A device's first request on its `pu-device/3` session: this app's protocol version.
    case deviceHello(protocolVersion: Int = DaemonProtocol.version)
    /// What this device may do on the machine; with `subscribe`, again on every change.
    case deviceGrants(subscribe: Bool)
    /// The signed policy in force on the machine (C19).
    case meshPolicyGet
    /// Where the hub hears each machine (C36).
    case meshPresence
    /// The mesh this daemon belongs to and its roster (`mesh_status`).
    case meshStatus
    /// The mesh's per-computer state as a stream of raw frames (C44): a snapshot, then events.
    /// Any request on the connection ends it.
    case subscribeMesh
    /// What this computer may call on `member` by the signed policy (C43): a hint for greying.
    case meshEffectiveGrants(member: String)
    /// Where the project at `projectRoot` (a local checkout) can have worktrees (MESH-PLACE).
    case projectLocations(projectRoot: String)
    /// Put `commit` from the local checkout at `projectRoot` in the hub's mirror (MESH-MIRROR).
    case mirrorPublish(projectRoot: String, commit: String)
    /// On an admin: add a grant and re-sign the policy (C42).
    case meshGrant(MeshGrants.Grant)
    /// On an admin: revoke a member and re-sign the policy (C20). An admin the recovery key made takes
    /// that key (MESH-ISSUE.23), with which `others` says who stays an admin.
    case meshRevoke(member: String, recoveryKey: String? = nil, others: MeshKeepAndDrop = .init())
    /// On an admin: give a member a new roster name and re-sign the policy (MESH-NAME).
    case meshRename(member: String, name: String)
    /// On an admin: remove exactly one of a member's grants and re-sign (Rev 2.8.4 rulings 16, 19).
    case meshUngrant(MeshGrants.Ungrant)
    /// What a mesh invite is for (`MeshInvite.for`).
    enum MeshInviteKind: String, Sendable { case computer, device }
    /// A new single-use invite (C46, V8): a phone or tablet's QR for 5 minutes, or a machine's code
    /// for 15.
    case meshInvite(for: MeshInviteKind)
    /// Join the mesh a machine's code is for (V8); the join then waits for an admin.
    case meshJoin(code: String)
    /// Make a mesh with this machine as its first admin; the reply has the recovery key, once.
    case meshCreate(name: String? = nil)
    /// Leave the mesh, or give up a waiting join (V8). One holding the root must say `forgetRoot`.
    case meshLeave(forgetRoot: Bool)
    /// Make this machine an admin with the mesh's recovery key (MESH-ISSUE.23); `others` says who
    /// stays one.
    case meshRecover(recoveryKey: String, others: MeshKeepAndDrop = .init())
    /// Which machines stand in the way of a new admin: too old, or unreachable (up to 10 seconds).
    case meshAdminCheck
    /// On an admin the recovery key made: make `member` one too; `anyway` past machines that can't be
    /// reached.
    case meshAddAdmin(member: String, anyway: Bool = false)
    /// On an admin: end the role of one that another admin added, this machine included.
    case meshStopAdmin(member: String)
    /// On an admin: make `member` the hub, at its configured addresses; nil for no hub (C33).
    case meshHubSet(member: String?)
    /// On an admin: add a pending member (C46, ruling 17). `preset` and `to` are a device's only,
    /// `admin` and `anyway` a machine's: see `meshApproval`.
    case meshApprove(
        member: String, preset: MeshGrants.Preset? = nil, to: String? = nil, admin: Bool = false, anyway: Bool = false)
    /// The person says that `members`, by ID, may answer for them on this computer (HAND-5.12).
    /// Answers as `meshStatus`.
    case meshConfirm(members: [String])
    case meshNotMine(member: String)
    /// On an admin: refuse a pending member (C46).
    case meshRefuse(member: String)
    /// On an admin: restart `member`'s daemon (C51).
    case meshRestart(member: String)
    /// On an admin: update `member` to the latest release, then restart its daemon (C51). Answers
    /// `updateStatus`, as the next three do.
    case meshUpdate(member: String)
    /// How `member`'s last update went, or is going.
    case meshUpdateStatus(member: String)
    /// The same two from an iPad, on its own session with the machine.
    case daemonUpdate
    case daemonUpdateStatus
    /// What the machine runs (C13), for the question before an update.
    case machineStats
    /// The app that installs this computer's updates, on a connection it keeps open. Answers `ok`,
    /// then `appUpdateRequested` for each update it is to install.
    case registerApp(path: String, version: String, canUpdate: Bool)
    /// How far this app got with the update `id`. An error in answer means stop.
    case reportAppUpdate(id: String, phase: UpdateState.Phase, toVersion: String? = nil, message: String? = nil)
    /// On an admin: wake `member` with Wake-on-LAN from a computer on its network (C51).
    case meshWake(member: String)
    /// A change to the hub-side project settings (MESH-PROJ.6).
    case projectSettingsUpdate(ProjectSettings.Change)
    /// The same from an iPad, which asks the hub itself: read the settings, and change the order.
    case meshProjectSettingsGet
    case meshProjectSettingsUpdate(ProjectSettings.Change)
    case openMachineHome
    indirect case spawnMachineHome(scope: String, requestId: UUID, launch: DaemonRequest)
    case addGitProject(projectRoot: String, scope: String)
    /// Adds the folder to the daemon's projects, initializing it if needed.
    case initProject(projectRoot: String)
    case reopenProject(projectRoot: String)
    /// Forgets a project on the daemon for every device; its files are untouched (protocol 13).
    case removeProject(projectRoot: String, suspendAgents: Bool = false)
    /// Previews, or with `apply` performs, the one-time worktree manifest migration of a project
    /// on the daemon's computer (`pu migrate-worktrees`). Answers `worktreeMigration`.
    case migrateWorktrees(projectRoot: String, apply: Bool)
    /// Adds a remote to a checkout with none and, with `push`, pushes its current branch (C4,
    /// MESH-PROJ.3). `remoteName` nil is the daemon's default, `origin`.
    case publishProject(projectRoot: String, remoteUrl: String, remoteName: String? = nil, push: Bool)
    /// Where the daemon would clone `remoteUrl` by default (C5, MESH-PROJ.4).
    case suggestCloneDir(remoteUrl: String)
    /// Clones `remoteUrl` into `destDir` with the daemon's own git credentials and registers it;
    /// streams `cloneProgress` until `cloneProjectResult` or an error (C5, MESH-PROJ.4).
    case cloneProject(requestId: String, remoteUrl: String, destDir: String)
    /// Stops a clone in flight; its folder goes only if the clone created it (C5).
    case cancelClone(requestId: String)
    /// Streams the daemon's registered project roots, now and on every change (protocol 13).
    case subscribeProjects
    case status(projectRoot: String, agentId: String? = nil)
    case attach(agentId: String, clientId: String? = nil)
    /// `submit` pastes `data` into the agent's input box and presses Enter once it is there,
    /// answered when the agent took it; hanging up before then cancels it.
    case input(agentId: String, data: Data, submit: Bool = false)
    case claimSize(cols: Int, rows: Int)
    case resize(agentId: String, cols: Int, rows: Int)
    case spawn(
        projectRoot: String, prompt: String, agent: String = "claude",
        name: String? = nil, base: String? = nil, root: Bool = false,
        worktree: String? = nil, command: String? = nil, placement: SpawnPlacement? = nil,
        /// `chat` to have the daemon drive the agent, `terminal` for its own UI; nil uses the configured mode or the daemon default.
        mode: String? = nil,
        /// Legacy hint for older daemons that required clients to ask for the chat default.
        preferChat: Bool = false,
        /// A new worktree's base is fetched from the identifying remote first (C6, MESH-PROJ.5).
        fetchBase: Bool = false,
        /// After `worktreeFetchFailed`: the person chose to create from the local base (C6).
        allowLocalBase: Bool = false,
        /// The exact commit a new top-level worktree starts at (MESH-BRIDGE R2): a peer's must say.
        baseCommit: String? = nil,
        /// Start the agent in plan mode, which needs a prompt.
        planMode: Bool = false,
        /// Run the command as given: no launch args added (a sign-in terminal).
        bare: Bool = false,
        /// The role it starts in; nil for Full.
        role: String? = nil)
    case conversationGet(agentId: String, limit: Int? = nil, beforeItemId: String? = nil)
    case conversationAttachmentRead(agentId: String, itemId: String, attachmentIndex: Int, offset: Int)
    /// The question with a whole plan that a request stands in for.
    case conversationPlan(agentId: String, requestId: String)
    /// The question that a request stands in for, for this device to show and sign the answer to.
    case conversationSigned(agentId: String, requestId: String)
    /// The person's yes to it: `key` is the public point, and `signature` r and s, both in base64url.
    case conversationSign(agentId: String, requestId: String, allow: String, key: String, signature: String)
    /// Asks the tool `entry` to take answers that `key` signs. Answered once the person has compared its
    /// code at that computer, within 5 minutes.
    case ownToolPhoneConnect(entry: String, key: String, name: String)
    /// Which keys can sign for the tool `entry` now.
    case ownToolPhones(entry: String)
    /// What Review… can target in the agent's folder (protocol 20).
    case conversationReviewSources(agentId: String)
    /// How much the agent may do with the apps on its computer, and which it uses now. With
    /// `after`, the answer comes once that is no longer the revision, or after 20 seconds.
    case conversationComputer(agentId: String, after: String?)
    /// `limit`: only the newest this many items in the first snapshot.
    case conversationSubscribe(agentId: String, limit: Int? = nil)
    /// Whether each configured agent is installed, signed in and usable as a chat.
    case agentHealth(projectRoot: String)
    /// A message, waiting in `queued` while a turn runs. Attachments and mentions are left
    /// out of the request when empty, so a text-only message reads as it always has.
    case conversationSend(
        agentId: String, text: String,
        attachments: [ConversationAttachment] = [], mentions: [ConversationMention] = [],
        expectedSessionId: String? = nil)
    case conversationSubmit(
        agentId: String, requestId: String, text: String,
        attachments: [ConversationAttachment], mentions: [ConversationMention], followUpTurnId: String? = nil,
        expectedSessionId: String? = nil)
    case conversationSubmitSteered(
        agentId: String, requestId: String, text: String,
        attachments: [ConversationAttachment], mentions: [ConversationMention], expectedTurnId: String,
        expectedSessionId: String? = nil)
    case conversationInterrupt(agentId: String)
    /// Needs `capabilities.setModel`; the snapshot shows the model once the agent confirms it.
    case conversationSetModel(agentId: String, model: String)
    /// Needs `capabilities.setMode`.
    case conversationSetMode(agentId: String, mode: String)
    /// Needs `capabilities.setEffort`.
    case conversationSetEffort(agentId: String, effort: String)
    /// One of the session's `settings`: a choice ID, or `"true"`/`"false"` for a toggle.
    case conversationSetSetting(agentId: String, settingId: String, value: String)
    /// Answered with `conversationActionResult`. Each action needs its capability.
    case conversationAction(agentId: String, action: ConversationAction)
    /// Send a queued message now. Needs `capabilities.steer`.
    case conversationSteer(agentId: String, queuedId: String)
    case conversationSteerTracked(agentId: String, queuedId: String, expectedTurnId: String?)
    /// Remove a queued message so it is never sent.
    case conversationUnqueue(agentId: String, queuedId: String)
    /// Needs `capabilities.compact`.
    case conversationCompact(agentId: String)
    /// Send the last failed or stopped turn's message again.
    case conversationRetry(agentId: String)
    case conversationRespond(agentId: String, requestId: String, decision: ConversationDecision)
    case spawnShell(cwd: String)
    case kill(projectRoot: String, target: KillTarget)
    case rename(projectRoot: String, agentId: String, name: String)
    case suspend(projectRoot: String, target: SuspendTarget)
    case resume(projectRoot: String, agentId: String)
    case subscribeWorkspace(projectRoot: String)
    case subscribeStatus(projectRoot: String)
    /// This app's answer to a `workspace_event`, written on the workspace stream.
    case answerWorkspace(projectRoot: String, requestId: String, answer: WorkspaceAnswer)
    /// An op on the project's tabs in the daemon's machine's browser (protocol 15).
    case browser(projectRoot: String, op: BrowserOp)
    /// Watch and drive a browser tab: frames and tab state until it closes.
    case browserAttach(projectRoot: String, tabId: String?)
    /// An op on the daemon's machine's simulators, as the person (protocol 27).
    case sim(projectRoot: String, op: SimOp)
    /// Watch and drive a simulator: frames and its state until it is gone.
    case simAttach(projectRoot: String, simId: String)
    /// `fetchBase`: create from the base fetched from the identifying remote; `allowLocalBase`:
    /// the explicit "Use local <base>" retry after `worktreeFetchFailed`, which creates from the
    /// local tip without fetching and is sent without `fetchBase` (C6 Rev 2.1, MESH-PROJ.5). Both
    /// are left out when false, so an older daemon sees the request it always has.
    case createWorktree(
        projectRoot: String, name: String?, base: String? = nil, fetchBase: Bool = false,
        allowLocalBase: Bool = false, baseCommit: String? = nil)
    indirect case nestedWorktree(projectRoot: String, parentWorktreeId: String, request: DaemonRequest)
    case deleteWorktree(projectRoot: String, worktreeId: String, localOnly: Bool)
    case listTemplates(projectRoot: String)
    case getTemplate(projectRoot: String, name: String)
    case saveTemplate(
        projectRoot: String, name: String, description: String, agent: String, body: String, scope: String,
        command: String? = nil)
    case deleteTemplate(projectRoot: String, name: String, scope: String)
    case listAgentDefs(projectRoot: String)
    /// The shared skills: PurePoint's, the person's and (with a root) the project's.
    case skillsList(projectRoot: String?)
    case skillCreate(name: String, description: String, projectRoot: String?)
    case skillDuplicate(name: String, fromProjectRoot: String?, newName: String, projectRoot: String?)
    case skillDelete(name: String, projectRoot: String?)
    case skillImport(path: String, projectRoot: String?)
    case skillResolveConflict(id: String, keep: String)
    case saveAgentDef(
        projectRoot: String, name: String, agentType: String, template: String?, inlinePrompt: String?, tags: [String],
        scope: String, availableInCommandDialog: Bool, icon: String?, command: String? = nil, role: String? = nil)
    case deleteAgentDef(projectRoot: String, name: String, scope: String)
    /// The roles that count in a project, each as its file is now.
    case roleList(projectRoot: String)
    /// The person read the role with this digest and approves it.
    case roleApprove(projectRoot: String, name: String, digest: String)
    /// How much agents in the role with this digest may do with the apps on a computer; nil: what the
    /// computer allows. The daemon writes it into the role's file.
    case roleTrustSet(projectRoot: String, name: String, digest: String, trust: ComputerTrust?)
    /// The person's own tools on this daemon's computer; with `after`, once they are something else than
    /// at that revision, or after a while.
    case ownToolList(after: String?)
    /// Keeps `tool`: a new one, or in the place of `change`. Of `secrets` only new values are sent.
    case ownToolSave(tool: OwnTool, secrets: [String: String], change: String?)
    /// Has `secret` fetched each time the tool starts, for as long as it runs `runs`; nil: no longer.
    case ownToolFetch(name: String, runs: OwnTool.Runs, secret: String, from: OwnToolInfo.FetchedFrom?)
    case ownToolSwitch(name: String, on: Bool)
    case ownToolRemove(name: String)
    case ownToolTry(name: String)
    /// The servers that harnesses there already have.
    case ownToolsFind
    case ownToolsBringIn(names: [String])
    /// Begins a sign-in whose browser comes back to `returnTo`; `address` is where it went.
    case ownToolSignIn(name: String, returnTo: String)
    case ownToolSignedIn(name: String, address: String)
    case ownToolSignOut(name: String)
    case listSwarmDefs(projectRoot: String)
    case saveSwarmDef(
        projectRoot: String, name: String, worktreeCount: Int, worktreeTemplate: String,
        roster: [SwarmRosterEntryPayload], includeTerminal: Bool, scope: String)
    case deleteSwarmDef(projectRoot: String, name: String, scope: String)
    case runSwarm(projectRoot: String, swarmName: String, vars: [String: String], baseCommit: String? = nil)
    /// One chat's triggers; every request answers `agentTriggers` (protocol 26).
    case agentTriggers(projectRoot: String, agentId: String, AgentTriggersRequest)
    case triggerPresets(projectRoot: String, TriggerPresetsRequest)
    case commitChecks(projectRoot: String, CommitChecksRequest)
    case getConfig(projectRoot: String)
    /// How much agents may do with the apps on the computer. It and the two changes, which only the
    /// person can make and only there, answer `computerTrust`.
    case computerTrust
    case computerTrustSet(ComputerTrust)
    case neverAskSet(Bool)
    case computerRuleAdd(NewComputerRule)
    case computerRuleRemove(id: String)
    /// The agents of which nobody knows who is behind them, and which of them the person says are
    /// theirs, by ID (HAND-5.15). Both answer `agentsWhose`.
    case agentsWhose
    case agentsSayWhose(mine: [String], notMine: [String])
    case getGlobalAgentSettings
    /// `commands` and `launchArgs` map agent type to its machine-level command and launch args
    /// string; a blank string removes it. A type that is not built in adds that agent.
    /// `removeAgents` drops both values for each type.
    case updateGlobalAgentSettings(
        agentStatusTracking: Bool? = nil, agentTools: Bool? = nil, launchArgs: [String: String]? = nil,
        commands: [String: String]? = nil, removeAgents: [String]? = nil)
    /// `launchArgs` is the free-form launch args string; `nil` clears the project value.
    /// `command` nil keeps the project command, blank clears it. `remove` drops the agent.
    case updateAgentConfig(
        projectRoot: String, agentName: String, launchArgs: String?, command: String? = nil,
        remove: Bool = false)
    case shutdown
    /// Ask this daemon to push to the device (protocol 22+). Re-registering replaces.
    case pushRegister(device: PushDeviceRegistration)
    case pushUnregister(deviceId: String)
    /// The daemon's registered projects; no project root means all of them.
    case inventory(kind: String, projectRoot: String? = nil)
    /// Save the order of the daemon's registered projects (protocol 14). The project-first
    /// sidebar keeps its own order by project ID (D-H18) and only reads the daemon's as the
    /// first-run order; the request stays for the wire contract (the iPhone app until MESH-TREE.3).
    case reorderProjects(projectRoots: [String])
    // File and git access confined to registered projects (machines.md, protocol 9).
    case fsList(path: String, recursive: Bool = false, includeHidden: Bool = true, maxEntries: Int = 20_000)
    /// `fs_list` with `directories_only`: the subdirectories of any directory on the machine,
    /// for choosing a folder to open as a project. `~` is the daemon user's home.
    case fsBrowse(path: String, includeHidden: Bool, maxEntries: Int = 20_000)
    case fsStat(path: String)
    case fsRead(path: String, maxBytes: Int = 1_048_576)
    case fsWrite(path: String, data: Data, expectedModifiedMs: Int64? = nil, createDirs: Bool = false)
    case fsDelete(path: String)
    case subscribeFs(root: String, recursive: Bool = true)
    case gitExec(cwd: String, program: String, args: [String], stdin: Data? = nil, timeoutMs: Int = 30_000)
    /// One chunk of a file sent to the daemon's machine (protocol 12); see `AttachmentUpload`.
    case attachFile(uploadId: String, name: String, offset: Int, data: Data, done: Bool)

    func encode(to encoder: Encoder) throws {
        var container = encoder.container(keyedBy: DynamicCodingKey.self)
        switch self {
        case .health:
            try container.encode("health", forKey: .key("type"))
        case .deviceHello(let protocolVersion):
            try container.encode("device_hello", forKey: .key("type"))
            try container.encode(protocolVersion, forKey: .key("protocol_version"))
        case .deviceGrants(let subscribe):
            try container.encode("device_grants", forKey: .key("type"))
            if subscribe { try container.encode(true, forKey: .key("subscribe")) }
        case .meshPolicyGet:
            try container.encode("mesh_policy_get", forKey: .key("type"))
        case .meshPresence:
            try container.encode("mesh_presence", forKey: .key("type"))
        case .meshStatus:
            try container.encode("mesh_status", forKey: .key("type"))
        case .subscribeMesh:
            try container.encode("subscribe_mesh", forKey: .key("type"))
        case .meshEffectiveGrants(let member):
            try container.encode("mesh_effective_grants", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .projectLocations(let projectRoot):
            try container.encode("project_locations", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .mirrorPublish(let projectRoot, let commit):
            try container.encode("mirror_publish", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(commit, forKey: .key("commit"))
        case .meshGrant(let grant):
            try container.encode("mesh_grant", forKey: .key("type"))
            try container.encode(grant, forKey: .key("grant"))
        case .meshRevoke(let member, let recoveryKey, let others):
            try container.encode("mesh_revoke", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
            try container.encodeIfPresent(recoveryKey, forKey: .key("recovery_key"))
            try container.encodeIfPresent(others.keep, forKey: .key("keep"))
            try container.encodeIfPresent(others.drop, forKey: .key("drop"))
        case .meshRename(let member, let name):
            try container.encode("mesh_rename", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
            try container.encode(name, forKey: .key("name"))
        case .meshInvite(let kind):
            try container.encode("mesh_invite", forKey: .key("type"))
            try container.encode(kind.rawValue, forKey: .key("for"))
        case .meshJoin(let code):
            try container.encode("mesh_join", forKey: .key("type"))
            try container.encode(code, forKey: .key("code"))
        case .meshCreate(let name):
            try container.encode("mesh_create", forKey: .key("type"))
            try container.encodeIfPresent(name, forKey: .key("name"))
        case .meshLeave(let forgetRoot):
            try container.encode("mesh_leave", forKey: .key("type"))
            try container.encode(forgetRoot, forKey: .key("forget_root"))
        case .meshRecover(let recoveryKey, let others):
            try container.encode("mesh_recover", forKey: .key("type"))
            try container.encode(recoveryKey, forKey: .key("recovery_key"))
            try container.encodeIfPresent(others.keep, forKey: .key("keep"))
            try container.encodeIfPresent(others.drop, forKey: .key("drop"))
        case .meshAdminCheck:
            try container.encode("mesh_admin_check", forKey: .key("type"))
        case .meshAddAdmin(let member, let anyway):
            try container.encode("mesh_add_admin", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
            if anyway { try container.encode(true, forKey: .key("anyway")) }
        case .meshStopAdmin(let member):
            try container.encode("mesh_stop_admin", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .meshHubSet(let member):
            try container.encode("mesh_hub_set", forKey: .key("type"))
            try container.encodeIfPresent(member, forKey: .key("member"))
        case .meshApprove(let member, let preset, let to, let admin, let anyway):
            try container.encode("mesh_approve", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
            try container.encodeIfPresent(preset?.rawValue, forKey: .key("preset"))
            try container.encodeIfPresent(to, forKey: .key("to"))
            if admin { try container.encode(true, forKey: .key("admin")) }
            if anyway { try container.encode(true, forKey: .key("anyway")) }
        case .meshConfirm(let members):
            try container.encode("mesh_confirm", forKey: .key("type"))
            try container.encode(members, forKey: .key("members"))
        case .meshNotMine(let member):
            try container.encode("mesh_not_mine", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .meshRefuse(let member):
            try container.encode("mesh_refuse", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .meshRestart(let member):
            try container.encode("mesh_restart", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .meshUpdate(let member):
            try container.encode("mesh_update", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .meshUpdateStatus(let member):
            try container.encode("mesh_update_status", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .daemonUpdate:
            try container.encode("daemon_update", forKey: .key("type"))
        case .daemonUpdateStatus:
            try container.encode("daemon_update_status", forKey: .key("type"))
        case .machineStats:
            try container.encode("machine_stats", forKey: .key("type"))
        case .registerApp(let path, let version, let canUpdate):
            try container.encode("register_app", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
            try container.encode(version, forKey: .key("version"))
            try container.encode(canUpdate, forKey: .key("can_update"))
        case .reportAppUpdate(let id, let phase, let toVersion, let message):
            try container.encode("report_app_update", forKey: .key("type"))
            try container.encode(id, forKey: .key("id"))
            try container.encode(phase, forKey: .key("phase"))
            try container.encodeIfPresent(toVersion, forKey: .key("to_version"))
            try container.encodeIfPresent(message, forKey: .key("message"))
        case .meshWake(let member):
            try container.encode("mesh_wake", forKey: .key("type"))
            try container.encode(member, forKey: .key("member"))
        case .meshProjectSettingsGet:
            try container.encode("mesh_project_settings_get", forKey: .key("type"))
        case .meshProjectSettingsUpdate(let change):
            try container.encode("mesh_project_settings_update", forKey: .key("type"))
            try container.encode(change, forKey: .key("change"))
        case .projectSettingsUpdate(let change):
            try container.encode("project_settings_update", forKey: .key("type"))
            try container.encode(change, forKey: .key("change"))
        case .meshUngrant(let ungrant):
            try container.encode("mesh_ungrant", forKey: .key("type"))
            try container.encode(ungrant.from, forKey: .key("from"))
            try container.encode(ungrant.to, forKey: .key("to"))
            try container.encode(ungrant.exact, forKey: .key("exact"))
        case .openMachineHome:
            try container.encode("open_machine_home", forKey: .key("type"))
        case .spawnMachineHome(let scope, let requestId, let launch):
            try container.encode("spawn_machine_home", forKey: .key("type"))
            try container.encode(scope, forKey: .key("scope"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(launch, forKey: .key("launch"))
        case .addGitProject(let projectRoot, let scope):
            try container.encode("add_project", forKey: .key("type"))
            try container.encode(scope, forKey: .key("scope"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .initProject(let projectRoot):
            try container.encode("init", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .reopenProject(let projectRoot):
            try container.encode("reopen_project", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .removeProject(let projectRoot, let suspendAgents):
            try container.encode("remove_project", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(suspendAgents, forKey: .key("suspend_agents"))
        case .migrateWorktrees(let projectRoot, let apply):
            try container.encode("migrate_worktrees", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(apply, forKey: .key("apply"))
        case .publishProject(let projectRoot, let remoteUrl, let remoteName, let push):
            try container.encode("publish_project", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(remoteUrl, forKey: .key("remote_url"))
            if let remoteName { try container.encode(remoteName, forKey: .key("remote_name")) }
            try container.encode(push, forKey: .key("push"))
        case .suggestCloneDir(let remoteUrl):
            try container.encode("suggest_clone_dir", forKey: .key("type"))
            try container.encode(remoteUrl, forKey: .key("remote_url"))
        case .cloneProject(let requestId, let remoteUrl, let destDir):
            try container.encode("clone_project", forKey: .key("type"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(remoteUrl, forKey: .key("remote_url"))
            try container.encode(destDir, forKey: .key("dest_dir"))
        case .cancelClone(let requestId):
            try container.encode("cancel_clone", forKey: .key("type"))
            try container.encode(requestId, forKey: .key("request_id"))
        case .subscribeProjects:
            try container.encode("subscribe_projects", forKey: .key("type"))
        case .status(let projectRoot, let agentId):
            try container.encode("status", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            if let agentId { try container.encode(agentId, forKey: .key("agent_id")) }
        case .attach(let agentId, let clientId):
            try container.encode("attach", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            if let clientId {
                try container.encode(clientId, forKey: .key("client_id"))
                try container.encode("snapshot", forKey: .key("replay"))
            }
        case .claimSize(let cols, let rows):
            try container.encode("claim_size", forKey: .key("type"))
            try container.encode(cols, forKey: .key("cols"))
            try container.encode(rows, forKey: .key("rows"))
        case .input(let agentId, let data, let submit):
            try container.encode("input", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(data.hexString, forKey: .key("data"))
            if submit {
                try container.encode(true, forKey: .key("submit"))
                try container.encode(true, forKey: .key("cancel_on_disconnect"))
            }
        case .resize(let agentId, let cols, let rows):
            try container.encode("resize", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(cols, forKey: .key("cols"))
            try container.encode(rows, forKey: .key("rows"))
        case .spawn(
            let projectRoot, let prompt, let agent, let name, let base, let root, let worktree, let command,
            let placement, let mode, let preferChat, let fetchBase, let allowLocalBase, let baseCommit,
            let planMode, let bare, let role
        ):
            try container.encode("spawn", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(prompt, forKey: .key("prompt"))
            try container.encode(agent, forKey: .key("agent"))
            if let name { try container.encode(name, forKey: .key("name")) }
            if let base { try container.encode(base, forKey: .key("base")) }
            if root { try container.encode(root, forKey: .key("root")) }
            if let worktree { try container.encode(worktree, forKey: .key("worktree")) }
            if let command { try container.encode(command, forKey: .key("command")) }
            if let placement { try container.encode(placement, forKey: .key("placement")) }
            if let mode { try container.encode(mode, forKey: .key("mode")) }
            if preferChat { try container.encode(true, forKey: .key("prefer_chat")) }
            if fetchBase { try container.encode(true, forKey: .key("fetch_base")) }
            if allowLocalBase { try container.encode(true, forKey: .key("allow_local_base")) }
            try container.encodeIfPresent(baseCommit, forKey: .key("base_commit"))
            if planMode { try container.encode(true, forKey: .key("plan_mode")) }
            if bare { try container.encode(true, forKey: .key("no_auto")) }
            try container.encodeIfPresent(role, forKey: .key("role"))
        case .conversationGet(let agentId, let limit, let beforeItemId):
            try container.encode("conversation_get", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encodeIfPresent(limit, forKey: .key("limit"))
            try container.encodeIfPresent(beforeItemId, forKey: .key("before_item_id"))
        case .conversationReviewSources(let agentId):
            try container.encode("conversation_review_sources", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
        case .conversationComputer(let agentId, let after):
            try container.encode("conversation_computer", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encodeIfPresent(after, forKey: .key("after"))
        case .conversationPlan(let agentId, let requestId):
            try container.encode("conversation_plan", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(requestId, forKey: .key("request_id"))
        case .conversationSigned(let agentId, let requestId):
            try container.encode("conversation_signed", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(requestId, forKey: .key("request_id"))
        case .conversationSign(let agentId, let requestId, let allow, let key, let signature):
            try container.encode("conversation_sign", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(allow, forKey: .key("allow"))
            try container.encode(key, forKey: .key("key"))
            try container.encode(signature, forKey: .key("signature"))
        case .ownToolPhoneConnect(let entry, let key, let name):
            try container.encode("own_tool_phone_connect", forKey: .key("type"))
            try container.encode(entry, forKey: .key("entry"))
            try container.encode(key, forKey: .key("key"))
            try container.encode(name, forKey: .key("name"))
        case .ownToolPhones(let entry):
            try container.encode("own_tool_phones", forKey: .key("type"))
            try container.encode(entry, forKey: .key("entry"))
        case .conversationAttachmentRead(let agentId, let itemId, let attachmentIndex, let offset):
            try container.encode("conversation_attachment_read", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(itemId, forKey: .key("item_id"))
            try container.encode(attachmentIndex, forKey: .key("attachment_index"))
            try container.encode(offset, forKey: .key("offset"))
        case .conversationSubscribe(let agentId, let limit):
            try container.encode("conversation_subscribe", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            if let limit { try container.encode(limit, forKey: .key("limit")) }
        case .agentHealth(let projectRoot):
            try container.encode("agent_health", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .conversationSend(let agentId, let text, let attachments, let mentions, let expectedSessionId):
            try container.encode("conversation_send", forKey: .key("type"))
            try container.encodeIfPresent(expectedSessionId, forKey: .key("expected_session_id"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(text, forKey: .key("text"))
            if !attachments.isEmpty { try container.encode(attachments, forKey: .key("attachments")) }
            if !mentions.isEmpty { try container.encode(mentions, forKey: .key("mentions")) }
        case .conversationSubmit(let agentId, let requestId, let text, let attachments, let mentions, let followUpTurnId, let expectedSessionId):
            try container.encode("conversation_submit", forKey: .key("type"))
            try container.encodeIfPresent(expectedSessionId, forKey: .key("expected_session_id"))
            try container.encodeIfPresent(followUpTurnId, forKey: .key("follow_up_turn_id"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(text, forKey: .key("text"))
            try container.encode(true, forKey: .key("ui"))
            if !attachments.isEmpty { try container.encode(attachments, forKey: .key("attachments")) }
            if !mentions.isEmpty { try container.encode(mentions, forKey: .key("mentions")) }
        case .conversationSubmitSteered(let agentId, let requestId, let text, let attachments, let mentions, let expectedTurnId, let expectedSessionId):
            try container.encode("conversation_submit_steered", forKey: .key("type"))
            try container.encodeIfPresent(expectedSessionId, forKey: .key("expected_session_id"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(text, forKey: .key("text"))
            try container.encode(expectedTurnId, forKey: .key("expected_turn_id"))
            try container.encode(true, forKey: .key("ui"))
            if !attachments.isEmpty { try container.encode(attachments, forKey: .key("attachments")) }
            if !mentions.isEmpty { try container.encode(mentions, forKey: .key("mentions")) }
        case .conversationInterrupt(let agentId):
            try container.encode("conversation_interrupt", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
        case .conversationSetModel(let agentId, let model):
            try container.encode("conversation_set_model", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(model, forKey: .key("model"))
        case .conversationSetMode(let agentId, let mode):
            try container.encode("conversation_set_mode", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(mode, forKey: .key("mode"))
        case .conversationSetEffort(let agentId, let effort):
            try container.encode("conversation_set_effort", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(effort, forKey: .key("effort"))
        case .conversationSetSetting(let agentId, let settingId, let value):
            try container.encode("conversation_set_setting", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(settingId, forKey: .key("setting_id"))
            try container.encode(value, forKey: .key("value"))
        case .conversationAction(let agentId, let action):
            try container.encode("conversation_action", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(action, forKey: .key("action"))
        case .conversationSteer(let agentId, let queuedId):
            try container.encode("conversation_steer", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(queuedId, forKey: .key("queued_id"))
        case .conversationSteerTracked(let agentId, let queuedId, let expectedTurnId):
            try container.encode("conversation_steer_tracked", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(queuedId, forKey: .key("queued_id"))
            try container.encodeIfPresent(expectedTurnId, forKey: .key("expected_turn_id"))
        case .conversationUnqueue(let agentId, let queuedId):
            try container.encode("conversation_unqueue", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(queuedId, forKey: .key("queued_id"))
        case .conversationCompact(let agentId):
            try container.encode("conversation_compact", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
        case .conversationRetry(let agentId):
            try container.encode("conversation_retry", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
        case .conversationRespond(let agentId, let requestId, let decision):
            try container.encode("conversation_respond", forKey: .key("type"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(decision, forKey: .key("decision"))
        case .spawnShell(let cwd):
            try container.encode("spawn_shell", forKey: .key("type"))
            try container.encode(cwd, forKey: .key("cwd"))
        case .kill(let projectRoot, let target):
            try container.encode("kill", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(target, forKey: .key("target"))
        case .rename(let projectRoot, let agentId, let name):
            try container.encode("rename", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try container.encode(name, forKey: .key("name"))
        case .suspend(let projectRoot, let target):
            try container.encode("suspend", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(target, forKey: .key("target"))
        case .resume(let projectRoot, let agentId):
            try container.encode("resume", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(agentId, forKey: .key("agent_id"))
        case .subscribeWorkspace(let projectRoot):
            try container.encode("subscribe_workspace", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .subscribeStatus(let projectRoot):
            try container.encode("subscribe_status", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .answerWorkspace(let projectRoot, let requestId, let answer):
            try container.encode("answer_workspace", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(requestId, forKey: .key("request_id"))
            try container.encode(answer, forKey: .key("answer"))
        case .browser(let projectRoot, let op):
            try container.encode("browser", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(op, forKey: .key("op"))
        case .browserAttach(let projectRoot, let tabId):
            try container.encode("browser_attach", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encodeIfPresent(tabId, forKey: .key("tab_id"))
        case .sim(let projectRoot, let op):
            try container.encode("sim", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(op, forKey: .key("op"))
        case .simAttach(let projectRoot, let simId):
            try container.encode("sim_attach", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(simId, forKey: .key("sim_id"))
        case .createWorktree(let projectRoot, let name, let base, let fetchBase, let allowLocalBase, let baseCommit):
            try container.encode("create_worktree", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            if let name { try container.encode(name, forKey: .key("name")) }
            if let base { try container.encode(base, forKey: .key("base")) }
            if fetchBase { try container.encode(true, forKey: .key("fetch_base")) }
            if allowLocalBase { try container.encode(true, forKey: .key("allow_local_base")) }
            try container.encodeIfPresent(baseCommit, forKey: .key("base_commit"))
        case .nestedWorktree(let projectRoot, let parentWorktreeId, let request):
            try container.encode("nested_worktree", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(parentWorktreeId, forKey: .key("parent_worktree_id"))
            try container.encode(request, forKey: .key("request"))
        case .deleteWorktree(let projectRoot, let worktreeId, let localOnly):
            try container.encode(localOnly ? "delete_worktree_local" : "delete_worktree", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(worktreeId, forKey: .key("worktree_id"))
        case .listTemplates(let projectRoot):
            try container.encode("list_templates", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .getTemplate(let projectRoot, let name):
            try container.encode("get_template", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
        case .saveTemplate(let projectRoot, let name, let description, let agent, let body, let scope, let command):
            try container.encode("save_template", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(description, forKey: .key("description"))
            try container.encode(agent, forKey: .key("agent"))
            try container.encode(body, forKey: .key("body"))
            try container.encode(scope, forKey: .key("scope"))
            if let command { try container.encode(command, forKey: .key("command")) }
        case .deleteTemplate(let projectRoot, let name, let scope):
            try container.encode("delete_template", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(scope, forKey: .key("scope"))
        case .listAgentDefs(let projectRoot):
            try container.encode("list_agent_defs", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .skillsList(let projectRoot):
            try container.encode("skills_list", forKey: .key("type"))
            try container.encodeIfPresent(projectRoot, forKey: .key("project_root"))
        case .skillCreate(let name, let description, let projectRoot):
            try container.encode("skill_create", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(description, forKey: .key("description"))
            try container.encodeIfPresent(projectRoot, forKey: .key("project_root"))
        case .skillDuplicate(let name, let fromProjectRoot, let newName, let projectRoot):
            try container.encode("skill_duplicate", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encodeIfPresent(fromProjectRoot, forKey: .key("from_project_root"))
            try container.encode(newName, forKey: .key("new_name"))
            try container.encodeIfPresent(projectRoot, forKey: .key("project_root"))
        case .skillDelete(let name, let projectRoot):
            try container.encode("skill_delete", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encodeIfPresent(projectRoot, forKey: .key("project_root"))
        case .skillImport(let path, let projectRoot):
            try container.encode("skill_import", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
            try container.encodeIfPresent(projectRoot, forKey: .key("project_root"))
        case .skillResolveConflict(let id, let keep):
            try container.encode("skill_resolve_conflict", forKey: .key("type"))
            try container.encode(id, forKey: .key("id"))
            try container.encode(keep, forKey: .key("keep"))
        case .saveAgentDef(
            let projectRoot, let name, let agentType, let template, let inlinePrompt, let tags, let scope,
            let availableInCommandDialog, let icon, let command, let role):
            try container.encode("save_agent_def", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(agentType, forKey: .key("agent_type"))
            if let template { try container.encode(template, forKey: .key("template")) }
            if let inlinePrompt { try container.encode(inlinePrompt, forKey: .key("inline_prompt")) }
            try container.encode(tags, forKey: .key("tags"))
            try container.encode(scope, forKey: .key("scope"))
            try container.encode(availableInCommandDialog, forKey: .key("available_in_command_dialog"))
            if let icon { try container.encode(icon, forKey: .key("icon")) }
            if let command { try container.encode(command, forKey: .key("command")) }
            try container.encodeIfPresent(role, forKey: .key("role"))
        case .roleList(let projectRoot):
            try container.encode("role_list", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .roleApprove(let projectRoot, let name, let digest):
            try container.encode("role_approve", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(digest, forKey: .key("digest"))
        case .roleTrustSet(let projectRoot, let name, let digest, let trust):
            try container.encode("role_trust_set", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(digest, forKey: .key("digest"))
            try container.encodeIfPresent(trust, forKey: .key("trust"))
        case .ownToolList(let after):
            try container.encode("own_tool_list", forKey: .key("type"))
            try container.encodeIfPresent(after, forKey: .key("after"))
        case .ownToolSave(let tool, let secrets, let change):
            try container.encode("own_tool_save", forKey: .key("type"))
            try container.encode(tool, forKey: .key("tool"))
            try container.encode(secrets, forKey: .key("secrets"))
            try container.encodeIfPresent(change, forKey: .key("change"))
        case .ownToolFetch(let name, let runs, let secret, let from):
            try container.encode("own_tool_fetch", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(runs, forKey: .key("runs"))
            try container.encode(secret, forKey: .key("secret"))
            try container.encodeIfPresent(from, forKey: .key("from"))
        case .ownToolSwitch(let name, let on):
            try container.encode("own_tool_switch", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(on, forKey: .key("on"))
        case .ownToolRemove(let name):
            try container.encode("own_tool_remove", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
        case .ownToolTry(let name):
            try container.encode("own_tool_try", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
        case .ownToolsFind:
            try container.encode("own_tools_find", forKey: .key("type"))
        case .ownToolsBringIn(let names):
            try container.encode("own_tools_bring_in", forKey: .key("type"))
            try container.encode(names, forKey: .key("names"))
        case .ownToolSignIn(let name, let returnTo):
            try container.encode("own_tool_sign_in", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(returnTo, forKey: .key("return_to"))
        case .ownToolSignedIn(let name, let address):
            try container.encode("own_tool_signed_in", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(address, forKey: .key("address"))
        case .ownToolSignOut(let name):
            try container.encode("own_tool_sign_out", forKey: .key("type"))
            try container.encode(name, forKey: .key("name"))
        case .deleteAgentDef(let projectRoot, let name, let scope):
            try container.encode("delete_agent_def", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(scope, forKey: .key("scope"))
        case .listSwarmDefs(let projectRoot):
            try container.encode("list_swarm_defs", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .saveSwarmDef(
            let projectRoot, let name, let worktreeCount, let worktreeTemplate, let roster, let includeTerminal,
            let scope):
            try container.encode("save_swarm_def", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(worktreeCount, forKey: .key("worktree_count"))
            try container.encode(worktreeTemplate, forKey: .key("worktree_template"))
            try container.encode(roster, forKey: .key("roster"))
            try container.encode(includeTerminal, forKey: .key("include_terminal"))
            try container.encode(scope, forKey: .key("scope"))
        case .deleteSwarmDef(let projectRoot, let name, let scope):
            try container.encode("delete_swarm_def", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(scope, forKey: .key("scope"))
        case .runSwarm(let projectRoot, let swarmName, let vars, let baseCommit):
            try container.encode("run_swarm", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(swarmName, forKey: .key("swarm_name"))
            try container.encode(vars, forKey: .key("vars"))
            try container.encodeIfPresent(baseCommit, forKey: .key("base_commit"))
        case .agentTriggers(let projectRoot, let agentId, let request):
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(agentId, forKey: .key("agent_id"))
            try request.encode(into: &container)
        case .triggerPresets(let projectRoot, let request):
            try container.encode(projectRoot, forKey: .key("project_root"))
            try request.encode(into: &container)
        case .commitChecks(let projectRoot, let request):
            try container.encode(projectRoot, forKey: .key("project_root"))
            try request.encode(into: &container)
        case .getConfig(let projectRoot):
            try container.encode("get_config", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
        case .appProof:
            try container.encode("app_proof", forKey: .key("type"))
        case .computerTrust:
            try container.encode("computer_trust", forKey: .key("type"))
        case .computerTrustSet(let trust):
            try container.encode("computer_trust_set", forKey: .key("type"))
            try container.encode(trust, forKey: .key("trust"))
        case .neverAskSet(let on):
            try container.encode("never_ask_set", forKey: .key("type"))
            try container.encode(on, forKey: .key("on"))
        case .computerRuleAdd(let rule):
            try container.encode("computer_rule_add", forKey: .key("type"))
            try container.encode(rule, forKey: .key("rule"))
        case .computerRuleRemove(let id):
            try container.encode("computer_rule_remove", forKey: .key("type"))
            try container.encode(id, forKey: .key("id"))
        case .agentsWhose:
            try container.encode("agents_whose", forKey: .key("type"))
        case .agentsSayWhose(let mine, let notMine):
            try container.encode("agents_say_whose", forKey: .key("type"))
            try container.encode(mine, forKey: .key("mine"))
            try container.encode(notMine, forKey: .key("not_mine"))
        case .getGlobalAgentSettings:
            try container.encode("get_global_agent_settings", forKey: .key("type"))
        case .updateGlobalAgentSettings(
            let agentStatusTracking, let agentTools, let launchArgs, let commands, let removeAgents):
            try container.encode("update_global_agent_settings", forKey: .key("type"))
            try container.encodeIfPresent(agentStatusTracking, forKey: .key("agent_status_tracking"))
            try container.encodeIfPresent(agentTools, forKey: .key("agent_tools"))
            try container.encodeIfPresent(launchArgs, forKey: .key("launch_args"))
            try container.encodeIfPresent(commands, forKey: .key("commands"))
            try container.encodeIfPresent(removeAgents, forKey: .key("remove_agents"))
        case .updateAgentConfig(let projectRoot, let agentName, let launchArgs, let command, let remove):
            try container.encode("update_agent_config", forKey: .key("type"))
            try container.encode(projectRoot, forKey: .key("project_root"))
            try container.encode(agentName, forKey: .key("agent_name"))
            // Encode null explicitly to signal "reset to defaults" vs omitting the key
            try container.encode(launchArgs, forKey: .key("launch_args"))
            try container.encodeIfPresent(command, forKey: .key("command"))
            if remove { try container.encode(true, forKey: .key("remove")) }
        case .shutdown:
            try container.encode("shutdown", forKey: .key("type"))
        case .pushRegister(let device):
            try container.encode("push_register", forKey: .key("type"))
            try container.encode(device, forKey: .key("device"))
        case .pushUnregister(let deviceId):
            try container.encode("push_unregister", forKey: .key("type"))
            try container.encode(deviceId, forKey: .key("device_id"))
        case .inventory(let kind, let projectRoot):
            try container.encode("inventory", forKey: .key("type"))
            try container.encode(kind, forKey: .key("kind"))
            try container.encodeIfPresent(projectRoot, forKey: .key("project_root"))
        case .reorderProjects(let projectRoots):
            try container.encode("reorder_projects", forKey: .key("type"))
            try container.encode(projectRoots, forKey: .key("project_roots"))
        case .fsList(let path, let recursive, let includeHidden, let maxEntries):
            try container.encode("fs_list", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
            try container.encode(recursive, forKey: .key("recursive"))
            try container.encode(includeHidden, forKey: .key("include_hidden"))
            try container.encode(maxEntries, forKey: .key("max_entries"))
        case .fsBrowse(let path, let includeHidden, let maxEntries):
            try container.encode("fs_list", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
            try container.encode(includeHidden, forKey: .key("include_hidden"))
            try container.encode(maxEntries, forKey: .key("max_entries"))
            try container.encode(true, forKey: .key("directories_only"))
        case .fsStat(let path):
            try container.encode("fs_stat", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
        case .fsRead(let path, let maxBytes):
            try container.encode("fs_read", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
            try container.encode(maxBytes, forKey: .key("max_bytes"))
        case .fsWrite(let path, let data, let expectedModifiedMs, let createDirs):
            try container.encode("fs_write", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
            try container.encode(data.base64EncodedString(), forKey: .key("data_base64"))
            try container.encodeIfPresent(expectedModifiedMs, forKey: .key("expected_modified_ms"))
            try container.encode(createDirs, forKey: .key("create_dirs"))
        case .fsDelete(let path):
            try container.encode("fs_delete", forKey: .key("type"))
            try container.encode(path, forKey: .key("path"))
        case .subscribeFs(let root, let recursive):
            try container.encode("subscribe_fs", forKey: .key("type"))
            try container.encode(root, forKey: .key("root"))
            try container.encode(recursive, forKey: .key("recursive"))
        case .gitExec(let cwd, let program, let args, let stdin, let timeoutMs):
            try container.encode("git_exec", forKey: .key("type"))
            try container.encode(cwd, forKey: .key("cwd"))
            try container.encode(program, forKey: .key("program"))
            try container.encode(args, forKey: .key("args"))
            try container.encodeIfPresent(stdin?.base64EncodedString(), forKey: .key("stdin_base64"))
            try container.encode(timeoutMs, forKey: .key("timeout_ms"))
        case .attachFile(let uploadId, let name, let offset, let data, let done):
            try container.encode("attach_file", forKey: .key("type"))
            try container.encode(uploadId, forKey: .key("upload_id"))
            try container.encode(name, forKey: .key("name"))
            try container.encode(offset, forKey: .key("offset"))
            try container.encode(data.base64EncodedString(), forKey: .key("data_base64"))
            try container.encode(done, forKey: .key("done"))
        }
    }
}

nonisolated struct MachineHomeInfo: Decodable, Equatable, Sendable {
    let scope: String
    let cwd: String
    let available: Bool
}

/// This device's session on the machine it reached (`device_hello`).
nonisolated struct DeviceHello: Decodable, Equatable, Sendable {
    let memberID: String
    let meshID: String
    let machine: String
    /// The machine's policy, by rank (MESH-ISSUE.23).
    let adminEpoch: Int64
    let policyVersion: Int64

    enum CodingKeys: String, CodingKey {
        case machine
        case memberID = "member_id"
        case meshID = "mesh_id"
        case adminEpoch = "admin_epoch"
        case policyVersion = "policy_version"
    }
}

/// What this device may do on one machine (`device_grants`): a hint for the screens, since the
/// machine authorizes every request on its own.
nonisolated struct DeviceGrants: Codable, Equatable, Sendable {
    enum Access: String, Codable, Sendable { case off, view, control }

    /// Agents and terminals in some project, and on no project (the whole machine).
    var terminals: Access
    var machineTerminals: Access
    var workspaceManagement: Bool
    var machineHome: Bool
    var push: Bool
    /// Updating the machine, granted by name only; nil from one too old to say.
    var update: Bool? = nil

    enum CodingKeys: String, CodingKey {
        case terminals, push, update
        case machineTerminals = "machine_terminals"
        case workspaceManagement = "workspace_management"
        case machineHome = "machine_home"
    }
}

/// The last update a machine was asked for, running or over (`update_status`).
nonisolated struct UpdateState: Codable, Equatable, Sendable {
    enum Phase: String, Codable, Sendable {
        case downloading, installing, restarting, done, failed

        var isOver: Bool { self == .done || self == .failed }
    }

    let id: String
    let phase: Phase
    let fromVersion: String
    /// Nil until it is known; `fromVersion` when it was already up to date.
    let toVersion: String?
    /// Why it failed, in one plain sentence to show as it is.
    let message: String?
    /// Unix seconds.
    let startedAt: Int64
    let updatedAt: Int64

    enum CodingKeys: String, CodingKey {
        case id, phase, message
        case fromVersion = "from_version"
        case toVersion = "to_version"
        case startedAt = "started_at"
        case updatedAt = "updated_at"
    }
}

/// What a restart does to a machine's running agents (`machine_stats`), Home's included. Both are nil
/// from a daemon too old to say.
nonisolated struct MachineStats: Decodable, Equatable, Sendable {
    let agentsResumable: Int?
    let agentsEnding: Int?

    enum CodingKeys: String, CodingKey {
        case agentsResumable = "agents_resumable"
        case agentsEnding = "agents_ending"
    }
}

nonisolated private struct UpdateStatusPayload: Decodable {
    let member: String?
    let update: UpdateState?
}

nonisolated private struct AppUpdateRequestedPayload: Decodable {
    let id: String
}

/// Where the hub hears one machine (`mesh_presence_result`).
nonisolated struct MeshPresenceEntry: Decodable, Equatable, Sendable {
    let memberID: String
    let addresses: [String]

    enum CodingKeys: String, CodingKey {
        case addresses
        case memberID = "member_id"
    }
}

nonisolated enum DaemonResponse: Decodable {
    case deviceHello(DeviceHello)
    case deviceGrants(DeviceGrants)
    case meshPresence([MeshPresenceEntry])
    /// A machine's last update. `update` is nil when it was never asked for one, and in answer to
    /// `meshUpdate` when it started one but is too old to report progress.
    case updateStatus(member: String?, update: UpdateState?)
    case machineStats(MachineStats)
    /// To the registered app: install the newest release now, and report as `id`.
    case appUpdateRequested(id: String)
    /// The hub-side project settings (MESH-PROJ.6), read or changed.
    case projectSettings(ProjectSettings)
    case healthReport(pid: Int, uptimeSeconds: Int, protocolVersion: Int, agentCount: Int)
    case machineHome(MachineHomeInfo)
    case initResult(created: Bool)
    case projectRemoved(projectRoot: String, removed: Bool, suspended: [String], killed: [String])
    /// `migrate_worktrees`: what the migration changes (or changed), and whether the daemon must
    /// relaunch to recover agents it skipped while the project needed migrating.
    case worktreeMigration(WorktreeMigration)
    case projectsSubscribed
    /// A published checkout's new identity, and the branch pushed (C4, MESH-PROJ.3).
    case publishProjectResult(projectRoot: String, identity: ProjectIdentity, pushedBranch: String?)
    /// The default folder for a clone (C5, MESH-PROJ.4).
    case suggestedCloneDir(path: String)
    /// A clone's progress: `phase` is connecting, receiving, resolving or checkout (C5).
    case cloneProgress(requestId: String, phase: String, percent: Int?)
    /// A finished clone, already registered on its daemon, with its identity (C5).
    case cloneProjectResult(requestId: String, projectRoot: String, identity: ProjectIdentity)
    /// The registered roots, with each root's git identity from a daemon that reports it (nil from
    /// an older one, whose clients then read identity from the inventory).
    case projectsChanged(projects: [String], identities: [String: ProjectIdentity]?)
    case statusReport(worktrees: [WorktreeEntry], agents: [AgentStatusReport])
    case resync
    case ptySize(cols: Int, rows: Int, ownerClientId: String?)
    case attachReady(bufferedBytes: Int)
    case output(agentId: String, data: Data)
    case spawnResult(worktreeId: String?, agentId: String, status: String)
    case killResult(killed: [String])
    case suspendResult(suspended: [String])
    case resumeResult(agentId: String, status: String)
    case renameResult(agentId: String, name: String)
    case workspaceSubscribed
    case workspaceEvent(WorkspaceEvent)
    case browserTab(BrowserTabInfo)
    case browserTabs([BrowserTabInfo])
    case browserAttached(BrowserTabInfo)
    case browserTabState(BrowserTabInfo)
    case browserFrame(BrowserFramePayload)
    case browserTabClosed(tabId: String)
    case browserEvalResult(value: String?)
    case sim(SimInfo)
    case simList(SimListPayload)
    case simAttached(SimInfo)
    case simState(SimInfo)
    case simFrame(SimFramePayload)
    case simScreenshot(path: String)
    case simRecording(path: String)
    case simPicked(SimPicked)
    case simApps([SimApp])
    case simClosed(SimClosedPayload)
    case statusSubscribed
    case statusEvent(worktrees: [WorktreeEntry], agents: [AgentStatusReport])
    case createWorktreeResult(worktreeId: String)
    /// A `fetchBase` worktree whose base could not be fetched (C6): nothing was created.
    /// `localTip` is the local base's commit, offered as the explicit "Use local <base>" choice.
    case worktreeFetchFailed(WorktreeFetchFailure)
    /// Where a project's worktrees can go (MESH-PLACE).
    case projectLocations(ProjectLocationsReport)
    case deleteWorktreeResult(
        worktreeId: String, killedAgents: [String], directoryRemoved: Bool, branchDeleted: Bool, error: String?)
    case templateList(templates: [TemplateInfo])
    case templateDetail(
        name: String, description: String, agent: String, body: String, source: String, variables: [String],
        command: String?)
    case agentDefList(agentDefs: [AgentDefInfo])
    case roleList(roles: [RoleInfo])
    case ownTools(revision: String, tools: [OwnToolInfo])
    case ownTool(OwnToolInfo)
    case ownToolsFound([FoundTool])
    case ownToolSignInAt(url: String)
    case skillList(skills: [SkillInfo], conflicts: [SkillConflict])
    case skillDetail(skill: SkillInfo)
    case skillImportResult(imported: [String], skipped: [String], failed: [String])
    case swarmDefList(swarmDefs: [SwarmDefInfo])
    case runSwarmResult(spawnedAgents: [String])
    case agentTriggers(AgentTriggers)
    case triggerPresets([TriggerPreset])
    case commitChecks(CommitChecks)
    case computerTrust(ComputerUse)
    case agentsWhose(WhoseAgents)
    case configReport(defaultAgent: String, agents: [AgentConfigPayload], terminalAvailable: Bool = true)
    /// `launchArgs` is nil when the daemon predates machine-level launch args (protocol < 11);
    /// `commands` is nil when it predates machine-level commands.
    case globalAgentSettingsReport(
        agentStatusTracking: Bool, agentTools: Bool = true, launchArgs: [String: String]? = nil,
        commands: [String: String]? = nil)
    case inventory(InventoryReportPayload)
    /// The registered projects in their saved order.
    case projectOrder(projectRoots: [String])
    case fsListResult(path: String, entries: [FsEntryPayload], truncated: Bool)
    case fsStatResult(FsStatPayload)
    case fsReadResult(path: String, data: Data, size: UInt64, modifiedMs: Int64, truncated: Bool)
    case fsWriteResult(path: String, size: UInt64, modifiedMs: Int64)
    case fsSubscribed
    case fsEvent(root: String, paths: [String])
    case gitExecResult(exitCode: Int32, stdout: Data, stderr: Data, truncated: Bool)
    case attachFileResult(received: UInt64, path: String?)
    /// A chat agent's whole conversation.
    case conversation(ConversationSnapshot)
    case conversationAttachmentData(Data)
    case conversationPlan(AgentChatPlanQuestion)
    case conversationSigned(SignedQuestionPayload)
    case ownToolPhone(OwnToolPhonePayload)
    /// The IDs of the keys that can sign.
    case ownToolPhones([String])
    /// Part of an answer sent in batches; only `DaemonReplyBatches` sees one.
    case batch(DaemonReplyBatch)
    case conversationReviewSources(AgentChatReviewSourcesReply)
    case conversationComputer(ChatComputerAnswer)
    /// First frame of a conversation stream; sent again if this client fell behind.
    case conversationSubscribed(ConversationSnapshot)
    case conversationUpdate(agentId: String, revision: Int, event: ConversationEvent)
    case conversationSent(agentId: String, turnId: String)
    case conversationReceipt(agentId: String, delivery: ConversationDelivery)
    case conversationActionResult(agentId: String, result: ConversationActionResult)
    case agentHealthReport([AgentHealth])
    case ok
    case shuttingDown
    /// `message` is what to show: the C43 line for a mesh refusal (`MeshErrors.describe`), else the
    /// daemon's words. `detail` is the refusal's structured C43 detail, nil from an older daemon or for
    /// another code, kept for Grant…, greying and `grantable` (C43, ruling 12).
    case error(code: String, message: String, detail: MeshErrors.Detail? = nil)
    case unknown(type: String)

    private enum CodingKeys: String, CodingKey {
        case type
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        let type = try container.decode(String.self, forKey: .type)

        switch type {
        case "device_hello": self = .deviceHello(try DeviceHello(from: decoder))
        case "device_grants": self = .deviceGrants(try DeviceGrants(from: decoder))
        case "mesh_presence_result": self = .meshPresence(try MeshPresencePayload(from: decoder).members)
        case "update_status":
            let p = try UpdateStatusPayload(from: decoder)
            self = .updateStatus(member: p.member, update: p.update)
        case "machine_stats": self = .machineStats(try MachineStats(from: decoder))
        case "app_update_requested":
            self = .appUpdateRequested(id: try AppUpdateRequestedPayload(from: decoder).id)
        case "project_settings_result":
            self = .projectSettings(try ProjectSettingsPayload(from: decoder).settings)
        case "health_report":
            let p = try HealthReportPayload(from: decoder)
            self = .healthReport(
                pid: p.pid, uptimeSeconds: p.uptimeSeconds,
                protocolVersion: p.protocolVersion, agentCount: p.agentCount)
        case "machine_home": self = .machineHome(try MachineHomeInfo(from: decoder))
        case "init_result":
            let p = try InitResultPayload(from: decoder)
            self = .initResult(created: p.created)
        case "project_removed":
            let p = try ProjectRemovedPayload(from: decoder)
            self = .projectRemoved(
                projectRoot: p.projectRoot, removed: p.removed, suspended: p.suspended, killed: p.killed ?? [])
        case "worktree_migration": self = .worktreeMigration(try WorktreeMigration(from: decoder))
        case "projects_subscribed":
            self = .projectsSubscribed
        case "publish_project_result":
            let p = try PublishProjectResultPayload(from: decoder)
            self = .publishProjectResult(projectRoot: p.projectRoot, identity: p.identity, pushedBranch: p.pushedBranch)
        case "suggested_clone_dir":
            let p = try SuggestedCloneDirPayload(from: decoder)
            self = .suggestedCloneDir(path: p.path)
        case "clone_progress":
            let p = try CloneProgressPayload(from: decoder)
            self = .cloneProgress(requestId: p.requestId, phase: p.phase, percent: p.percent)
        case "clone_project_result":
            let p = try CloneProjectResultPayload(from: decoder)
            self = .cloneProjectResult(requestId: p.requestId, projectRoot: p.projectRoot, identity: p.identity)
        case "projects_changed":
            let payload = try ProjectsChangedPayload(from: decoder)
            self = .projectsChanged(projects: payload.projects, identities: payload.identitiesByRoot)
        case "status_report":
            let p = try StatusReportPayload(from: decoder)
            self = .statusReport(worktrees: p.worktrees, agents: p.agents)
        case "resync":
            self = .resync
        case "pty_size":
            let p = try PtySizePayload(from: decoder)
            self = .ptySize(cols: p.cols, rows: p.rows, ownerClientId: p.ownerClientId)
        case "attach_ready":
            let p = try AttachReadyPayload(from: decoder)
            self = .attachReady(bufferedBytes: p.bufferedBytes)
        case "output":
            let p = try OutputPayload(from: decoder)
            self = .output(agentId: p.agentId, data: Data(hexString: p.data))
        case "spawn_result":
            let p = try SpawnResultPayload(from: decoder)
            self = .spawnResult(worktreeId: p.worktreeId, agentId: p.agentId, status: p.status)
        case "kill_result":
            let p = try KillResultPayload(from: decoder)
            self = .killResult(killed: p.killed)
        case "suspend_result":
            let p = try SuspendResultPayload(from: decoder)
            self = .suspendResult(suspended: p.suspended)
        case "resume_result":
            let p = try ResumeResultPayload(from: decoder)
            self = .resumeResult(agentId: p.agentId, status: p.status)
        case "rename_result":
            let p = try RenameResultPayload(from: decoder)
            self = .renameResult(agentId: p.agentId, name: p.name)
        case "workspace_subscribed":
            self = .workspaceSubscribed
        case "status_subscribed":
            self = .statusSubscribed
        case "status_event":
            let p = try StatusReportPayload(from: decoder)
            self = .statusEvent(worktrees: p.worktrees, agents: p.agents)
        case "workspace_event":
            self = .workspaceEvent(try WorkspaceEvent(from: decoder))
        case "browser_tab":
            self = .browserTab(try BrowserTabPayload(from: decoder).tab)
        case "browser_tabs":
            self = .browserTabs(try BrowserTabsPayload(from: decoder).tabs)
        case "browser_attached":
            self = .browserAttached(try BrowserTabPayload(from: decoder).tab)
        case "browser_tab_state":
            self = .browserTabState(try BrowserTabPayload(from: decoder).tab)
        case "browser_frame":
            self = .browserFrame(try BrowserFramePayload(from: decoder))
        case "browser_tab_closed":
            self = .browserTabClosed(tabId: try BrowserTabIdPayload(from: decoder).tabId)
        case "browser_eval_result":
            self = .browserEvalResult(value: try BrowserEvalPayload(from: decoder).value?.string)
        case "sim":
            self = .sim(try SimPayload(from: decoder).sim)
        case "sim_list":
            self = .simList(try SimListPayload(from: decoder))
        case "sim_attached":
            self = .simAttached(try SimPayload(from: decoder).sim)
        case "sim_state":
            self = .simState(try SimPayload(from: decoder).sim)
        case "sim_frame":
            self = .simFrame(try SimFramePayload(from: decoder))
        case "sim_screenshot":
            self = .simScreenshot(path: try SimFilePayload(from: decoder).path)
        case "sim_recording":
            self = .simRecording(path: try SimFilePayload(from: decoder).path)
        case "sim_picked":
            self = .simPicked(try SimPicked(from: decoder))
        case "sim_apps":
            self = .simApps(try SimAppsPayload(from: decoder).apps)
        case "sim_closed":
            self = .simClosed(try SimClosedPayload(from: decoder))
        case "create_worktree_result":
            let p = try CreateWorktreeResultPayload(from: decoder)
            self = .createWorktreeResult(worktreeId: p.worktreeId)
        case "worktree_fetch_failed":
            self = .worktreeFetchFailed(try WorktreeFetchFailure(from: decoder))
        case "project_locations":
            self = .projectLocations(try ProjectLocationsReport(from: decoder))
        case "delete_worktree_result":
            let p = try DeleteWorktreeResultPayload(from: decoder)
            self = .deleteWorktreeResult(
                worktreeId: p.worktreeId, killedAgents: p.killedAgents, directoryRemoved: p.directoryRemoved,
                branchDeleted: p.branchDeleted, error: p.error)
        case "template_list":
            let p = try TemplateListPayload(from: decoder)
            self = .templateList(templates: p.templates)
        case "template_detail":
            let p = try TemplateDetailPayload(from: decoder)
            self = .templateDetail(
                name: p.name, description: p.description, agent: p.agent, body: p.body, source: p.source,
                variables: p.variables, command: p.command)
        case "agent_def_list":
            let p = try AgentDefListPayload(from: decoder)
            self = .agentDefList(agentDefs: p.agentDefs)
        case "role_list":
            self = .roleList(roles: try RoleListPayload(from: decoder).roles)
        case "own_tools":
            let p = try OwnToolsPayload(from: decoder)
            self = .ownTools(revision: p.revision, tools: p.tools)
        case "own_tool":
            self = .ownTool(try OwnToolPayload(from: decoder).tool)
        case "own_tools_found":
            self = .ownToolsFound(try OwnToolsFoundPayload(from: decoder).found)
        case "own_tool_sign_in_at":
            self = .ownToolSignInAt(url: try OwnToolSignInAtPayload(from: decoder).url)
        case "skill_list":
            let p = try SkillListPayload(from: decoder)
            self = .skillList(skills: p.skills, conflicts: p.conflicts)
        case "skill_detail":
            let p = try SkillDetailPayload(from: decoder)
            self = .skillDetail(skill: p.skill)
        case "skill_import_result":
            let p = try SkillImportResultPayload(from: decoder)
            self = .skillImportResult(imported: p.imported, skipped: p.skipped, failed: p.failed)
        case "swarm_def_list":
            let p = try SwarmDefListPayload(from: decoder)
            self = .swarmDefList(swarmDefs: p.swarmDefs)
        case "run_swarm_result":
            let p = try RunSwarmResultPayload(from: decoder)
            self = .runSwarmResult(spawnedAgents: p.spawnedAgents)
        case "run_swarm_partial":
            let p = try RunSwarmPartialPayload(from: decoder)
            let started = p.spawnedAgents.isEmpty ? "" : ". Started \(p.spawnedAgents.joined(separator: ", "))"
            self = .error(code: p.errorCode, message: p.errorMessage + started, detail: nil)
        case "agent_triggers":
            self = .agentTriggers(try AgentTriggers(from: decoder))
        case "trigger_presets":
            self = .triggerPresets(try TriggerPresetsPayload(from: decoder).presets)
        case "commit_checks":
            self = .commitChecks(try CommitChecks(from: decoder))
        case "computer_trust":
            self = .computerTrust(try ComputerUse(from: decoder))
        case "agents_whose":
            self = .agentsWhose(try WhoseAgents(from: decoder))
        case "config_report":
            let p = try ConfigReportPayload(from: decoder)
            self = .configReport(
                defaultAgent: p.defaultAgent, agents: p.agents, terminalAvailable: p.terminalAvailable ?? true)
        case "global_agent_settings_report":
            let p = try GlobalAgentSettingsPayload(from: decoder)
            self = .globalAgentSettingsReport(
                agentStatusTracking: p.agentStatusTracking ?? true, agentTools: p.agentTools ?? true,
                launchArgs: p.launchArgs, commands: p.commands)
        case "inventory":
            self = .inventory(try InventoryReportPayload(from: decoder))
        case "project_order":
            self = .projectOrder(projectRoots: try ProjectOrderPayload(from: decoder).projectRoots)
        case "fs_list_result":
            let p = try FsListResultPayload(from: decoder)
            self = .fsListResult(path: p.path, entries: p.entries, truncated: p.truncated)
        case "fs_stat_result":
            self = .fsStatResult(try FsStatPayload(from: decoder))
        case "fs_read_result":
            let p = try FsReadResultPayload(from: decoder)
            guard let data = Data(base64Encoded: p.dataBase64) else {
                throw DecodingError.dataCorrupted(.init(codingPath: [], debugDescription: "Invalid base64 file data"))
            }
            self = .fsReadResult(
                path: p.path, data: data, size: p.size, modifiedMs: p.modifiedMs, truncated: p.truncated)
        case "fs_write_result":
            let p = try FsWriteResultPayload(from: decoder)
            self = .fsWriteResult(path: p.path, size: p.size, modifiedMs: p.modifiedMs)
        case "fs_subscribed":
            self = .fsSubscribed
        case "fs_event":
            let p = try FsEventPayload(from: decoder)
            self = .fsEvent(root: p.root, paths: p.paths)
        case "git_exec_result":
            let p = try GitExecResultPayload(from: decoder)
            self = .gitExecResult(
                exitCode: p.exitCode, stdout: Data(base64Encoded: p.stdoutBase64) ?? Data(),
                stderr: Data(base64Encoded: p.stderrBase64) ?? Data(), truncated: p.truncated)
        case "attach_file_result":
            let p = try AttachFileResultPayload(from: decoder)
            self = .attachFileResult(received: p.received, path: p.path)
        case "conversation_attachment_data":
            self = .conversationAttachmentData(try DataBase64Payload(from: decoder).data)
        case "conversation_plan":
            self = .conversationPlan(try AgentChatPlanQuestion(from: decoder))
        case "conversation_signed":
            self = .conversationSigned(try SignedQuestionPayload(from: decoder))
        case "own_tool_phone":
            self = .ownToolPhone(try OwnToolPhonePayload(from: decoder))
        case "own_tool_phones":
            self = .ownToolPhones(try OwnToolPhonesPayload(from: decoder).keys)
        case "conversation_items":
            let p = try ConversationItemsPayload(from: decoder)
            self = .batch(.items(p.items, start: p.start))
        case "data_chunk":
            let p = try DataBase64Payload(from: decoder)
            self = .batch(.bytes(p.part ?? .data, p.data))
        case "inventory_rows":
            self = .batch(.inventory(try InventoryReportPayload(from: decoder)))
        case "conversation_review_sources":
            self = .conversationReviewSources(try AgentChatReviewSourcesReply(from: decoder))
        case "conversation_computer":
            self = .conversationComputer(try ChatComputerAnswer(from: decoder))
        case "conversation":
            let p = try ConversationSnapshotPayload(from: decoder)
            self = p.firstItemId.map { .batch(.conversation(p.snapshot, first: $0, subscribed: false)) } ?? .conversation(p.snapshot)
        case "conversation_subscribed":
            let p = try ConversationSnapshotPayload(from: decoder)
            self = p.firstItemId.map { .batch(.conversation(p.snapshot, first: $0, subscribed: true)) }
                ?? .conversationSubscribed(p.snapshot)
        case "conversation_update":
            let p = try ConversationUpdatePayload(from: decoder)
            self = .conversationUpdate(agentId: p.agentId, revision: p.revision, event: p.event)
        case "agent_health_report":
            self = .agentHealthReport(try AgentHealthReportPayload(from: decoder).agents)
        case "conversation_receipt":
            let p = try ConversationReceiptPayload(from: decoder)
            self = .conversationReceipt(agentId: p.agentId, delivery: p.delivery)
        case "conversation_action_result":
            let p = try ConversationActionResultPayload(from: decoder)
            self = .conversationActionResult(agentId: p.agentId, result: p.result)
        case "conversation_sent":
            let p = try ConversationSentPayload(from: decoder)
            self = .conversationSent(agentId: p.agentId, turnId: p.turnId)
        case "ok":
            self = .ok
        case "shutting_down":
            self = .shuttingDown
        case "error":
            let p = try ErrorPayload(from: decoder)
            // A mesh refusal reads as C43's table says, wherever the app shows the message.
            self = .error(
                code: p.code, message: MeshErrors.describe(code: p.code, message: p.message, detail: p.detail),
                detail: p.detail)
        default:
            self = .unknown(type: type)
        }
    }
}

nonisolated struct AgentConfigPayload: Decodable {
    let name: String
    let command: String
    let launchArgs: [String]?
    let resolvedLaunchArgs: [String]
    let interactive: Bool
    /// Project launch args string; `nil` when the project leaves it unset.
    var projectLaunchArgs: String? = nil
    /// Machine-level ("all projects") launch args string for this agent.
    var machineLaunchArgs: String? = nil
    /// Command line preview: base command plus resolved launch args.
    var resolvedCommand: String? = nil
    /// Project command; `nil` when the project leaves it unset.
    var projectCommand: String? = nil
    /// The command used when the project leaves it unset. `nil` from daemons that predate
    /// editable commands.
    var inheritedCommand: String? = nil
    /// Where the agent is defined: `builtin`, `machine` or `project`.
    var origin: String? = nil
    /// The agent's key in the config; spawn takes it as the agent type.
    var id: String? = nil
    var available: Bool? = nil

    /// The agent type to spawn and to save settings under.
    var agentType: String { id ?? name }

    enum CodingKeys: String, CodingKey {
        case id, name, command, interactive, origin, available
        case launchArgs = "launch_args"
        case resolvedLaunchArgs = "resolved_launch_args"
        case projectLaunchArgs = "project_launch_args"
        case machineLaunchArgs = "machine_launch_args"
        case resolvedCommand = "resolved_command"
        case projectCommand = "project_command"
        case inheritedCommand = "inherited_command"
    }
}

nonisolated struct AgentHealthReportPayload: Decodable {
    let agents: [AgentHealth]
}

nonisolated struct ConversationSnapshotPayload: Decodable {
    let snapshot: ConversationSnapshot
    let firstItemId: String?

    private enum CodingKeys: String, CodingKey {
        case snapshot
        case firstItemId = "first_item_id"
    }
}

nonisolated private struct ConversationItemsPayload: Decodable {
    let start: Bool
    let items: [ConversationItem]
}

/// Bytes as base64, and what they are part of when more follow.
nonisolated private struct DataBase64Payload: Decodable {
    let data: Data
    let part: DaemonReplyBatch.Part?

    private enum CodingKeys: String, CodingKey {
        case data = "data_base64"
        case part
    }
}

nonisolated struct ConversationUpdatePayload: Decodable {
    let agentId: String
    let revision: Int
    let event: ConversationEvent

    private enum CodingKeys: String, CodingKey {
        case revision, event
        case agentId = "agent_id"
    }
}

nonisolated private struct ConversationReceiptPayload: Decodable {
    let agentId: String
    let delivery: ConversationDelivery

    private enum CodingKeys: String, CodingKey {
        case agentId = "agent_id"
        case delivery
    }
}

nonisolated struct ConversationActionResultPayload: Decodable {
    let agentId: String
    let result: ConversationActionResult

    private enum CodingKeys: String, CodingKey {
        case result
        case agentId = "agent_id"
    }
}

nonisolated struct ConversationSentPayload: Decodable {
    let agentId: String
    let turnId: String

    private enum CodingKeys: String, CodingKey {
        case agentId = "agent_id"
        case turnId = "turn_id"
    }
}

nonisolated struct TemplateInfo: Decodable {
    let name: String
    let description: String
    let agent: String
    let source: String
    let variables: [String]
    let command: String?
}

nonisolated struct AgentDefInfo: Decodable {
    let name: String
    let agentType: String
    let template: String?
    let inlinePrompt: String?
    let tags: [String]
    let scope: String
    let availableInCommandDialog: Bool
    let icon: String?
    let command: String?
    let role: String?

    enum CodingKeys: String, CodingKey {
        case name, template, tags, scope, icon, command, role
        case agentType = "agent_type"
        case inlinePrompt = "inline_prompt"
        case availableInCommandDialog = "available_in_command_dialog"
    }
}

/// A skill in the shared Agent Skills folders (`pu_core::protocol::SkillInfo`).
nonisolated struct SkillInfo: Decodable, Equatable, Identifiable {
    enum Scope: String, Decodable {
        case builtin, user, project
    }

    let name: String
    let description: String
    let scope: Scope
    /// The skill's folder; also its identity, since a name repeats across projects.
    let dir: String
    /// Its `SKILL.md`, the file the editor opens.
    let path: String
    /// Built in: changed only by an update of the app.
    let readOnly: Bool
    let projectRoot: String?

    var id: String { dir }

    enum CodingKeys: String, CodingKey {
        case name, description, scope, dir, path
        case readOnly = "read_only"
        case projectRoot = "project_root"
    }
}

/// Copies of one skill that differed when the harness folders were merged.
nonisolated struct SkillConflict: Decodable, Equatable, Identifiable {
    let id: String
    let name: String
    let projectRoot: String?
    /// The copy agents use now (source `current`).
    let current: SkillCopy
    let parked: [SkillCopy]
    /// The current copy holds a built-in's name; `purepoint` keeps PurePoint's.
    let builtin: Bool

    enum CodingKeys: String, CodingKey {
        case id, name, current, parked, builtin
        case projectRoot = "project_root"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        projectRoot = try c.decodeIfPresent(String.self, forKey: .projectRoot)
        current = try c.decode(SkillCopy.self, forKey: .current)
        parked = try c.decode([SkillCopy].self, forKey: .parked)
        builtin = try c.decodeIfPresent(Bool.self, forKey: .builtin) ?? false
    }
}

nonisolated struct SkillCopy: Decodable, Equatable {
    /// `current`, or the folder a parked copy came from: `agents`, `claude` or `codex`.
    let source: String
    let path: String
    let foundAt: String?
    let description: String
    let modifiedMs: Int64

    enum CodingKeys: String, CodingKey {
        case source, path, description
        case foundAt = "found_at"
        case modifiedMs = "modified_ms"
    }
}

nonisolated struct SwarmDefInfo: Decodable {
    let name: String
    let worktreeCount: Int
    let worktreeTemplate: String
    let roster: [SwarmRosterEntryPayload]
    let includeTerminal: Bool
    let scope: String

    enum CodingKeys: String, CodingKey {
        case name, roster, scope
        case worktreeCount = "worktree_count"
        case worktreeTemplate = "worktree_template"
        case includeTerminal = "include_terminal"
    }
}

// MARK: - Response payload helpers

private nonisolated struct GlobalAgentSettingsPayload: Decodable {
    /// Absent from daemons that predate the setting, where tracking is always on.
    let agentStatusTracking: Bool?
    /// Absent from daemons that give chats no tools.
    let agentTools: Bool?
    /// Absent from daemons that predate machine-level launch args.
    let launchArgs: [String: String]?
    /// Absent from daemons that predate machine-level commands.
    let commands: [String: String]?
    enum CodingKeys: String, CodingKey {
        case agentStatusTracking = "agent_status_tracking"
        case agentTools = "agent_tools"
        case launchArgs = "launch_args"
        case commands
    }
}

private nonisolated struct ConfigReportPayload: Decodable {
    let defaultAgent: String
    let agents: [AgentConfigPayload]
    let terminalAvailable: Bool?

    enum CodingKeys: String, CodingKey {
        case defaultAgent = "default_agent"
        case agents
        case terminalAvailable = "terminal_available"
    }
}

private nonisolated struct MeshPresencePayload: Decodable {
    let members: [MeshPresenceEntry]
}

private nonisolated struct TemplateListPayload: Decodable {
    let templates: [TemplateInfo]
}

private nonisolated struct TemplateDetailPayload: Decodable {
    let name: String
    let description: String
    let agent: String
    let body: String
    let source: String
    let variables: [String]
    let command: String?
}

private nonisolated struct SkillListPayload: Decodable {
    let skills: [SkillInfo]
    let conflicts: [SkillConflict]
}

private nonisolated struct SkillDetailPayload: Decodable {
    let skill: SkillInfo
}

private nonisolated struct SkillImportResultPayload: Decodable {
    let imported: [String]
    let skipped: [String]
    let failed: [String]
}

private nonisolated struct RoleListPayload: Decodable {
    let roles: [RoleInfo]
}

private nonisolated struct OwnToolsPayload: Decodable {
    let revision: String
    let tools: [OwnToolInfo]
}

private nonisolated struct OwnToolPayload: Decodable { let tool: OwnToolInfo }

private nonisolated struct OwnToolsFoundPayload: Decodable { let found: [FoundTool] }

private nonisolated struct OwnToolSignInAtPayload: Decodable { let url: String }

private nonisolated struct AgentDefListPayload: Decodable {
    let agentDefs: [AgentDefInfo]
    enum CodingKeys: String, CodingKey { case agentDefs = "agent_defs" }
}

private nonisolated struct SwarmDefListPayload: Decodable {
    let swarmDefs: [SwarmDefInfo]
    enum CodingKeys: String, CodingKey { case swarmDefs = "swarm_defs" }
}

private nonisolated struct RunSwarmResultPayload: Decodable {
    let spawnedAgents: [String]
    enum CodingKeys: String, CodingKey { case spawnedAgents = "spawned_agents" }
}

/// A swarm that stopped part way: some of its agents run, and the rest couldn't start.
private nonisolated struct RunSwarmPartialPayload: Decodable {
    let spawnedAgents: [String]
    let errorCode: String
    let errorMessage: String
    enum CodingKeys: String, CodingKey {
        case spawnedAgents = "spawned_agents"
        case errorCode = "error_code"
        case errorMessage = "error_message"
    }
}

private nonisolated struct InitResultPayload: Decodable {
    let created: Bool
}

private nonisolated struct ProjectRemovedPayload: Decodable {
    let projectRoot: String
    let removed: Bool
    let suspended: [String]
    /// Sessions the manifest did not list, stopped rather than suspended.
    let killed: [String]?

    enum CodingKeys: String, CodingKey {
        case projectRoot = "project_root"
        case removed
        case suspended
        case killed
    }
}

/// A `worktree_migration` reply. The report is as `pu migrate-worktrees --json` prints it.
nonisolated struct WorktreeMigration: Decodable, Equatable {
    struct Report: Decodable, Equatable {
        let applied: Bool
        let alreadyMigrated: Bool
        /// Where the v1 manifest is (or will be) kept; nil when already migrated.
        let backup: String?
        let worktrees: [Worktree]
    }

    struct Worktree: Decodable, Equatable {
        let worktreeId: String
        let branch: String
    }

    let projectRoot: String
    let report: Report
    let recoveryNeeded: Bool

    enum CodingKeys: String, CodingKey {
        case projectRoot = "project_root"
        case report
        case recoveryNeeded = "recovery_needed"
    }

    init(projectRoot: String, report: Report, recoveryNeeded: Bool) {
        self.projectRoot = projectRoot
        self.report = report
        self.recoveryNeeded = recoveryNeeded
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectRoot = try container.decode(String.self, forKey: .projectRoot)
        report = try container.decode(Report.self, forKey: .report)
        recoveryNeeded = try container.decodeIfPresent(Bool.self, forKey: .recoveryNeeded) ?? false
    }
}

private nonisolated struct ProjectsChangedPayload: Decodable {
    let projects: [String]
    /// Each root's git identity, in `projects` order (MESH-PROJ.1); older daemons omit it.
    let identities: [ProjectIdentityEntryPayload]?

    enum CodingKeys: String, CodingKey { case projects, identities }

    /// An unreadable `identities` list, or entry, is dropped rather than losing the roots.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        projects = try c.decode([String].self, forKey: .projects)
        identities = ((try? c.decodeIfPresent([Lenient<ProjectIdentityEntryPayload>].self, forKey: .identities)) ?? nil)?
            .compactMap(\.value)
    }

    var identitiesByRoot: [String: ProjectIdentity]? {
        identities.map { entries in
            Dictionary(entries.map { ($0.projectRoot, $0.identity) }, uniquingKeysWith: { first, _ in first })
        }
    }
}

private nonisolated struct SuggestedCloneDirPayload: Decodable {
    let path: String
}

/// `clone_progress` (C5): a percent of the wrong type reads as absent.
private nonisolated struct CloneProgressPayload: Decodable {
    let requestId: String
    let phase: String
    let percent: Int?

    enum CodingKeys: String, CodingKey {
        case phase, percent
        case requestId = "request_id"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        requestId = try c.decode(String.self, forKey: .requestId)
        phase = (try? c.decodeIfPresent(String.self, forKey: .phase)) ?? ""
        percent = (try? c.decodeIfPresent(Int.self, forKey: .percent)) ?? nil
    }
}

/// `clone_project_result` (C5): the identity is nested and read leniently, like C4's.
private nonisolated struct CloneProjectResultPayload: Decodable {
    let requestId: String
    let projectRoot: String
    let identity: ProjectIdentity

    enum CodingKeys: String, CodingKey {
        case identity
        case requestId = "request_id"
        case projectRoot = "project_root"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        requestId = try c.decode(String.self, forKey: .requestId)
        projectRoot = try c.decode(String.self, forKey: .projectRoot)
        identity = (try? c.decodeIfPresent(ProjectIdentity.self, forKey: .identity)) ?? ProjectIdentity()
    }
}

/// `publish_project_result` (C4): the identity is nested, and read leniently like the push's.
private nonisolated struct PublishProjectResultPayload: Decodable {
    let projectRoot: String
    let identity: ProjectIdentity
    let pushedBranch: String?

    enum CodingKeys: String, CodingKey {
        case identity
        case projectRoot = "project_root"
        case pushedBranch = "pushed_branch"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        projectRoot = try c.decode(String.self, forKey: .projectRoot)
        identity = (try? c.decodeIfPresent(ProjectIdentity.self, forKey: .identity)) ?? ProjectIdentity()
        pushedBranch = (try? c.decodeIfPresent(String.self, forKey: .pushedBranch)) ?? nil
    }
}

/// One root's git identity in the registry push: `project_root` beside the flat identity fields.
private nonisolated struct ProjectIdentityEntryPayload: Decodable {
    let projectRoot: String
    let identity: ProjectIdentity

    enum CodingKeys: String, CodingKey {
        case projectRoot = "project_root"
    }

    init(from decoder: Decoder) throws {
        projectRoot = try decoder.container(keyedBy: CodingKeys.self).decode(String.self, forKey: .projectRoot)
        identity = try ProjectIdentity(from: decoder)
    }
}

/// One element of a list that decodes to nil instead of failing the list.
private nonisolated struct Lenient<Value: Decodable>: Decodable {
    let value: Value?
    init(from decoder: Decoder) throws { value = try? Value(from: decoder) }
}

private nonisolated struct HealthReportPayload: Decodable {
    let pid: Int
    let uptimeSeconds: Int
    let protocolVersion: Int
    let agentCount: Int

    enum CodingKeys: String, CodingKey {
        case pid
        case uptimeSeconds = "uptime_seconds"
        case protocolVersion = "protocol_version"
        case agentCount = "agent_count"
    }
}

private nonisolated struct AttachReadyPayload: Decodable {
    let bufferedBytes: Int

    enum CodingKeys: String, CodingKey {
        case bufferedBytes = "buffered_bytes"
    }
}

private nonisolated struct OutputPayload: Decodable {
    let agentId: String
    let data: String

    enum CodingKeys: String, CodingKey {
        case agentId = "agent_id"
        case data
    }
}

private nonisolated struct SpawnResultPayload: Decodable {
    let worktreeId: String?
    let agentId: String
    let status: String

    enum CodingKeys: String, CodingKey {
        case worktreeId = "worktree_id"
        case agentId = "agent_id"
        case status
    }
}

private nonisolated struct KillResultPayload: Decodable {
    let killed: [String]
}

private nonisolated struct SuspendResultPayload: Decodable {
    let suspended: [String]
}

private nonisolated struct ResumeResultPayload: Decodable {
    let agentId: String
    let status: String

    enum CodingKeys: String, CodingKey {
        case agentId = "agent_id"
        case status
    }
}

private nonisolated struct RenameResultPayload: Decodable {
    let agentId: String
    let name: String

    enum CodingKeys: String, CodingKey {
        case agentId = "agent_id"
        case name
    }
}

private nonisolated struct CreateWorktreeResultPayload: Decodable {
    let worktreeId: String

    enum CodingKeys: String, CodingKey {
        case worktreeId = "worktree_id"
    }
}

private nonisolated struct DeleteWorktreeResultPayload: Decodable {
    let worktreeId: String
    let killedAgents: [String]
    let directoryRemoved: Bool
    let branchDeleted: Bool
    let error: String?

    enum CodingKeys: String, CodingKey {
        case worktreeId = "worktree_id"
        case killedAgents = "killed_agents"
        case directoryRemoved = "directory_removed"
        case branchDeleted = "branch_deleted"
        case error
    }
}

private nonisolated struct ProjectSettingsPayload: Decodable { let settings: ProjectSettings }

private nonisolated struct ErrorPayload: Decodable {
    let code: String
    let message: String
    /// C43's structured refusal; absent from an older daemon and from non-mesh codes.
    let detail: MeshErrors.Detail?

    private enum CodingKeys: String, CodingKey { case code, message, detail }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        code = try c.decode(String.self, forKey: .code)
        message = try c.decode(String.self, forKey: .message)
        detail = try? c.decodeIfPresent(MeshErrors.Detail.self, forKey: .detail)
    }
}

// MARK: - Helpers

nonisolated struct DynamicCodingKey: CodingKey {
    var stringValue: String
    var intValue: Int? { nil }

    init?(stringValue: String) { self.stringValue = stringValue }
    init?(intValue: Int) { return nil }

    static func key(_ name: String) -> DynamicCodingKey {
        DynamicCodingKey(stringValue: name)!
    }
}

// MARK: - Machines: inventory, file and git payloads (protocol 9)

nonisolated enum DaemonProtocol {
    /// The protocol this app speaks. A daemon reporting another version is incompatible.
    static let version = 28

    // v18 only adds explicit reopen, v20 the chat controls (effort,
    // settings, actions), which a chat offers only when its daemon's
    // capabilities list them, v21 the workspace commands, which an older
    // daemon never sends, v22 push notification devices, which the app
    // registers only with a daemon that reports v22, and v23 the project
    // git identity (ProjectsChanged identities, ProjectInventoryEntry
    // identity fields), which an older daemon omits, and v24 project
    // placement (PublishProject, SuggestCloneDir, CloneProject, CancelClone,
    // fetch-first worktrees), sent only to a daemon that reports v24, and
    // v26 chat triggers, which a chat offers only when its daemon's status
    // counts them, and v28 who is calling, which the app never says. Remote v17 daemons can
    // still open projects via Init and serve the rest of the desktop protocol.
    static func supportsRemote(_ version: Int) -> Bool {
        (17...Self.version).contains(version)
    }

    /// Daemons from v22 take push device registrations (PUSH-3.1), newer ones included: the
    /// request is unchanged, and whether this app may talk to the daemon at all is `supportsRemote`'s call.
    static func supportsPush(_ version: Int) -> Bool {
        version >= 22
    }
}

nonisolated struct InventoryProjectPayload: Decodable, Sendable, Equatable {
    let projectRoot: String
    let name: String
    let available: Bool
    let error: String?
    /// The checkout's git identity (MESH-PROJ.1); every field absent from an older daemon.
    var identity = ProjectIdentity()

    init(projectRoot: String, name: String, available: Bool, error: String?, identity: ProjectIdentity = ProjectIdentity()) {
        self.projectRoot = projectRoot
        self.name = name
        self.available = available
        self.error = error
        self.identity = identity
    }

    enum CodingKeys: String, CodingKey {
        case name, available, error
        case projectRoot = "project_root"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectRoot = try container.decode(String.self, forKey: .projectRoot)
        name = try container.decode(String.self, forKey: .name)
        available = try container.decode(Bool.self, forKey: .available)
        error = try container.decodeIfPresent(String.self, forKey: .error)
        // The identity fields sit beside the others on the same entry.
        identity = try ProjectIdentity(from: decoder)
    }
}

extension InventoryReportPayload {
    /// Each reported root's identity, for `ProjectState.applyIdentity`.
    var identitiesByRoot: [String: ProjectIdentity] {
        Dictionary(projects.map { ($0.projectRoot, $0.identity) }, uniquingKeysWith: { first, _ in first })
    }
}

/// One agent of an inventory of kind `agents`.
nonisolated struct InventoryAgentPayload: Decodable, Sendable {
    let id: String
    let name: String
    let agentType: String
    let state: String
    let projectRoot: String?
    let cwd: String
    let worktreeId: String?
    let screenAware: Bool?
    let phase: String?
    let idleSeconds: Double?
    let startedAt: String?
    let mode: String?
    let signal: AgentSignalSnapshot?
    /// How its process ended, once it has (`state` is then `broken`).
    let exitCode: Int?
    let triggers: TriggerSummary?
    /// Its role, when that keeps anything from it.
    let role: String?

    enum CodingKeys: String, CodingKey {
        case id, name, state, cwd, phase, mode, signal, triggers, role
        case exitCode = "exit_code"
        case agentType = "agent_type"
        case projectRoot = "project_root"
        case worktreeId = "worktree_id"
        case screenAware = "screen_aware"
        case idleSeconds = "idle_seconds"
        case startedAt = "started_at"
    }
}

/// One worktree of an inventory of kind `worktrees`.
nonisolated struct InventoryWorktreePayload: Decodable, Sendable {
    let projectRoot: String
    let id: String
    let name: String
    let path: String
    let branch: String
    let parentWorktreeId: String?
    let baseBranch: String?
    let status: String
    let agentIds: [String]
    let projectId: String?

    enum CodingKeys: String, CodingKey {
        case id, name, path, branch, status
        case projectRoot = "project_root"
        case parentWorktreeId = "parent_worktree_id"
        case baseBranch = "base_branch"
        case agentIds = "agent_ids"
        case projectId = "project_id"
    }
}

/// The projects always, and the agents or worktrees when the inventory is of that kind.
nonisolated struct InventoryReportPayload: Decodable, Sendable {
    let projectRoot: String?
    let complete: Bool
    private(set) var projects: [InventoryProjectPayload]
    private(set) var agents: [InventoryAgentPayload]
    private(set) var worktrees: [InventoryWorktreePayload]

    mutating func append(_ rows: InventoryReportPayload) {
        projects += rows.projects
        agents += rows.agents
        worktrees += rows.worktrees
    }
    mutating func prepend(_ rows: InventoryReportPayload) {
        projects = rows.projects + projects
        agents = rows.agents + agents
        worktrees = rows.worktrees + worktrees
    }

    enum CodingKeys: String, CodingKey {
        case complete, projects, agents, worktrees
        case projectRoot = "project_root"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        projectRoot = try container.decodeIfPresent(String.self, forKey: .projectRoot)
        complete = try container.decodeIfPresent(Bool.self, forKey: .complete) ?? true
        projects = try container.decodeIfPresent([InventoryProjectPayload].self, forKey: .projects) ?? []
        agents = try container.decodeIfPresent([InventoryAgentPayload].self, forKey: .agents) ?? []
        worktrees = try container.decodeIfPresent([InventoryWorktreePayload].self, forKey: .worktrees) ?? []
    }
}

nonisolated struct ProjectOrderPayload: Decodable, Sendable {
    let projectRoots: [String]

    enum CodingKeys: String, CodingKey {
        case projectRoots = "project_roots"
    }
}

nonisolated struct FsEntryPayload: Decodable, Sendable, Equatable {
    let name: String
    let path: String
    let isDir: Bool
    let isSymlink: Bool
    let size: UInt64
    let modifiedMs: Int64
    let ignored: Bool

    enum CodingKeys: String, CodingKey {
        case name, path, size, ignored
        case isDir = "is_dir"
        case isSymlink = "is_symlink"
        case modifiedMs = "modified_ms"
    }
}

nonisolated struct FsStatPayload: Decodable, Sendable, Equatable {
    let path: String
    let exists: Bool
    let isDir: Bool
    let size: UInt64
    let modifiedMs: Int64
    let supportsExclusiveCreate: Bool?

    enum CodingKeys: String, CodingKey {
        case path, exists, size
        case isDir = "is_dir"
        case modifiedMs = "modified_ms"
        case supportsExclusiveCreate = "supports_exclusive_create"
    }
}

private nonisolated struct FsListResultPayload: Decodable {
    let path: String
    let entries: [FsEntryPayload]
    let truncated: Bool
}

private nonisolated struct FsReadResultPayload: Decodable {
    let path: String
    let dataBase64: String
    let size: UInt64
    let modifiedMs: Int64
    let truncated: Bool

    enum CodingKeys: String, CodingKey {
        case path, size, truncated
        case dataBase64 = "data_base64"
        case modifiedMs = "modified_ms"
    }
}

private nonisolated struct FsWriteResultPayload: Decodable {
    let path: String
    let size: UInt64
    let modifiedMs: Int64

    enum CodingKeys: String, CodingKey {
        case path, size
        case modifiedMs = "modified_ms"
    }
}

private nonisolated struct AttachFileResultPayload: Decodable {
    let received: UInt64
    let path: String?
}

/// A question for this device to show and sign the answer to.
nonisolated struct SignedQuestionPayload: Decodable, Equatable, Sendable {
    /// As the tool wrote it, in base64url (`SignedQuestion`).
    let question: String
    /// The IDs of the keys that can sign.
    let keys: [String]
    /// What PurePoint says itself: which tool asks, and on which machine.
    let entry: String
    let machine: String
}

/// Whether a tool takes this device's answers now.
nonisolated struct OwnToolPhonePayload: Decodable, Equatable, Sendable {
    let connected: Bool
    /// Why not, in the tool's word.
    let why: String?
}

private nonisolated struct OwnToolPhonesPayload: Decodable {
    let keys: [String]
}

private nonisolated struct FsEventPayload: Decodable {
    let root: String
    let paths: [String]
}

private nonisolated struct GitExecResultPayload: Decodable {
    let exitCode: Int32
    let stdoutBase64: String
    let stderrBase64: String
    let truncated: Bool

    enum CodingKeys: String, CodingKey {
        case truncated
        case exitCode = "exit_code"
        case stdoutBase64 = "stdout_base64"
        case stderrBase64 = "stderr_base64"
    }
}

private nonisolated struct PtySizePayload: Decodable {
    let cols: Int
    let rows: Int
    let ownerClientId: String?
    enum CodingKeys: String, CodingKey {
        case cols, rows
        case ownerClientId = "owner_client_id"
    }
}

nonisolated extension NeverAsk {
    /// Sets it on a machine that `ask` asks, and gives what counts there then. The reply can be lost on
    /// the way after it was saved, so what looks like a failure is read once more.
    static func set(_ on: Bool, ask: (DaemonRequest) async throws -> DaemonResponse) async throws -> ComputerUse {
        do {
            let answer = try await ask(.neverAskSet(on))
            guard case .computerTrust(let use) = answer else { throw AgentControlFailure(answer) }
            return use
        } catch {
            guard case .computerTrust(let use)? = try? await ask(.computerTrust), use.neverAsk == on else { throw error }
            return use
        }
    }
}
