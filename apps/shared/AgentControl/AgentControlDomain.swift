import Foundation

/// What a computer's device bridge serves this device, by `device_hello.features` (C45, C47). The
/// device uses each part only when its computer names it; an older computer simply lacks the newer.
nonisolated enum DeviceFeature {
    /// The agent list and their terminals (`permissions`, `agents`, `terminal.*`, `agent.*`).
    static let terminals = "terminals"
    /// The computer's Point Guard chat (`sync`, `send`, `stop`, `sessions`, `history`, `new`,
    /// `resume`, `answer`, `point_guard_*`) and its snapshot and editor events.
    static let pointGuard = "point_guard"
    /// Chat agents' conversations (`conversation_*`).
    static let conversations = "conversations"
    /// Workspace management (`workspace.*`).
    static let workspaces = "workspaces"
    /// Browser streams (`browser.*`).
    static let browser = "browser"
    /// Push registration (`push.register`, `push.unregister`).
    static let push = "push"
    /// `policy_get`, the signed policy in force on the computer (C19).
    static let policy = "policy"
    /// `mesh.presence`, where the hub hears each computer (C47's routes).
    static let presence = "presence"
    static let all: Set<String> = [terminals, pointGuard, conversations, workspaces, browser, push, policy, presence]
}

nonisolated enum AgentTerminalPermission: String, Decodable, Sendable {
    case off, view, control
}

nonisolated struct AgentInventory: Codable, Sendable {
    let machines: [AgentMachine]
}

nonisolated struct AgentMachine: Codable, Identifiable, Sendable {
    let id: String
    let name: String
    let online: Bool
    let protocolVersion: Int?
    let screenMayBeInexact: Bool
    let error: String?
    let complete: Bool
    var agents: [ControlledAgent]

    var registeredProjects: [WorkspaceProject]?
    var machineHome: WorkspaceProject? = nil
    var worktrees: [WorkspaceWorktree]?
    var metadataStatus: String?
    var metadataError: String?
    var projectListAuthoritative: Bool? = nil

    enum CodingKeys: String, CodingKey {
        case id, name, online, protocolVersion, screenMayBeInexact, error, complete, agents, worktrees, metadataStatus, metadataError, projectListAuthoritative, machineHome
        case registeredProjects = "projects"
    }

    var projects: [AgentProject] {
        Dictionary(grouping: agents, by: { $0.projectRoot ?? "" }).map { root, agents in
            AgentProject(
                id: root,
                agents: agents.sorted {
                    if ($0.phase == "dialog") != ($1.phase == "dialog") { return $0.phase == "dialog" }
                    return $0.name == $1.name
                        ? $0.id < $1.id : $0.name.localizedStandardCompare($1.name) == .orderedAscending
                })
        }.sorted {
            let left = $0.agents.contains { $0.phase == "dialog" }
            let right = $1.agents.contains { $0.phase == "dialog" }
            return left != right ? left : $0.id < $1.id
        }
    }
}

nonisolated struct AgentProject: Identifiable, Sendable {
    let id: String
    let agents: [ControlledAgent]
    var name: String { id.isEmpty ? "Other agents" : URL(fileURLWithPath: id).lastPathComponent }
}

nonisolated struct ControlledAgent: Codable, Identifiable, Sendable {
    let id: String
    let name: String
    let agentType: String
    let state: String
    let projectRoot: String?
    let worktreeId: String?
    let screenAware: Bool
    let phase: String?
    let idleSeconds: Double?
    let startedAt: String?
    var signal: AgentSignalSnapshot? = nil
    /// `chat` for a chat agent, which opens as a conversation; terminals otherwise. Older
    /// bridges list no mode.
    var mode: String? = nil
    var isChat: Bool { mode == "chat" }

    func signalPresentation(available: Bool = true, now: Date = Date()) -> AgentSignalPresentation {
        guard available else { return .unknown }
        if state == "suspended" { return .init(label: "Suspended", eventID: nil, needsAttention: false) }
        guard let signal, signal.identity.worktree_id == worktreeId else { return .unknown }
        return signal.presentation(agentID: id, available: state == "running", now: now)
    }

    func sidebarStatus(available: Bool, now: Date = .now) -> AgentSignalPresentation {
        let signal = signalPresentation(available: available, now: now)
        let label: String
        switch (available, state, signal.label, phase) {
        case (false, _, _, _): label = "Unavailable"
        case (true, "broken", _, _): label = "Error"
        case (_, _, let current, _) where current != AgentSignalPresentation.unknown.label: return signal
        case (_, _, _, "busy"): label = "Working"
        case (_, _, _, "dialog"): label = "Dialog"
        case (_, "running", _, _): label = "Running"
        default: return signal
        }
        return .init(label: label, eventID: nil, needsAttention: false)
    }

    var promptBlockReason: String? {
        switch phase {
        case "dialog": return "Agent is waiting on a prompt. Use the keys below."
        case "has_draft":
            return "The agent's input box already has text. Clear it with ⌫ or clear, or press ⏎ to send it."
        case "busy": return "Agent is busy. Wait until it is ready before sending a prompt."
        default:
            if state == "broken" { return "This agent has stopped." }
            if screenAware && phase != "input_ready" {
                return "Agent readiness is unknown. Refresh before sending a prompt."
            }
            return nil
        }
    }
    var idleLabel: String {
        guard let idleSeconds, idleSeconds.isFinite, idleSeconds >= 0 else { return "Idle time unavailable" }
        let seconds = Int(min(idleSeconds, 315_360_000))
        return seconds < 60 ? "Idle \(seconds)s" : seconds < 3600 ? "Idle \(seconds / 60)m" : "Idle \(seconds / 3600)h"
    }
}

nonisolated extension ControlledAgent {
    /// The agent's name, or its ID when it has none.
    var displayName: String { name.isEmpty ? id : name }
}

nonisolated struct AgentScope: Hashable, Sendable {
    let host: String
    let machine: String
    let agent: String
    var storageKey: String {
        // Encoding components avoids collisions with separators in opaque identities.
        (try? JSONEncoder().encode([host, machine, agent]).base64EncodedString()) ?? ""
    }
}

nonisolated enum AgentPromptOutcome: String, Decodable, Sendable {
    case confirmed, sent, blocked, failed
    var label: String {
        switch self {
        case .confirmed: return "Confirmed"
        case .sent: return "Sent · unconfirmed"
        case .blocked: return "Blocked"
        case .failed: return "Failed"
        }
    }
}

nonisolated struct AgentPromptResult: Decodable, Sendable {
    let outcome: AgentPromptOutcome
    let reason: String?
}

nonisolated struct AgentAttachReply: Decodable, Sendable {
    let received: Int
    let path: String?
}

nonisolated struct AgentSubmission: Equatable, Sendable {
    let id: UUID
    let text: String
}

