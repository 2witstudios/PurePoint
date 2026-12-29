import Foundation

// ProjectState gates snapshot updates on equality. Compare every stored property so
// metadata changes (including nested agent renames) reach the sidebar.
nonisolated struct WorktreeModel: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let path: String
    let branch: String
    let status: String
    var agents: [AgentModel]
    var baseBranch: String? = nil
    var parentWorktreeId: String? = nil
}

// Synthesized equality includes the name even when the agent's status is unchanged.
nonisolated struct AgentModel: Identifiable, Equatable, Sendable {
    let id: String
    let name: String
    let agentType: String
    let status: AgentStatus
    let prompt: String
    let startedAt: String
    let sessionId: String?
    let suspended: Bool
    let command: String?
    var signal: AgentSignalSnapshot? = nil
    /// The tab this agent was spawned for, if any.
    var placement: SpawnPlacement? = nil
    /// The daemon drives this agent over a structured protocol: it has a
    /// conversation to render and no terminal to attach.
    var isChat = false
    /// How its process ended, once it has: 0 is done, another code failed,
    /// none broken. The daemon reports all three as `broken`.
    var exitCode: Int? = nil

    /// Its process ended with exit code 0: done, not broken.
    var isDone: Bool { !status.isAlive && exitCode == 0 }

    /// How many of its triggers are on and paused; nil when it can't have any.
    var triggers: TriggerSummary? = nil

    /// Its role, when that keeps anything from it.
    var role: String? = nil

    var displayName: String {
        name.isEmpty ? id : name
    }

    /// What its pane says and offers in a machine's Home where it has no terminal, because it
    /// ended or was paused as PurePoint quit. In a project the next start resumes it, in Home
    /// nothing else does.
    func reopening(inHome: Bool) -> (state: String, button: String)? {
        guard inHome, !isChat else { return nil }
        if agentType == "terminal" {
            return suspended || !status.isAlive ? ("Terminal ended", "Reopen Terminal") : nil
        }
        return suspended ? ("\(displayName) is paused", "Resume") : nil
    }

    func signalPresentation(available: Bool = true, now: Date = Date()) -> AgentSignalPresentation {
        guard available else { return .unknown }
        if suspended { return .init(label: "Suspended", eventID: nil, needsAttention: false) }
        return signal?.presentation(agentID: id, sessionID: sessionId, available: status.isAlive, now: now) ?? .unknown
    }

    init(
        id: String, name: String, agentType: String, status: AgentStatus, prompt: String, startedAt: String,
        sessionId: String? = nil, suspended: Bool = false, command: String? = nil, signal: AgentSignalSnapshot? = nil,
        placement: SpawnPlacement? = nil
    ) {
        self.id = id
        self.name = name
        self.agentType = agentType
        self.status = status
        self.prompt = prompt
        self.startedAt = startedAt
        self.sessionId = sessionId
        self.suspended = suspended
        self.command = command
        self.signal = signal
        self.placement = placement
    }

    /// Without its prompt, which nothing shows: the status stream leaves it out and a status report
    /// doesn't, and the two must read as the same agent.
    init(from entry: AgentEntry) {
        self.init(
            id: entry.id,
            name: entry.name,
            agentType: entry.agentType,
            status: entry.status,
            prompt: "",
            startedAt: entry.startedAt,
            sessionId: entry.sessionId,
            suspended: entry.suspended ?? false,
            command: entry.command,
            placement: entry.placement
        )
        signal = entry.signal
        isChat = entry.mode == "chat"
        exitCode = entry.exitCode
        triggers = entry.triggerSummary
        role = entry.role
    }

    /// An agent in the project's own folder; without its prompt too.
    init(from report: AgentStatusReport) {
        self.init(
            id: report.id,
            name: report.name,
            agentType: report.agentType,
            status: AgentStatus(rawValue: report.status) ?? .lost,
            prompt: "",
            startedAt: report.startedAt ?? "",
            sessionId: report.sessionId,
            suspended: report.suspended,
            signal: report.signal.flatMap { $0.identity.worktree_id == nil ? $0 : nil },
            placement: report.placement
        )
        isChat = report.mode == "chat"
        triggers = report.triggers
        exitCode = report.exitCode
        role = report.role
    }
}
