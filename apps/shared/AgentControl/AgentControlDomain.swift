import Foundation

nonisolated enum AgentTerminalPermission: String, Decodable, Sendable {
    case off, view, control
}

nonisolated extension DeviceGrants {
    static let denied = DeviceGrants(
        terminals: .off, machineTerminals: .off, workspaceManagement: false, machineHome: false, push: false)

    /// The most this device may do with agents on that machine: in some project, or on all of it.
    /// The machine still authorizes every request.
    var permission: AgentTerminalPermission {
        let access = [terminals, machineTerminals]
        return access.contains(.control) ? .control : access.contains(.view) ? .view : .off
    }
}

nonisolated struct AgentInventory: Codable, Sendable {
    let machines: [AgentMachine]
}

nonisolated struct AgentMachine: Codable, Identifiable, Sendable {
    let id: String
    var name: String
    var online: Bool
    var protocolVersion: Int?
    var error: String?
    var complete: Bool
    var agents: [ControlledAgent]

    var registeredProjects: [WorkspaceProject]?
    var machineHome: WorkspaceProject? = nil
    var worktrees: [WorkspaceWorktree]?
    var metadataStatus: String?
    var metadataError: String?
    var projectListAuthoritative: Bool? = nil
    /// The projects whose worktrees this answer has, all of them: one missing here is gone.
    var worktreesRead: Set<String>? = nil
    /// What this device may do there, as that machine last said. Never cached.
    var grants: DeviceGrants? = nil
    /// Not answered yet: whether it is on isn't known. Never cached.
    var pending = false

    enum CodingKeys: String, CodingKey {
        case id, name, online, protocolVersion, error, complete, agents, worktrees, metadataStatus, metadataError, projectListAuthoritative, worktreesRead, machineHome
        case registeredProjects = "projects"
    }

    /// What was last known of a machine that can't be read now.
    func stale(error: String, status: String, metadataError: String) -> Self {
        var machine = self
        (machine.online, machine.pending, machine.complete, machine.error) = (false, false, false, error)
        (machine.metadataStatus, machine.metadataError) = (status, metadataError)
        return machine
    }

    /// The same machine before it has answered over a new session.
    func awaitingAnswer() -> Self {
        var machine = self
        (machine.online, machine.pending) = (false, true)
        return machine
    }

    /// A machine nothing is known of but its name.
    static func unread(id: String, name: String) -> Self {
        AgentMachine(
            id: id, name: name, online: false, protocolVersion: nil, error: nil, complete: false, agents: [], registeredProjects: nil,
            worktrees: nil, metadataStatus: nil, metadataError: nil, pending: true)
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
    /// `chat` for a chat agent, which opens as a conversation; terminals otherwise.
    var mode: String? = nil
    /// The folder it works in: its worktree's, or the project's.
    var cwd: String? = nil
    /// How its process ended, once it has: 0 is done, another code failed, none broken.
    var exitCode: Int? = nil
    /// How many of its triggers are on and paused; nil when it can't have any.
    var triggers: TriggerSummary? = nil
    /// Its role, when that keeps anything from it.
    var role: String? = nil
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
        case (true, "broken", _, _): label = exitCode == 0 ? "Done" : "Error"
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
/// control characters.
nonisolated enum AgentEditKey: String, CaseIterable, Identifiable, Sendable {
    case backspace = "Backspace", clearLine = "Clear line"
    var id: String { rawValue }
    var bytes: [UInt8] {
        switch self {
        case .backspace: return [127]
        case .clearLine: return [21]  // Ctrl-U: delete to the start of the line
        }
    }
}

/// A photo or file sent to the agent's machine (`AttachFile`), which the agent
/// then reads by the path the phone puts in its draft, as Claude Code and Codex take images.
nonisolated struct AgentAttachment: Sendable {
    /// Keeps a single attachment reasonable over a phone connection.
    static let maxBytes = 20 * 1024 * 1024
    /// The longest name sent, in UTF-8 bytes.
    static let maxNameBytes = 200
    /// Longest extension kept whole when a name is cut short.
    private static let maxExtensionBytes = 16
    let name: String
    let data: Data

    /// `name` cut to at most `maxBytes` UTF-8 bytes between whole characters, keeping a short
    /// extension, so a long name in a multibyte script still names a file.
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

    /// Sends the file to `client`'s machine, answered with where it is there.
    func upload(to client: DaemonClient, onReceive: (@Sendable () -> Void)? = nil) async throws -> String {
        switch try await client.upload(data, name: Self.fittedName(name), onReceive: onReceive) {
        case let .attachFileResult(_, path?): return path
        case let .error(code, message, _): throw AgentControlFailure(message: message, code: code)
        default: throw AgentControlFailure(message: "The agent's machine did not accept \(name).")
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
    /// The daemon's code, when it answered with an error.
    var code: String? = nil
    var errorDescription: String? { message }
    /// The machine no longer has that browser tab: its browser stopped, or the tab was closed.
    var isMissingBrowserTab: Bool { code.map(Self.missingBrowserTab.contains) ?? false }
    static let missingBrowserTab: Set<String> = ["BROWSER_TAB_NOT_FOUND", "BROWSER_NO_TAB"]
}

nonisolated enum AgentTerminalUpdate: Sendable {
    case output(Data)
    case size(Int, Int)
    var text: String? { if case .output(let data) = self { return String(decoding: data, as: UTF8.self) }; return nil }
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
            kept.identity = ProjectIdentity.merged(project.identity, keeping: before)
            return kept
        }
    }
}

nonisolated struct WorkspaceProject: Codable, Identifiable, Sendable {
    let id: String
    let name: String
    let available: Bool
    let error: String?
    /// The machine's saved workspaces in sidebar order. Nil when the layout couldn't be
    /// read: the sidebar then lists agents.
    var workspaces: [SavedWorkspace]? = nil
    /// The checkout's git identity (MESH-PROJ.1). A folder that isn't a repository
    /// has none, and the checkout then groups by its machine and root.
    var identity: ProjectIdentity? = nil
}

/// One saved workspace, summarized: each pane's tabs in order, as an agent
/// ID, `nil` for an empty tab, or `""` for any other tab (a file, a browser, a simulator).
nonisolated struct SavedWorkspace: Codable, Equatable, Sendable {
    let id: String
    let worktreeId: String?
    let panes: [[String?]]
    /// The daemon browser tabs its browser tabs show (PHBR-12). One may have closed since: opening
    /// it brings its page back.
    var browserTabs: [String]? = nil
    /// The simulators its simulator tabs show.
    var simulators: [String]? = nil
}

/// One sidebar row, as the desktop draws it: a workspace named after its first agent, with
/// the pane and tab counts when it holds more than one.
nonisolated struct WorkspaceSidebarRow: Identifiable {
    let id: String
    /// The workspace's live agents in tab order; the first names the row and opens on tap.
    /// Empty for a workspace holding only browsers and simulators, which opens those instead.
    let agents: [ControlledAgent]
    let panes: Int
    let tabs: Int
    var browserTabs: [String] = []
    var simulators: [String] = []
    var isViewerOnly: Bool { agents.isEmpty }
    /// What a row without an agent is called.
    var viewerTitle: String { browserTabs.isEmpty ? "Simulator" : "Browser" }
    var primary: ControlledAgent { agents[0] }
    /// The agent whose status the row shows: one asking for attention, else the first.
    func statusAgent(available: Bool, now: Date = .now) -> ControlledAgent {
        agents.first { ["Permission", "Question", "Error"].contains($0.sidebarStatus(available: available, now: now).label) }
            ?? primary
    }

    /// Rows for one project's agents, keyed by worktree (`nil` for the project root). Saved
    /// workspaces come first in their saved order, dropping tabs whose agent is gone (as the
    /// desktop does); agents no workspace holds follow as rows of their own. A browser or simulator saved in a
    /// worktree not in `worktrees` was left behind by its removal and has no row.
    static func rows(saved: [SavedWorkspace]?, agents: [ControlledAgent], worktrees: Set<String>) -> [String?: [Self]] {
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
                // No live agent: still a row when it shows a browser or simulator the phone can open.
                let browsers = workspace.browserTabs ?? [], simulators = workspace.simulators ?? []
                if !browsers.isEmpty || !simulators.isEmpty,
                   workspace.worktreeId.map(worktrees.contains) ?? true {
                    rows[workspace.worktreeId, default: []].append(
                        Self(id: workspace.id, agents: [], panes: panes.count, tabs: tabCount, browserTabs: browsers, simulators: simulators))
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
    struct Preset: Decodable, Identifiable, Sendable { let id: String; let name: String; let agentType: String; let prompt: String; var role: String? = nil }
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
        /// A simulator tab's simulator and its name; neither while one is still being chosen.
        var simId: String? = nil
        var simName: String? = nil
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

/// A workspace's browser tab, by what stays the same when its page opens again in another of the
/// daemon's tabs.
nonisolated struct BrowserPlace: Hashable, Sendable {
    let machine: String
    let project: String
    let workspace: String
    /// The workspace tab's own ID.
    let surface: Int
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
        /// The daemon's conversion report.
        var migration: WorktreeMigration? = nil
    }
    /// One project's worktree manifest conversion (`pu migrate-worktrees`), previewed or applied.
    /// `recoveryNeeded`: applied, and agents skipped startup recovery while it needed converting.
    struct WorktreeMigration: Codable, Equatable, Sendable {
        struct Worktree: Codable, Equatable, Sendable { let worktreeId: String; let branch: String }
        let applied: Bool
        let alreadyMigrated: Bool
        let backup: String?
        let worktrees: [Worktree]
        let recoveryNeeded: Bool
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
            var machine = machine
            machine.agents = machine.agents.filter { seenAgents.insert($0.id).inserted }
            machine.registeredProjects = machine.registeredProjects?.filter { seenProjects.insert($0.id).inserted }
            machine.worktrees = machine.worktrees?.filter { seenWorktrees.insert(WorkspaceLocation.key([$0.projectId, $0.id])).inserted }
            return machine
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

// AgentSignalPresentation and AgentSignalSnapshot are the desktop's (purepoint-macos/Models/AgentSignalSnapshot.swift).

nonisolated extension ControlledAgent {
    enum CodingKeys: String, CodingKey {
        case id, name, agentType, state, projectRoot, worktreeId, screenAware, phase, idleSeconds, startedAt, signal, mode, cwd, triggers
        case exitCode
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
        cwd = try? c.decodeIfPresent(String.self, forKey: .cwd)
        exitCode = try? c.decodeIfPresent(Int.self, forKey: .exitCode)
        triggers = try? c.decodeIfPresent(TriggerSummary.self, forKey: .triggers)
    }
}

/// What the person types into the phone's address field, as the http or https URL a page
/// opens: `localhost:3000` and `example.com/docs` get a scheme; anything else is refused.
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
}

/// Pasting into a page the phone drives: there is no edit menu on the canvas, so passwords
/// and codes copied from another app arrive through the driving bar's Paste button.
nonisolated enum PhoneBrowserPaste {
    /// The limit on one text input (UTF-8 bytes).
    static let maxBytes = 64 * 1024

    /// What to type for pasted text: the first string, without the line break a copied
    /// password or code often ends with (it could submit a form), or nil when there is
    /// nothing to type or it is over the limit.
    static func text(from strings: [String]) -> String? {
        guard var text = strings.first else { return nil }
        while let last = text.last, last.isNewline { text.removeLast() }
        guard !text.isEmpty, text.utf8.count <= maxBytes else { return nil }
        return text
    }

    static let tooLong = "That's too much text to paste into the page."
}

// MARK: - Projects by project ID (MESH-TREE.3)

// The iPhone groups checkouts the way the desktop does (macOS ProjectGroup.swift, MESH-PROJ.2): every
// checkout whose daemon reports the same project ID is one project, whichever computer it is on.
// Each checkout keeps its machine and project root as the address its actions use. A phone has
// no local checkout, so every badge names its computer (D-H12).

/// Where a checkout lives. On a phone every location is a named computer (D-H12).
nonisolated struct PhoneCheckoutLocation: Hashable, Sendable {
    enum Health: Hashable, Sendable {
        case online
        /// It hasn't answered yet.
        case connecting
        /// Not reachable now: its last-known checkouts stay, greyed, with the reason (D-H23).
        case offline(String)
    }

    let machineId: String
    let name: String
    var health: Health = .online
    /// The computer's color: its name's place among every computer's, case ignored, as the
    /// desktops color it (`hues(names:)`).
    var hue = 0

    var isReachable: Bool { health == .online }
    var unreachableReason: String? {
        if case .offline(let reason) = health { return reason }
        return nil
    }

    /// A machine's checkouts as the phone sees it now: reachable only while this device is
    /// connected and the machine answered with usable metadata, and connecting until it answers.
    static func machine(_ machine: AgentMachine, connected: Bool) -> Self {
        let health: Health
        if machine.pending { health = .connecting }
        else if !connected { health = .offline("Not connected") }
        else if !machine.online { health = .offline(machine.error ?? "\(machine.name) is offline") }
        else if machine.metadataStatus == "error" { health = .offline(machine.metadataError ?? "Inventory unavailable") }
        else { health = .online }
        return Self(machineId: machine.id, name: machine.name, health: health)
    }

    /// Each computer's hue by its lowercased name: its place among the names, case ignored.
    static func hues(names: [String]) -> [String: Int] {
        let sorted = Set(names.map { $0.lowercased() }).sorted()
        return Dictionary(uniqueKeysWithValues: sorted.enumerated().map { ($1, $0) })
    }

    /// The location of `machine`, in its color among `machines`.
    static func machine(_ machine: AgentMachine, among machines: [AgentMachine], connected: Bool) -> Self {
        var location = Self.machine(machine, connected: connected)
        location.hue = hues(names: machines.map(\.name))[machine.name.lowercased()] ?? 0
        return location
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

    var isLocalOnly: Bool { remoteKey == nil && id.hasPrefix(PhoneProjectGrouping.localOnlyPrefix) }
}

/// A computer's row above the projects (MESH-FOUNDATION): its name, in its color, holding the
/// sessions running at its root (its Home). Its + starts one there.
nonisolated struct PhoneComputer: Identifiable {
    let machine: AgentMachine
    let location: PhoneCheckoutLocation
    /// The sessions running at its root.
    let sessions: [ControlledAgent]
    var id: String { machine.id }
    /// Whether a session can be started at its root now.
    var canStart: Bool { location.isReachable && machine.machineHome?.available == true }

    /// Every computer, by name.
    static func all(_ machines: [AgentMachine], connected: Bool) -> [PhoneComputer] {
        machines.map { machine in
            PhoneComputer(
                machine: machine,
                location: .machine(machine, among: machines, connected: connected),
                sessions: machine.agents.filter { $0.projectRoot != nil && $0.projectRoot == machine.machineHome?.id })
        }.sorted { PhoneCheckoutLocation.precedes($0.location, $1.location) }
    }
}

nonisolated enum PhoneProjectGrouping {
    static let localOnlyPrefix = "l-"

    /// The key a checkout groups by: its project ID, else its (machine, root) key, which is
    /// how a daemon below protocol 23 is grouped (one project per root, as before).
    static func groupKey(identity: ProjectIdentity?, machine: String, root: String) -> String {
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
            let location = PhoneCheckoutLocation.machine(machine, among: machines, connected: connected)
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

    /// What to say when there are no groups: that there are none only once every machine's list was
    /// read, else which lists weren't. Nil when the machines' own rows already say they are offline.
    static func emptyNote(_ machines: [AgentMachine], connected: Bool) -> String? {
        let reachable = machines.filter { PhoneCheckoutLocation.machine($0, connected: connected).isReachable }
        let unread = reachable.filter {
            $0.grants?.permission == .off || !($0.projectListAuthoritative ?? ($0.metadataStatus == "complete"))
        }
        if !unread.isEmpty {
            let names = unread.map(\.name).sorted { $0.localizedStandardCompare($1) == .orderedAscending }
            return "Couldn't read the projects on \(names.formatted(.list(type: .and)))."
        }
        return connected && reachable.count == machines.count ? "No projects yet." : nil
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