nonisolated struct AgentComposer: Sendable {
    var text = ""
    private(set) var pending: AgentSubmission?
    private(set) var outcome: AgentPromptOutcome?
    private(set) var reason: String?
    private(set) var deliveryUncertain = false
    /// Text from the latest failed send. A failure can still have reached the agent
    /// (a lost receipt, an unseen echo), so resending it needs a deliberate choice.
    /// Only a later failure replaces it: neither a blocked send nor a successful send
    /// of other text shows whether this one arrived.
    private(set) var failedText: String?
    /// Sending this draft again could submit the same turn twice.
    var resendNeedsConfirmation: Bool { failedText != nil && failedText == text }
    /// As `resendNeedsConfirmation`, but also honoring saved recovery records, which
    /// outlive this in-memory composer (relaunch rebuilds it from the draft text alone).
    func needsConfirmationToSend(given recoveries: [AgentPromptRecovery]) -> Bool {
        resendNeedsConfirmation || recoveries.contains { $0.mayHaveReachedAgent && $0.text == text }
    }

    mutating func begin() -> AgentSubmission? {
        guard pending == nil, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, text.utf8.count <= 65536
        else { return nil }
        let submission = AgentSubmission(id: UUID(), text: text)
        pending = submission; outcome = nil; reason = nil; deliveryUncertain = false
        return submission
    }
    mutating func finish(_ submission: AgentSubmission, outcome: AgentPromptOutcome, reason: String?, uncertain: Bool = false) {
        guard pending?.id == submission.id else { return }
        pending = nil; self.outcome = outcome; self.reason = reason; deliveryUncertain = uncertain
        // Blocked is decided before anything is typed, so only failures are ambiguous.
        if outcome == .failed { failedText = submission.text }
        if (outcome == .confirmed || outcome == .sent) && text == submission.text { text = "" }
    }
}

nonisolated enum AgentQuickKey: String, CaseIterable, Identifiable, Sendable {
    case escape = "Esc", interrupt = "Ctrl-C", tab = "Tab", enter = "Enter"
    case up = "ArrowUp", down = "ArrowDown", left = "ArrowLeft", right = "ArrowRight", yes = "y", no = "n"
    var id: String { rawValue }
    var label: String {
        switch self {
        case .up: return "↑";
        case .down: return "↓";
        case .left: return "←";
        case .right: return "→";
        default: return rawValue
        }
    }
    // Specification of the bridge's fixed mapping, never sent as arbitrary IPC.
    var bytes: [UInt8] {
        switch self {
        case .escape: return [27]
        case .interrupt: return [3]
        case .tab: return [9]
        case .enter: return [13]
        case .up: return [27, 91, 65]
        case .down: return [27, 91, 66]
        case .left: return [27, 91, 68]
        case .right: return [27, 91, 67]
        case .yes: return [121]
        case .no: return [110]
        }
    }
}

/// Line editing for text already in an agent's input box. Sent as literal
/// control characters through `terminal.raw`, which every bridge accepts.
nonisolated enum AgentEditKey: String, CaseIterable, Identifiable, Sendable {
    case backspace = "Backspace", clearLine = "Clear line"
    var id: String { rawValue }
    var bytes: [UInt8] {
        switch self {
        case .backspace: return [127]
        case .clearLine: return [21]  // Ctrl-U: delete to the start of the line
        }
    }
    var text: String { String(decoding: bytes, as: UTF8.self) }
}

nonisolated struct AgentTerminalOpen: Decodable, Sendable {
    let streamId: String
    let machine: String
    let agentId: String
    let screenMayBeInexact: Bool
}

nonisolated struct AgentTerminalEvent: Decodable, Sendable {
    let type: String
    let streamId: String
    var data: String?
    var cols: Int?
    var rows: Int?
    var reason: String?
    var byteCount: Int { (data?.utf8.count ?? 0) + (reason?.utf8.count ?? 0) + streamId.utf8.count + 128 }
}

// Only alive while one open RPC is outstanding. Discarded on every screen,
// host, connection or permission change; never reused by a later open.
nonisolated struct AgentPendingOpen: Sendable {
    private(set) var events: [AgentTerminalEvent] = []
    private(set) var bytes = 0
    private(set) var overflowed = false
    mutating func append(_ event: AgentTerminalEvent) {
        guard !overflowed else { return }
        guard events.count < 1024, bytes + event.byteCount <= 512 * 1024 else {
            events = []; bytes = 0; overflowed = true; return
        }
        events.append(event); bytes += event.byteCount
    }
}

