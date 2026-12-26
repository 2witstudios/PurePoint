import Foundation

nonisolated struct ManifestModel: Codable, Sendable {
    let version: Int
    let projectRoot: String
    let worktrees: [String: WorktreeEntry]
    let agents: [String: AgentEntry]
    let createdAt: String
    let updatedAt: String

    private enum CodingKeys: String, CodingKey {
        case version, projectRoot, agents, createdAt, updatedAt
        case worktrees = "worktreesById"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        version = try container.decode(Int.self, forKey: .version)
        guard version == 2 else {
            throw DecodingError.dataCorruptedError(
                forKey: .version, in: container, debugDescription: "Expected PurePoint manifest version 2.")
        }
        projectRoot = try container.decode(String.self, forKey: .projectRoot)
        worktrees = try container.decode([String: WorktreeEntry].self, forKey: .worktrees)
        agents = try container.decodeIfPresent([String: AgentEntry].self, forKey: .agents) ?? [:]
        createdAt = try container.decode(String.self, forKey: .createdAt)
        updatedAt = try container.decode(String.self, forKey: .updatedAt)
    }
}

nonisolated struct WorktreeEntry: Codable, Sendable {
    let id: String
    let name: String
    let path: String
    let branch: String
    let baseBranch: String?
    let parentWorktreeId: String?
    let status: String
    let agents: [String: AgentEntry]
    let createdAt: String
    let mergedAt: String?

    // Explicit CodingKeys document the camelCase wire format
    // matching Rust's #[serde(rename_all = "camelCase")] on types::WorktreeEntry.
    private enum CodingKeys: String, CodingKey {
        case id, name, path, branch, status, agents
        case baseBranch, parentWorktreeId, createdAt, mergedAt
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        name = try container.decode(String.self, forKey: .name)
        path = try container.decode(String.self, forKey: .path)
        branch = try container.decode(String.self, forKey: .branch)
        baseBranch = try container.decodeIfPresent(String.self, forKey: .baseBranch)
        parentWorktreeId = try container.decodeIfPresent(String.self, forKey: .parentWorktreeId)
        status = try container.decode(String.self, forKey: .status)
        agents = try container.decodeIfPresent([String: AgentEntry].self, forKey: .agents) ?? [:]
        createdAt = try container.decode(String.self, forKey: .createdAt)
        mergedAt = try container.decodeIfPresent(String.self, forKey: .mergedAt)
    }
}

nonisolated struct AgentEntry: Codable, Sendable {
    let id: String
    let name: String
    let agentType: String
    let status: AgentStatus
    let prompt: String?
    let startedAt: String
    let completedAt: String?
    let exitCode: Int?
    let error: String?
    let pid: Int?
    let sessionId: String?
    let suspended: Bool?
    let suspendedAt: String?
    let command: String?
    var signal: AgentSignalSnapshot? = nil
    var placement: SpawnPlacement? = nil
    /// `chat` when the daemon drives the agent; absent for terminal agents.
    var mode: String? = nil
    var triggerSummary: TriggerSummary? = nil
    /// Its role, when that keeps anything from it.
    var role: String? = nil

    // Explicit CodingKeys document the camelCase wire format
    // matching Rust's #[serde(rename_all = "camelCase")] on types::AgentEntry.
    private enum CodingKeys: String, CodingKey {
        case id, name, status, prompt, error, pid, suspended, command, signal, placement, mode, role
        case agentType, startedAt, completedAt, exitCode, sessionId, suspendedAt, triggerSummary
    }
}

