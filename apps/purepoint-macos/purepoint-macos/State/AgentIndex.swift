import Foundation
import Observation

// Panes look their agent up by id (PERF-NAV-1, M14). A linear scan over every project's
// agents made every pane depend on every agent, so any agent's signal tick re-evaluated every
// pane on screen. Each agent lives in its own observable slot instead.

/// One agent's current model, observed on its own: a view that shows this agent is not
/// re-evaluated when another agent changes.
@Observable
@MainActor
final class AgentSlot {
    let id: String
    private(set) var agent: AgentModel?

    init(id: String, agent: AgentModel?) {
        self.id = id
        self.agent = agent
    }

    /// Writes only a real change, so an unchanged refresh invalidates nothing.
    fileprivate func set(_ agent: AgentModel?) {
        if self.agent != agent { self.agent = agent }
    }
}

/// A project's agents by id, each in its own slot. Not observable itself: finding a slot
/// registers no dependency, reading its agent does.
@MainActor
final class AgentIndex {
    private var slots: [String: AgentSlot] = [:]

    func slot(for id: String) -> AgentSlot? { slots[id] }

    /// Brings the index in line with `agents`, writing only the slots whose agent changed.
    /// The first agent with an id wins, as in `ProjectState.agent(byId:)`. A removed agent's
    /// slot is cleared (so its viewers re-evaluate) and dropped.
    func update(_ agents: [AgentModel]) {
        var seen = Set<String>()
        for agent in agents where seen.insert(agent.id).inserted {
            if let slot = slots[agent.id] {
                slot.set(agent)
            } else {
                slots[agent.id] = AgentSlot(id: agent.id, agent: agent)
            }
        }
        for id in slots.keys where !seen.contains(id) {
            slots.removeValue(forKey: id)?.set(nil)
        }
    }
}