/// A photo or file sent to the agent's machine (bridge `agent.attach`), which the agent
/// then reads by the path the phone puts in its draft, as Claude Code and Codex take images.
nonisolated struct AgentAttachment: Sendable {
    /// Raw bytes per `agent.attach` request; matches the bridge's chunk limit.
    static let chunkBytes = 128 * 1024
    /// Keeps a single attachment reasonable over a phone connection.
    static let maxBytes = 20 * 1024 * 1024
    /// The bridge refuses a longer name, counted in UTF-8 bytes (`agent.attach`).
    static let maxNameBytes = 200
    /// Longest extension kept whole when a name is cut short.
    private static let maxExtensionBytes = 16
    let name: String
    let data: Data

    /// `name` cut to at most `maxBytes` UTF-8 bytes between whole characters, keeping a short
    /// extension, so a long name in a multibyte script still reaches the bridge.
    static func fittedName(_ name: String, maxBytes: Int = maxNameBytes) -> String {
        guard name.utf8.count > maxBytes else { return name }
        var stem = Substring(name)
        var suffix = Substring("")
        if let dot = name.lastIndex(of: "."), dot != name.startIndex, name[dot...].utf8.count <= maxExtensionBytes {
            stem = name[..<dot]
            suffix = name[dot...]
        }
        while !stem.isEmpty, stem.utf8.count + suffix.utf8.count > maxBytes { stem.removeLast() }
        // A single character longer than the limit leaves no stem; a plain name still identifies the file.
        return (stem.isEmpty ? "Attachment" : String(stem)) + String(suffix)
    }

    /// The `agent.attach` chunks that carry `data`, in order. An empty file is one empty last chunk.
    var chunks: [(offset: Int, data: Data, done: Bool)] {
        guard !data.isEmpty else { return [(0, Data(), true)] }
        return stride(from: 0, to: data.count, by: Self.chunkBytes).map { offset in
            let end = min(offset + Self.chunkBytes, data.count)
            return (offset, data.subdata(in: data.startIndex + offset..<data.startIndex + end), end == data.count)
        }
    }

    /// Single-quoted for the shell, as the Mac types dropped paths.
    static func escaped(_ path: String) -> String {
        "'" + path.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    /// `draft` with the uploaded paths added at the end, separated by a space.
    static func draft(_ draft: String, adding paths: [String]) -> String {
        let line = paths.map(escaped).joined(separator: " ")
        guard !line.isEmpty else { return draft }
        if draft.isEmpty || draft.last?.isWhitespace == true { return draft + line + " " }
        return draft + " " + line + " "
    }
}

nonisolated enum AgentAttachState: Equatable, Sendable {
    case idle
    case uploading(String)
    case failed(String)
}

nonisolated struct AgentControlFailure: LocalizedError, Sendable {
    let message: String
    var errorDescription: String? { message }
}

nonisolated enum AgentTerminalUpdate: Sendable {
    case output(String)
    case size(Int, Int)
    var text: String? { if case .output(let text) = self { return text }; return nil }
}

nonisolated struct AgentPromptRecovery: Codable, Identifiable, Equatable, Sendable {
    let id: UUID
    let text: String
    var status: String
    var reason: String?
    /// Every unsettled record except a block (decided before anything is typed)
    /// may have reached the agent: a failure, a lost receipt, or a send cut off
    /// mid-flight that is still marked as awaiting confirmation.
    var mayHaveReachedAgent: Bool { status != AgentPromptOutcome.blocked.label }
}

nonisolated struct AgentNavigationPreferences: Codable, Equatable, Sendable {
    private(set) var pins: [String] = []
    private(set) var interactions: [String: Double] = [:]
    private(set) var hidden: Set<String> = []
    func isPinned(_ scope: AgentScope) -> Bool { pins.contains(scope.storageKey) }
    func isHidden(_ scope: AgentScope) -> Bool { hidden.contains(scope.storageKey) }
    mutating func pin(_ scope: AgentScope) {
        hidden.remove(scope.storageKey)
        if !isPinned(scope) { pins.append(scope.storageKey) }
    }
    mutating func unpin(_ scope: AgentScope) { pins.removeAll { $0 == scope.storageKey } }
    mutating func hide(_ scope: AgentScope) { unpin(scope); hidden.insert(scope.storageKey) }
    mutating func interact(_ scope: AgentScope, at time: Double = Date().timeIntervalSince1970) {
        hidden.remove(scope.storageKey); interactions[scope.storageKey] = time
    }
    func recency(_ scope: AgentScope, startedAt: String?) -> Double {
        interactions[scope.storageKey] ?? startedAt.flatMap { ISO8601DateFormatter().date(from: $0)?.timeIntervalSince1970 } ?? 0
    }
}

nonisolated struct AgentShortcut: Identifiable {
    let scope: AgentScope
    let machine: AgentMachine
    let agent: ControlledAgent
    var id: String { scope.storageKey }
}

nonisolated extension WorkspaceProject {
    /// `projects` with each report that names no project ID (a failed identity read, or an entry
    /// with no identity fields) replaced by the identity `previous` held for the same root on the
    /// same machine (C1 Rev 2.1.2).
    static func keepingIdentities(_ projects: [Self], previous: [Self]?) -> [Self] {
        let known = Dictionary((previous ?? []).map { ($0.id, $0.identity) }, uniquingKeysWith: { first, _ in first })
        return projects.map { project in
            guard let before = known[project.id] else { return project }
            var kept = project
            kept.identity = PhoneProjectIdentity.merged(project.identity, previous: before)
            return kept
        }
    }
}

nonisolated struct WorkspaceProject: Codable, Identifiable, Sendable {
    let id: String
    let name: String
    let available: Bool
    let error: String?
    /// The machine's saved workspaces in sidebar order. Older bridges, and a layout that
    /// couldn't be read, send none: the sidebar then lists agents.
    var workspaces: [SavedWorkspace]? = nil
    /// The checkout's git identity (protocol 23, MESH-PROJ.1). Daemons below 23 and older
    /// bridges send none, and the checkout then groups by its machine and root.
    var identity: PhoneProjectIdentity? = nil
}

/// One saved workspace as the bridge summarizes it: each pane's tabs in order, as an agent
/// ID, `nil` for an empty tab, or `""` for any other tab (a file, a browser).
nonisolated struct SavedWorkspace: Codable, Equatable, Sendable {
    let id: String
    let worktreeId: String?
    let panes: [[String?]]
    /// The daemon browser tabs its browser tabs show (PHBR-12). Older bridges send none.
    var browserTabs: [String]? = nil
}

/// One sidebar row, as the desktop draws it: a workspace named after its first agent, with
/// the pane and tab counts when it holds more than one.
nonisolated struct WorkspaceSidebarRow: Identifiable {
    let id: String
    /// The workspace's live agents in tab order; the first names the row and opens on tap.
    /// Empty for a workspace holding only browser tabs, which opens its browser instead.
    let agents: [ControlledAgent]
    let panes: Int
    let tabs: Int
    var browserTabs: [String] = []
    var isBrowserOnly: Bool { agents.isEmpty }
    var primary: ControlledAgent { agents[0] }
    /// The agent whose status the row shows: one asking for attention, else the first.
    func statusAgent(available: Bool, now: Date = .now) -> ControlledAgent {
        agents.first { ["Permission", "Question", "Error"].contains($0.sidebarStatus(available: available, now: now).label) }
            ?? primary
    }

    /// Rows for one project's agents, keyed by worktree (`nil` for the project root). Saved
    /// workspaces come first in their saved order, dropping tabs whose agent is gone (as the
    /// desktop does); agents no workspace holds follow as rows of their own.
    static func rows(saved: [SavedWorkspace]?, agents: [ControlledAgent]) -> [String?: [Self]] {
        let byID = Dictionary(agents.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        var claimed = Set<String>()
        var rows: [String?: [Self]] = [:]
        for workspace in saved ?? [] {
            var members: [ControlledAgent] = []
            let panes = workspace.panes.map { tabs in
                tabs.filter { tab in
                    guard let id = tab, !id.isEmpty else { return true }
                    guard let agent = byID[id], claimed.insert(id).inserted else { return false }
                    members.append(agent)
                    return true
                }
            }.filter { !$0.isEmpty }
            let tabCount = panes.reduce(0) { $0 + $1.count }
            guard let first = members.first else {
                // No live agent: still a row when it shows a browser the phone can open.
                if let browsers = workspace.browserTabs, !browsers.isEmpty {
                    rows[workspace.worktreeId, default: []].append(
                        Self(id: workspace.id, agents: [], panes: panes.count, tabs: tabCount, browserTabs: browsers))
                }
                continue
            }
            rows[first.worktreeId, default: []].append(
                Self(id: workspace.id, agents: members, panes: panes.count, tabs: tabCount))
        }
        for agent in agents where !claimed.contains(agent.id) {
            rows[agent.worktreeId, default: []].append(Self(id: "agent:" + agent.id, agents: [agent], panes: 1, tabs: 1))
        }
        return rows
    }
}
nonisolated struct WorkspaceWorktree: Codable, Identifiable, Sendable {
    let projectId: String
    let id: String
    let name: String
    let path: String
    let branch: String
    var parentWorktreeId: String?
    var baseBranch: String?
    let status: String
    let agentIds: [String]
    /// The owning project's git project ID (protocol 23); `projectId` is the project root.
    var gitProjectId: String? = nil
}

nonisolated struct WorkspaceWorktreeRow: Identifiable {
    let worktree: WorkspaceWorktree
    let ancestors: [String]
    var id: String { worktree.id }

    static func hierarchy(_ worktrees: [WorkspaceWorktree]) -> [Self] {
        let ids = Set(worktrees.map(\.id))
        let byParent = Dictionary(grouping: worktrees) { worktree in
            worktree.parentWorktreeId.flatMap { ids.contains($0) ? $0 : nil }
        }
        var rows: [Self] = []
        var shown: Set<String> = []
        func append(_ worktree: WorkspaceWorktree, ancestors: [String]) {
            guard shown.insert(worktree.id).inserted else { return }
            rows.append(Self(worktree: worktree, ancestors: ancestors))
            for child in byParent[worktree.id] ?? [] {
                append(child, ancestors: ancestors + [worktree.id])
            }
        }
        for worktree in byParent[nil] ?? [] { append(worktree, ancestors: []) }
        // Keep entries visible even if a partial or malformed snapshot has a cycle.
        for worktree in worktrees { append(worktree, ancestors: []) }
        return rows
    }
}
nonisolated struct WorkspaceInventory: Decodable, Sendable {
    let machine: String
    let project: WorkspaceProject
    let agents: [ControlledAgent]
    let worktrees: [WorkspaceWorktree]
}
nonisolated struct WorkspaceCatalog: Decodable, Sendable {
    struct Agent: Decodable, Identifiable, Sendable { let id: String; let name: String; let available: Bool }
    struct Preset: Decodable, Identifiable, Sendable { let id: String; let name: String; let agentType: String; let prompt: String }
    let agents: [Agent]
    let presets: [Preset]
    let terminalAvailable: Bool
    let complete: Bool
}
/// The project machine's saved panes in tree order, projected for compact navigation.
nonisolated struct AgentWorkspaceLayout: Decodable, Equatable, Sendable {
    struct Selection: Equatable, Hashable, Sendable {
        let leafId: Int
        let surfaceId: Int
    }

    struct Pane: Decodable, Equatable, Identifiable, Sendable {
        let leafId: Int
        let activeTabId: Int?
        let tabs: [Tab]
        var id: Int { leafId }
    }

    struct Tab: Decodable, Equatable, Identifiable, Sendable {
        let id: Int
        let kind: String
        let agentId: String?
        let path: String?
        /// A browser tab's daemon tab and its last address (PHBR-2). A browser tab that has
        /// not opened its page yet has neither.
        var browserTab: String? = nil
        var url: String? = nil
    }

    let id: String
    let focusedLeafId: Int
    let canSplit: Bool
    let panes: [Pane]

    var selection: Selection? {
        guard let focused = panes.first(where: { $0.leafId == focusedLeafId }),
              let active = focused.activeTabId,
              focused.tabs.contains(where: { $0.id == active })
        else { return nil }
        return Selection(leafId: focused.leafId, surfaceId: active)
    }

    func tab(at selection: Selection) -> Tab? {
        panes.first(where: { $0.leafId == selection.leafId })?
            .tabs.first(where: { $0.id == selection.surfaceId })
    }

    func location(ofAgent id: String) -> (pane: Pane, tab: Tab)? {
        for pane in panes {
            if let tab = pane.tabs.first(where: { $0.kind == "agent" && $0.agentId == id }) {
                return (pane, tab)
            }
        }
        return nil
    }
}

nonisolated struct AgentWorkspacePlacement: Codable, Equatable, Sendable {
    enum Action: String, Codable, Sendable { case tab, splitBelow }

    let workspaceId: String
    let anchorAgentId: String
    let leafId: Int
    let action: Action
}

nonisolated struct WorkspaceOperation: Codable, Sendable {
    /// The base could not be fetched and nothing was created (C6). `localTip` is what the
    /// explicit "Use local <base> at <sha>" retry would start from.
    struct FetchFailure: Codable, Equatable, Sendable { let base: String; let reason: String; let localTip: String? }
    struct Detail: Codable, Sendable {
        let agentId: String?; let worktreeId: String?; var projectIds: [String]?
        var fetchFailed: FetchFailure? = nil
    }
    let operationId: String
    let state: String
    let message: String?
    let detail: Detail?
}

nonisolated struct WorkspaceFormDraft: Codable, Equatable {
    var prompt = ""
    var name = ""
    var base = ""
    var agentType = ""
    var preset = ""
    var destination = "root"
    var worktree = ""
    var planMode = false
    var operationId: String?
    var state: String?
    var message: String?
    mutating func beginOperation() -> String? {
        guard operationId == nil else { return nil }
        let id = UUID().uuidString
        operationId = id; state = "pending"; message = nil
        return id
    }
    mutating func markUncertain(_ reason: String) { state = "uncertain"; message = reason }
}

nonisolated struct WorkspaceLocation: Equatable, Sendable {
    let host: String
    let machine: String
    let project: String
    let worktree: String?
    var storageKey: String { Self.key([host, machine, project, worktree ?? ""]) }
    static func key(_ components: [String]) -> String { (try? JSONEncoder().encode(components).base64EncodedString()) ?? "" }
    static func locate(_ scope: AgentScope, machines: [AgentMachine]) -> WorkspaceLocation? {
        guard let machine = machines.first(where: { $0.id == scope.machine }),
              let agent = machine.agents.first(where: { $0.id == scope.agent }),
              let project = machine.registeredProjects?.first(where: { $0.id == agent.projectRoot }) else { return nil }
        if let worktree = agent.worktreeId,
           machine.worktrees?.contains(where: { $0.id == worktree && $0.projectId == project.id }) != true { return nil }
        return WorkspaceLocation(host: scope.host, machine: scope.machine, project: project.id, worktree: agent.worktreeId)
    }
}

nonisolated struct WorkspaceAgentDestination: Codable, Equatable, Sendable {
    let host: String
    let machine: String
    let project: String
    let worktree: String?
    let agent: String

    var scope: AgentScope { AgentScope(host: host, machine: machine, agent: agent) }

    func matchingAgent(in machine: AgentMachine) -> ControlledAgent? {
        guard machine.id == self.machine else { return nil }
        return machine.agents.first { $0.id == agent && $0.projectRoot == project && $0.worktreeId == worktree }
    }

    func resolve(host: String, machines: [AgentMachine]) -> (AgentMachine, ControlledAgent)? {
        guard self.host == host,
              let machine = machines.first(where: { $0.id == self.machine }),
              machine.online, machine.complete, machine.metadataStatus == "complete",
              machine.registeredProjects?.contains(where: { $0.id == project && $0.available }) == true,
              worktree == nil || machine.worktrees?.contains(where: { $0.id == worktree && $0.projectId == project }) == true,
              let agent = matchingAgent(in: machine) else { return nil }
        return (machine, agent)
    }
}

nonisolated struct WorkspaceNavigationMemory: Equatable, Sendable {
    var projectAnchors: [String: String] = [:]
    var workspaceAnchors: [String: String] = [:]
    var collapsed: Set<String> = []
    mutating func locate(_ location: WorkspaceLocation, agent: String) {
        collapsed.remove(location.storageKey)
        let workspace = WorkspaceLocation(host: location.host, machine: location.machine, project: location.project, worktree: nil)
        workspaceAnchors[workspace.storageKey] = agent
    }
}

nonisolated struct MobileOverlayState: Equatable, Sendable {
    var navigator = false
    var history = false
    private(set) var dialogSelection: Int?
    mutating func openNavigator() { history = false; navigator = true }
    mutating func openHistory() { navigator = false; history = true }
    mutating func dialogArrived(selection: Int) { navigator = false; history = false; dialogSelection = selection }
    func shouldPresentDialog(selection: Int) -> Bool { dialogSelection == selection && !navigator && !history }
}

nonisolated extension AgentInventory {
    // Treat repeated registry rows as one scoped identity. Keeping the first
    // projection prevents later duplicates from changing associations.
    var normalized: AgentInventory {
        var seenMachines = Set<String>()
        return AgentInventory(machines: machines.compactMap { machine in
            guard seenMachines.insert(machine.id).inserted else { return nil }
            var seenAgents = Set<String>(), seenProjects = Set<String>(), seenWorktrees = Set<String>()
            return AgentMachine(
                id: machine.id, name: machine.name, online: machine.online,
                protocolVersion: machine.protocolVersion, screenMayBeInexact: machine.screenMayBeInexact,
                error: machine.error, complete: machine.complete,
                agents: machine.agents.filter { seenAgents.insert($0.id).inserted },
                registeredProjects: machine.registeredProjects?.filter { seenProjects.insert($0.id).inserted },
                worktrees: machine.worktrees?.filter { seenWorktrees.insert(WorkspaceLocation.key([$0.projectId, $0.id])).inserted },
                metadataStatus: machine.metadataStatus, metadataError: machine.metadataError,
                projectListAuthoritative: machine.projectListAuthoritative)
        })
    }
}

nonisolated struct AgentDestinationContext: Equatable, Sendable {
    let agentName: String
    let machineName: String
    let projectLabel: String
    let worktreeLabel: String
    let status: String

    static func resolve(scope: AgentScope, machines: [AgentMachine], connected: Bool) -> AgentDestinationContext {
        let machine = machines.first { $0.id == scope.machine }
        let agent = machine?.agents.first { $0.id == scope.agent }
        let project = machine?.registeredProjects?.first { $0.id == agent?.projectRoot }
        let worktree = machine?.worktrees?.first { $0.projectId == agent?.projectRoot && $0.id == agent?.worktreeId }
        let available = connected && machine?.online == true && machine?.metadataStatus != "error" && agent != nil
        let state = available
            ? [agent?.state, agent?.phase == "dialog" ? "Answer needed" : agent?.phase?.replacingOccurrences(of: "_", with: " ")].compactMap { $0 }.joined(separator: " · ")
            : (agent == nil ? "Unavailable" : "Unavailable · cached context")
        return AgentDestinationContext(
            agentName: agent.flatMap { $0.name.isEmpty ? nil : $0.name } ?? scope.agent,
            machineName: machine.flatMap { $0.name.isEmpty ? nil : $0.name } ?? scope.machine,
            projectLabel: project.map { $0.name.isEmpty ? $0.id : $0.name }
                ?? agent?.projectRoot.map { $0 + " · project metadata unavailable" } ?? "Project unavailable",
            worktreeLabel: worktree.map { $0.name + " · " + $0.branch }
                ?? agent?.worktreeId.map { $0 + " · worktree metadata unavailable" }
                ?? (project != nil && agent != nil ? "Project root" : "Location unavailable"),
            status: state)
    }
}





/// A projection of current producer facts, independent of process liveness.
nonisolated struct AgentSignalPresentation: Equatable, Sendable {
    let label: String
    let eventID: String?
    let needsAttention: Bool
    var detail = ""
    var accessibilityDescription: String { detail.isEmpty ? label : "\(label), \(detail)" }
    static let unknown = Self(label: "Unknown", eventID: nil, needsAttention: false)
}


/// Additive v1 wire facts. Strings deliberately preserve unknown future enum values.
nonisolated struct AgentSignalSnapshot: Codable, Equatable, Sendable {
    nonisolated struct Identity: Codable, Equatable, Sendable {
        let agent_id: String
        let worktree_id: String?
        let launch_id: String
        let generation: UInt64
        let native_session_id: String
    }
    nonisolated struct Actionability: Codable, Equatable, Sendable {
        let macos: Bool?
        let ios: Bool?
    }
    nonisolated struct Attention: Codable, Equatable, Sendable {
        let request_id: String
        let kind: String
        let event_id: String
        let turn_id: String?
        let confidence: String
        let actionability: Actionability?
    }
    nonisolated struct Outcome: Codable, Equatable, Sendable {
        let kind: String
        let event_id: String
        let turn_id: String?
        let confidence: String
    }
    nonisolated struct Observation: Codable, Equatable, Sendable {
        let state: String
        let last_received_at_ms: Int64?
        let expires_at_ms: Int64?
    }
    nonisolated struct Evidence: Codable, Equatable, Sendable {
        let tool: String
        let tool_version: String
        let adapter_version: String
        let confidence: String
        let event_id: String
    }
    let schema_version: UInt32
    let identity: Identity
    let activity: String
    let pending_attention: [Attention]
    let outcome: Outcome?
    let observation: Observation
    let evidence: Evidence?

    var qualificationKey: String? {
        guard let evidence else { return nil }
        // Tool releases change often; qualification follows the adapter, not the tool version.
        return (try? JSONEncoder().encode([evidence.tool, evidence.adapter_version]).base64EncodedString())
    }

    func presentation(agentID: String, sessionID: String? = nil, available: Bool = true, now: Date = Date()) -> AgentSignalPresentation {
        let milliseconds = now.timeIntervalSince1970 * 1000
        let launchIdle = identity.native_session_id.isEmpty && sessionID == nil
            && activity == "idle" && pending_attention.isEmpty && outcome == nil
            && evidence?.confidence == "authoritative"
        guard available, schema_version == 1, identity.agent_id == agentID,
            !identity.launch_id.isEmpty, !identity.native_session_id.isEmpty || launchIdle,
            sessionID == nil || sessionID == identity.native_session_id,
            observation.state == "current", let received = observation.last_received_at_ms,
            let expires = observation.expires_at_ms,
            milliseconds >= Double(received), milliseconds < Double(expires)
        else { return .unknown }
        let pending = pending_attention.filter { $0.confidence == "authoritative" && !$0.request_id.isEmpty && !$0.event_id.isEmpty }
        if let request = pending.first(where: { $0.kind == "permission" }) ?? pending.first(where: { $0.kind == "question" }) {
            return .init(label: request.kind == "permission" ? "Permission" : "Question", eventID: request.event_id, needsAttention: true, detail: "\(pending.count) pending requests: " + pending.map { "\($0.kind) \($0.request_id)" }.joined(separator: ", "))
        }
        if activity == "working" { return .init(label: "Working", eventID: nil, needsAttention: false) }
        if activity == "idle" && outcome == nil && evidence?.confidence == "authoritative" {
            return .init(label: "Idle", eventID: nil, needsAttention: false)
        }
        guard activity == "idle" || activity == "unknown", let outcome,
            outcome.confidence == "authoritative", !outcome.event_id.isEmpty else { return .unknown }
        switch outcome.kind {
        case "completed": return .init(label: "Finished", eventID: outcome.event_id, needsAttention: false)
        case "errored": return .init(label: "Error", eventID: outcome.event_id, needsAttention: true)
        case "interrupted": return .init(label: "Stopped", eventID: outcome.event_id, needsAttention: false)
        default: return .unknown
        }
    }
}

nonisolated extension ControlledAgent {
    enum CodingKeys: String, CodingKey {
        case id, name, agentType, state, projectRoot, worktreeId, screenAware, phase, idleSeconds, startedAt, signal, mode
    }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        agentType = try c.decode(String.self, forKey: .agentType)
        state = try c.decode(String.self, forKey: .state)
        projectRoot = try c.decodeIfPresent(String.self, forKey: .projectRoot)
        worktreeId = try c.decodeIfPresent(String.self, forKey: .worktreeId)
        screenAware = try c.decode(Bool.self, forKey: .screenAware)
        phase = try c.decodeIfPresent(String.self, forKey: .phase)
        idleSeconds = try c.decodeIfPresent(Double.self, forKey: .idleSeconds)
        startedAt = try c.decodeIfPresent(String.self, forKey: .startedAt)
        signal = try? c.decodeIfPresent(AgentSignalSnapshot.self, forKey: .signal)
        mode = try? c.decodeIfPresent(String.self, forKey: .mode)
    }
}

/// What the person types into the phone's address field, as the http or https URL the bridge
/// accepts: `localhost:3000` and `example.com/docs` get a scheme; anything else is refused.
nonisolated enum PhoneBrowserAddress {
    static func normalized(_ text: String) -> String? {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty, !trimmed.contains(" ") else { return nil }
        let lower = trimmed.lowercased()
        let candidate: String
        if lower.hasPrefix("http://") || lower.hasPrefix("https://") {
            candidate = trimmed
        } else if trimmed.contains("://") || lower.hasPrefix("javascript:") || lower.hasPrefix("file:") || lower.hasPrefix("data:") {
            return nil
        } else {
            let host = lower.split(separator: "/", maxSplits: 1).first.map(String.init) ?? lower
            let local = host.hasPrefix("localhost") || host.hasPrefix("127.") || host.hasPrefix("[::1]")
            candidate = (local ? "http://" : "https://") + trimmed
        }
        guard let url = URL(string: candidate), let host = url.host, !host.isEmpty,
              ["http", "https"].contains(url.scheme?.lowercased() ?? "") else { return nil }
        return candidate
    }

    /// The host and port shown under the title.
    static func host(of url: String) -> String {
        guard let parsed = URL(string: url), let host = parsed.host else { return url }
        return parsed.port.map { "\(host):\($0)" } ?? host
    }
}

/// Who drives a browser tab, in the phone's words (PHBR-7, PHBR-8).
nonisolated enum PhoneBrowserDriver {
    static func label(driver: String, mine: Bool) -> String {
        guard driver == "human" else { return "Agent is driving" }
        return mine ? "You are driving" : "A person is driving"
    }
    static let viewOnlyReason = "View only on this iPhone. Taking control needs Agents and terminals: Control."
    static let updateNeeded = "Update PurePoint on that computer to view its browser from iPhone."
}

/// Pasting into a page the phone drives: there is no edit menu on the canvas, so passwords
/// and codes copied from another app arrive through the driving bar's Paste button.
nonisolated enum PhoneBrowserPaste {
    /// The bridge's limit on one text input (UTF-8 bytes).
    static let maxBytes = 64 * 1024

    /// What to type for pasted text: the first string, without the line break a copied
    /// password or code often ends with (it could submit a form), or nil when there is
    /// nothing to type or it is over the bridge's limit.
    static func text(from strings: [String]) -> String? {
        guard var text = strings.first else { return nil }
        while let last = text.last, last.isNewline { text.removeLast() }
        guard !text.isEmpty, text.utf8.count <= maxBytes else { return nil }
        return text
    }

    static let tooLong = "That's too much text to paste into the page."
}

/// One `browser.*` event from the bridge, for the browser stream it names.
nonisolated struct PhoneBrowserEvent: Sendable {
    enum Kind: Sendable {
        case frame(seq: Int, data: String, width: Double, height: Double)
        case state(JSONValue)
        case error(code: String, message: String)
        case closed(reason: String)
    }
    let streamId: String
    let kind: Kind

    init?(_ envelope: WireEnvelope) {
        guard let streamId = envelope.streamId else { return nil }
        self.streamId = streamId
        switch envelope.type {
        case "browser.frame":
            guard let seq = envelope.seq, seq >= 0, let data = envelope.data?.text,
                  let width = envelope.width, let height = envelope.height,
                  width.isFinite, height.isFinite, width > 0, height > 0 else { return nil }
            kind = .frame(seq: seq, data: data, width: width, height: height)
        case "browser.state":
            guard let tab = envelope.tab else { return nil }
            kind = .state(tab)
        case "browser.error":
            kind = .error(code: envelope.code ?? "BROWSER_ERROR", message: envelope.message ?? "Browser error")
        case "browser.closed":
            kind = .closed(reason: envelope.reason ?? "Browser closed")
        default:
            return nil
        }
    }
}

/// A browser view's live stream, as the agent model routes events to it. The model holds it
/// weakly and tells it when the bridge connection changes.
@MainActor protocol PhoneBrowserStream: AnyObject {
    func receive(_ event: PhoneBrowserEvent)
    func transportChanged()
}

// MARK: - Projects by project ID (MESH-TREE.3)

// The iPhone groups checkouts the way the desktop does (macOS ProjectGroup.swift, MESH-PROJ.2): every
// checkout whose daemon reports the same project ID is one project, whichever computer it is on.
// Each checkout keeps its machine and project root as the address its actions use. A phone has
// no local checkout, so every badge names its computer (D-H12).

/// A checkout's git identity, relayed by the bridge in camelCase (plan §9 C1). Every field is
/// optional and read leniently: a field of the wrong type reads as absent.
nonisolated struct PhoneProjectIdentity: Codable, Equatable, Sendable {
    var projectId: String?
    var remoteKey: String?
    /// The repository name in its original case (C1 Rev 2.1.2). Older daemons send none.
    var repoName: String?
    var remoteUrl: String?
    var defaultBranch: String?
    /// Nil when HEAD is detached.
    var currentBranch: String?
    /// HEAD's full SHA.
    var head: String?
    /// Why the identity could not be read; the checkout stays available.
    var gitIdentityError: String?
    /// Ahead/behind against the branch's upstream (C16). Nil with no upstream, on a detached
    /// or unborn HEAD, and from a daemon or bridge that predates it.
    var upstream: PhoneUpstreamStatus?

    init(projectId: String? = nil, remoteKey: String? = nil, repoName: String? = nil, remoteUrl: String? = nil,
         defaultBranch: String? = nil, currentBranch: String? = nil, head: String? = nil, gitIdentityError: String? = nil,
         upstream: PhoneUpstreamStatus? = nil) {
        self.projectId = projectId; self.remoteKey = remoteKey; self.repoName = repoName; self.remoteUrl = remoteUrl
        self.defaultBranch = defaultBranch; self.currentBranch = currentBranch; self.head = head
        self.gitIdentityError = gitIdentityError; self.upstream = upstream
    }

    enum CodingKeys: String, CodingKey {
        case projectId, remoteKey, repoName, remoteUrl, defaultBranch, currentBranch, head, gitIdentityError, upstream
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func field(_ key: CodingKeys) -> String? { (try? c.decodeIfPresent(String.self, forKey: key)) ?? nil }
        self.init(projectId: field(.projectId), remoteKey: field(.remoteKey), repoName: field(.repoName), remoteUrl: field(.remoteUrl),
                  defaultBranch: field(.defaultBranch), currentBranch: field(.currentBranch), head: field(.head),
                  gitIdentityError: field(.gitIdentityError),
                  upstream: (try? c.decodeIfPresent(PhoneUpstreamStatus.self, forKey: .upstream)) ?? nil)
    }

    /// `next` for one checkout, or the identity known before it when `next` names no project ID
    /// (a failed read, or an entry with no identity fields): the checkout stays in its project,
    /// carrying the new reason (nil when there is none). Only removing the checkout forgets it
    /// (the previous project list no longer holds it). The desktops apply the same rule
    /// (docs/reference/fixtures/project-grouping, MESH-ISSUE.17).
    static func merged(_ next: Self?, previous: Self?) -> Self? {
        guard (next?.projectId ?? "").isEmpty, var kept = previous, !(kept.projectId ?? "").isEmpty else { return next }
        kept.gitIdentityError = next?.gitIdentityError
        // The kept counts may be stale (the read that failed would have refreshed them): no ↑n ↓m.
        kept.upstream = nil
        return kept
    }

    /// The project's title: the repository name in its original case (C1 Rev 2.1.2), else the
    /// remote key's last path component, which some hosts lowercase (D-H15).
    var repositoryName: String? {
        if let repoName, !repoName.isEmpty { return repoName }
        guard let remoteKey, let name = remoteKey.split(separator: "/").last, !name.isEmpty else { return nil }
        return String(name)
    }

    /// What a checkout row is titled: its branch, or the short head when detached.
    var branchTitle: String? {
        if let currentBranch, !currentBranch.isEmpty { return currentBranch }
        if let head, !head.isEmpty { return "detached at " + String(head.prefix(7)) }
        return nil
    }
}

/// A checkout's branch against its upstream (C16), computed by its daemon from local refs only.
nonisolated struct PhoneUpstreamStatus: Codable, Equatable, Sendable {
    /// e.g. `origin/main`.
    let upstreamRef: String
    let ahead: Int
    let behind: Int
    /// When the computer last fetched (FETCH_HEAD's mtime): how fresh `behind` is. Nil if never.
    var fetchedAtMs: Double? = nil
    /// The configured upstream no longer exists (MESH-ISSUE.26): the counts are 0 and mean nothing.
    var gone = false

    var isUpToDate: Bool { ahead == 0 && behind == 0 }
    var fetchedAt: Date? { fetchedAtMs.map { Date(timeIntervalSince1970: $0 / 1000) } }

    enum CodingKeys: String, CodingKey { case upstreamRef, ahead, behind, fetchedAtMs, gone }

    init(upstreamRef: String, ahead: Int, behind: Int, fetchedAtMs: Double? = nil, gone: Bool = false) {
        self.upstreamRef = upstreamRef
        self.ahead = ahead
        self.behind = behind
        self.fetchedAtMs = fetchedAtMs
        self.gone = gone
    }

    /// As the desktops decode it (C16 Rev 2.3.1, docs/reference/fixtures/project-grouping): an
    /// empty ref or a missing, negative or out-of-range count is no upstream at all (the
    /// identity keeps the rest); a bad `fetchedAtMs` reads as never fetched; anything but `true`
    /// in `gone` as not gone.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let ref = try c.decode(String.self, forKey: .upstreamRef)
        let ahead = try c.decode(Int.self, forKey: .ahead), behind = try c.decode(Int.self, forKey: .behind)
        let counts = 0...Int(UInt32.max)
        guard !ref.isEmpty, counts.contains(ahead), counts.contains(behind) else {
            throw DecodingError.dataCorruptedError(forKey: .upstreamRef, in: c, debugDescription: "invalid upstream")
        }
        let fetched = (try? c.decodeIfPresent(Double.self, forKey: .fetchedAtMs)) ?? nil
        let gone = ((try? c.decodeIfPresent(Bool.self, forKey: .gone)) ?? nil) ?? false
        self.init(upstreamRef: ref, ahead: ahead, behind: behind, fetchedAtMs: fetched.flatMap { $0 >= 0 ? $0 : nil }, gone: gone)
    }

    /// The row's note, as the desktop words it (CheckoutDivergence.note): "upstream gone" when the
    /// upstream no longer exists; else `↑n ↓m` when either count is non-zero; "Up to date" only
    /// when `showsUpToDate`.
    func note(showsUpToDate: Bool) -> String? {
        if gone { return "upstream gone" }
        if !isUpToDate { return "↑\(ahead) ↓\(behind)" }
        return showsUpToDate ? "Up to date" : nil
    }

    /// The accessibility phrase, as the desktop's tooltip words it (CheckoutDivergence.summary).
    func summary(formatDate: (Date) -> String = { $0.formatted(date: .abbreviated, time: .shortened) }) -> String {
        let state = gone ? "Upstream \(upstreamRef) is gone"
            : isUpToDate ? "Up to date with \(upstreamRef)" : "\(ahead) ahead, \(behind) behind \(upstreamRef)"
        return state + ", " + (fetchedAt.map { "as of " + formatDate($0) } ?? "not fetched yet")
    }
}