extension AgentEntry {
    nonisolated init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(String.self, forKey: .id)
        name = try c.decode(String.self, forKey: .name)
        agentType = try c.decode(String.self, forKey: .agentType)
        status = try c.decode(AgentStatus.self, forKey: .status)
        prompt = try c.decodeIfPresent(String.self, forKey: .prompt)
        startedAt = try c.decode(String.self, forKey: .startedAt)
        completedAt = try c.decodeIfPresent(String.self, forKey: .completedAt)
        exitCode = try c.decodeIfPresent(Int.self, forKey: .exitCode)
        error = try c.decodeIfPresent(String.self, forKey: .error)
        pid = try c.decodeIfPresent(Int.self, forKey: .pid)
        sessionId = try c.decodeIfPresent(String.self, forKey: .sessionId)
        suspended = try c.decodeIfPresent(Bool.self, forKey: .suspended)
        suspendedAt = try c.decodeIfPresent(String.self, forKey: .suspendedAt)
        command = try c.decodeIfPresent(String.self, forKey: .command)
        signal = try? c.decodeIfPresent(AgentSignalSnapshot.self, forKey: .signal)
        placement = try? c.decodeIfPresent(SpawnPlacement.self, forKey: .placement)
        mode = try? c.decodeIfPresent(String.self, forKey: .mode)
        triggerSummary = try? c.decodeIfPresent(TriggerSummary.self, forKey: .triggerSummary)
        role = try c.decodeIfPresent(String.self, forKey: .role)
    }
}

// MARK: - Status reports

/// A `status_report` or `status_event` line's body.
nonisolated struct StatusReportPayload: Decodable {
    let worktrees: [WorktreeEntry]
    let agents: [AgentStatusReport]
}

nonisolated struct AgentStatusReport: Decodable {
    let id: String
    let name: String
    let agentType: String
    let status: String
    let pid: Int?
    let exitCode: Int?
    let idleSeconds: Int?
    let worktreeId: String?
    let startedAt: String?
    let sessionId: String?
    let prompt: String?
    let suspended: Bool
    let signal: AgentSignalSnapshot?
    let placement: SpawnPlacement?
    /// `chat` when the daemon drives the agent; absent for terminal agents.
    let mode: String?
    /// Present for every chat, absent for a terminal and from a daemon without triggers.
    let triggers: TriggerSummary?
    let role: String?

    private enum CodingKeys: String, CodingKey {
        case id, name, status, pid, prompt, suspended, signal, placement, mode, triggers, role
        case agentType = "agent_type"
        case exitCode = "exit_code"
        case idleSeconds = "idle_seconds"
        case worktreeId = "worktree_id"
        case startedAt = "started_at"
        case sessionId = "session_id"
    }

    init(from decoder: Decoder) throws {
        let container = try decoder.container(keyedBy: CodingKeys.self)
        id = try container.decode(String.self, forKey: .id)
        name = try container.decode(String.self, forKey: .name)
        agentType = try container.decodeIfPresent(String.self, forKey: .agentType) ?? "unknown"
        status = try container.decode(String.self, forKey: .status)
        pid = try container.decodeIfPresent(Int.self, forKey: .pid)
        exitCode = try container.decodeIfPresent(Int.self, forKey: .exitCode)
        idleSeconds = try container.decodeIfPresent(Int.self, forKey: .idleSeconds)
        worktreeId = try container.decodeIfPresent(String.self, forKey: .worktreeId)
        startedAt = try container.decodeIfPresent(String.self, forKey: .startedAt)
        sessionId = try container.decodeIfPresent(String.self, forKey: .sessionId)
        prompt = try container.decodeIfPresent(String.self, forKey: .prompt)
        signal = try? container.decodeIfPresent(AgentSignalSnapshot.self, forKey: .signal)
        suspended = try container.decodeIfPresent(Bool.self, forKey: .suspended) ?? false
        placement = try? container.decodeIfPresent(SpawnPlacement.self, forKey: .placement)
        mode = try? container.decodeIfPresent(String.self, forKey: .mode)
        triggers = try? container.decodeIfPresent(TriggerSummary.self, forKey: .triggers)
        role = try container.decodeIfPresent(String.self, forKey: .role)
    }
}

/// The tab an agent was spawned for, as recorded on its manifest entry.
nonisolated struct SpawnPlacement: Codable, Hashable, Sendable {
    let workspace: String
    let surface: Int
}
