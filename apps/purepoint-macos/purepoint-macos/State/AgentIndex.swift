import Foundation
import Observation

// Panes look their agent up by id (PERF-NAV-1, M14). A linear scan over every project's
// agents made every pane depend on every agent, so any agent's signal tick re-evaluated every
// pane on screen. Each agent lives in its own observable slot instead.

/// Where an indexed agent works (worktree path/branch/baseBranch), observed separately from
/// `ProjectState.worktrees` so unrelated worktree or agent status updates do not invalidate panes.
nonisolated struct AgentLocation: Equatable, Sendable {
    var worktreePath: String? = nil
    var branch: String? = nil
    var baseBranch: String? = nil

    static let root = AgentLocation()
}

/// A project's `(agentId -> displayName)` roster, observed separately from execution status and
/// signals: only adding, removing, or renaming an agent invalidates views that read it.
@Observable
@MainActor
final class AgentRoster {
    private(set) var names: [String: String] = [:]

    fileprivate func set(_ next: [String: String]) {
        if names != next { names = next }
    }
}

/// One agent's current model, observed on its own: a view that shows this agent is not
/// re-evaluated when another agent changes.
@Observable
@MainActor
final class AgentSlot {
    let id: String
    private(set) var agent: AgentModel?
    private(set) var location: AgentLocation

    init(id: String, agent: AgentModel?, location: AgentLocation = .root) {
        self.id = id
        self.agent = agent
        self.location = location
    }

    /// Writes only a real change, so an unchanged refresh invalidates nothing.
    fileprivate func set(_ agent: AgentModel?, location: AgentLocation? = nil) {
        if self.agent != agent { self.agent = agent }
        if let location, self.location != location { self.location = location }
    }
}

/// A project's agents by id, each in its own slot. Not observable itself: finding a slot
/// registers no dependency, reading its agent or location does.
@MainActor
final class AgentIndex {
    private var slots: [String: AgentSlot] = [:]
    /// The project's agent-id -> name map; updates only when ids or names change.
    let roster = AgentRoster()

    func slot(for id: String) -> AgentSlot? { slots[id] }

    /// Brings the index in line with `agents`, writing only the slots whose agent changed.
    /// The first agent with an id wins, as in `ProjectState.agent(byId:)`. A removed agent's
    /// slot is cleared (so its viewers re-evaluate) and dropped.
    func update(_ agents: [AgentModel]) {
        update(entries: agents.map { ($0, .root) })
    }

    /// Brings the index in line with a project's worktrees and root agents, keeping each agent's
    /// worktree location on its own slot and updating `roster` only on id/name changes.
    func update(rootAgents: [AgentModel], worktrees: [WorktreeModel]) {
        var entries: [(AgentModel, AgentLocation)] = []
        for wt in worktrees {
            let loc = AgentLocation(worktreePath: wt.path, branch: wt.branch, baseBranch: wt.baseBranch)
            for agent in wt.agents { entries.append((agent, loc)) }
        }
        for agent in rootAgents {
            entries.append((agent, .root))
        }
        update(entries: entries)
    }

    private func update(entries: [(AgentModel, AgentLocation)]) {
        var seen = Set<String>()
        var nextNames: [String: String] = [:]
        nextNames.reserveCapacity(entries.count)
        for (agent, location) in entries where seen.insert(agent.id).inserted {
            nextNames[agent.id] = agent.name
            if let slot = slots[agent.id] {
                slot.set(agent, location: location)
            } else {
                slots[agent.id] = AgentSlot(id: agent.id, agent: agent, location: location)
            }
        }
        for id in slots.keys where !seen.contains(id) {
            slots.removeValue(forKey: id)?.set(nil)
        }
        roster.set(nextNames)
    }
}