/// Where a checkout lives. On a phone every location is a named computer (D-H12).
nonisolated struct PhoneCheckoutLocation: Hashable, Sendable {
    enum Health: Hashable, Sendable {
        case online
        /// Not reachable now: its last-known checkouts stay, greyed, with the reason (D-H23).
        case offline(String)
    }

    let machineId: String
    let name: String
    var health: Health = .online

    /// The badge on every checkout row: the computer's name, never "Local" (D-H12).
    var badge: String { name }
    var isReachable: Bool { health == .online }
    var unreachableReason: String? {
        if case .offline(let reason) = health { return reason }
        return nil
    }

    /// A machine's checkouts as the phone sees it now: reachable only while the bridge is
    /// connected and the machine answered with usable metadata.
    static func machine(_ machine: AgentMachine, connected: Bool) -> Self {
        let health: Health
        if !connected { health = .offline("Bridge disconnected") }
        else if !machine.online { health = .offline(machine.error ?? "\(machine.name) is offline") }
        else if machine.metadataStatus == "error" { health = .offline(machine.metadataError ?? "Inventory unavailable") }
        else { health = .online }
        return Self(machineId: machine.id, name: machine.name, health: health)
    }

    /// By computer name, then by machine ID (D-H19, with no Local on a phone).
    static func precedes(_ a: Self, _ b: Self) -> Bool {
        let order = a.name.localizedStandardCompare(b.name)
        return order != .orderedSame ? order == .orderedAscending : a.machineId < b.machineId
    }
}

/// One checkout of a project: a registered root on one computer.
nonisolated struct PhoneProjectCheckout: Identifiable {
    let machine: AgentMachine
    let project: WorkspaceProject
    let location: PhoneCheckoutLocation
    var id: String { WorkspaceLocation.key([machine.id, project.id]) }
    /// The main checkout's row title: its branch, else (an older daemon) the project's name.
    var title: String { project.identity?.branchTitle ?? project.name }
    var isReachable: Bool { location.isReachable && project.available }
    /// The checkout's worktrees, as the machine reports them.
    var worktrees: [WorkspaceWorktree] { (machine.worktrees ?? []).filter { $0.projectId == project.id } }
}

/// One project: every checkout reporting the same project ID, or the one checkout its
/// (machine, root) key names when its daemon reports no identity.
nonisolated struct PhoneProjectGroup: Identifiable {
    let id: String
    let name: String
    let remoteKey: String?
    /// By computer name.
    let checkouts: [PhoneProjectCheckout]

    /// The checkout that acts for the project row: the first reachable one.
    var primary: PhoneProjectCheckout? { checkouts.first { $0.isReachable } ?? checkouts.first }

    /// The branches checked out at two or more of this project's checkouts: their rows always
    /// show their upstream state (C16). A detached HEAD never counts. Mirrors the desktop's
    /// CheckoutDivergence.sharedBranches.
    var sharedBranches: Set<String> {
        var seen: Set<String> = [], shared: Set<String> = []
        for case let branch? in checkouts.map({ $0.project.identity?.currentBranch }) where !branch.isEmpty {
            if !seen.insert(branch).inserted { shared.insert(branch) }
        }
        return shared
    }

    /// What a checkout row shows of its upstream (C16), or nil: its daemon reports no upstream,
    /// or it is up to date and its branch is checked out nowhere else in the project.
    func upstreamNote(for checkout: PhoneProjectCheckout) -> (note: String, status: PhoneUpstreamStatus)? {
        guard let upstream = checkout.project.identity?.upstream else { return nil }
        let shared = checkout.project.identity?.currentBranch.map { sharedBranches.contains($0) } ?? false
        return upstream.note(showsUpToDate: shared).map { ($0, upstream) }
    }

    var isLocalOnly: Bool { remoteKey == nil && id.hasPrefix(PhoneProjectGrouping.localOnlyPrefix) }
}

nonisolated enum PhoneProjectGrouping {
    static let localOnlyPrefix = "l-"

    /// The key a checkout groups by: its project ID, else its (machine, root) key, which is
    /// how a daemon below protocol 23 is grouped (one project per root, as before).
    static func groupKey(identity: PhoneProjectIdentity?, machine: String, root: String) -> String {
        if let id = identity?.projectId, !id.isEmpty { return id }
        return WorkspaceLocation.key([machine, root])
    }

    /// Every machine's registered projects grouped by project ID. Groups are in the order their
    /// first checkout appears, reading computers by name and each computer's projects in its
    /// saved order; checkouts within a group are by computer name. Home is not a project.
    static func groups(_ machines: [AgentMachine], connected: Bool) -> [PhoneProjectGroup] {
        let ordered = machines.enumerated().sorted { a, b in
            let order = a.element.name.localizedStandardCompare(b.element.name)
            return order != .orderedSame ? order == .orderedAscending : a.offset < b.offset
        }.map(\.element)
        var keys: [String] = []
        var byKey: [String: [PhoneProjectCheckout]] = [:]
        for machine in ordered {
            let location = PhoneCheckoutLocation.machine(machine, connected: connected)
            for project in machine.registeredProjects ?? [] where project.id != machine.machineHome?.id {
                let key = groupKey(identity: project.identity, machine: machine.id, root: project.id)
                if byKey[key] == nil { keys.append(key) }
                byKey[key, default: []].append(PhoneProjectCheckout(machine: machine, project: project, location: location))
            }
        }
        return keys.map { key in
            let members = byKey[key, default: []].enumerated().sorted { a, b in
                if a.element.location.machineId != b.element.location.machineId {
                    return PhoneCheckoutLocation.precedes(a.element.location, b.element.location)
                }
                return a.offset < b.offset
            }.map(\.element)
            // Any checkout reporting the original-case name titles the project (C1 Rev 2.1.2).
            let identities = members.compactMap(\.project.identity)
            let identity = identities.first { $0.remoteKey != nil && $0.repoName?.isEmpty == false }
                ?? identities.first { $0.remoteKey != nil }
            return PhoneProjectGroup(id: key, name: identity?.repositoryName ?? members.first?.project.name ?? key,
                                remoteKey: identity?.remoteKey, checkouts: members)
        }
    }

    /// Computers for the Computers section (Home agents, connection state), by name.
    static func computers(_ machines: [AgentMachine]) -> [AgentMachine] {
        machines.enumerated().sorted { a, b in
            let order = a.element.name.localizedStandardCompare(b.element.name)
            return order != .orderedSame ? order == .orderedAscending : a.offset < b.offset
        }.map(\.element)
    }
}

// MARK: - New worktree location (MESH-PROJ.5)

/// Where a new worktree runs: one of the computers that has a checkout of the project. The
/// last choice is remembered per project ID on this phone (`lastLocation.<project_id>`, C6)
/// until the hub keeps it (MESH-PROJ.6); with no history it is the first reachable checkout,
/// since a phone has no Local (D-H13, D-H12).
nonisolated enum PhoneWorktreeLocations {
    /// Fetch-first worktree creation needs protocol 24 (C6, C7).
    static let fetchFirstProtocol = 24

    static func storageKey(projectId: String) -> String { "lastLocation." + projectId }

    /// The checkouts the picker lists, by computer name; unreachable ones are shown, not chosen.
    static func choices(_ group: PhoneProjectGroup) -> [PhoneProjectCheckout] { group.checkouts }

    /// The remembered computer when it still has a reachable checkout, else the first reachable.
    static func defaultChoice(_ group: PhoneProjectGroup, remembered: String?) -> PhoneProjectCheckout? {
        let reachable = group.checkouts.filter(\.isReachable)
        return reachable.first { $0.machine.id == remembered } ?? reachable.first
    }

    static func remembered(_ group: PhoneProjectGroup, defaults: UserDefaults) -> String? {
        defaults.string(forKey: storageKey(projectId: group.id))
    }

    static func remember(_ checkout: PhoneProjectCheckout, in group: PhoneProjectGroup, defaults: UserDefaults) {
        defaults.set(checkout.machine.id, forKey: storageKey(projectId: group.id))
    }

    /// Whether to ask that computer's daemon to fetch the base from the remote first: only for a
    /// checkout with a remote, on a daemon that can (otherwise the sheet says the base is local).
    static func fetchesBase(_ checkout: PhoneProjectCheckout) -> Bool {
        checkout.project.identity?.remoteKey != nil && (checkout.machine.protocolVersion ?? 0) >= fetchFirstProtocol
    }

    /// The group a checkout row or target belongs to.
    static func group(machine: String, project: String, in groups: [PhoneProjectGroup]) -> PhoneProjectGroup? {
        groups.first { $0.checkouts.contains { $0.machine.id == machine && $0.project.id == project } }
    }

    /// "Use local main at 0123456": the explicit choice offered when the fetch failed.
    static func useLocalTitle(_ failure: WorkspaceOperation.FetchFailure) -> String? {
        guard let tip = failure.localTip, !tip.isEmpty else { return nil }
        return "Use local \(failure.base) at \(tip.prefix(7))"
    }
}
