import Foundation

/// Spawns and kills the user asked for that the daemon has not reported yet (PERF-AG-1).
///
/// A pure value: `ProjectState` owns one, feeds it every request, reply and status snapshot,
/// and renders `authoritative ⊕ pending`. The snapshot always wins. A pending entry only fills
/// the gap until the snapshot says the same thing, and then it is dropped.
///
/// - A spawn is keyed by its client request token: the tab (`SpawnPlacement`) reserved for it.
///   The daemon records that placement on the agent, so a snapshot that lists the agent before
///   the spawn reply arrives still matches it. The agent ID the reply returns matches it too,
///   for a daemon that does not record placements.
/// - A kill hides its agents until the snapshot no longer lists them, or the daemon refuses.
nonisolated struct OptimisticAgents: Equatable, Sendable {

    struct PendingSpawn: Equatable, Sendable {
        /// The tab reserved for the agent, and the request token that identifies the spawn.
        let token: SpawnPlacement
        /// What the placeholder row and tab show until the agent arrives.
        let title: String
        /// Where the agent will live, as far as the request says.
        let container: WorkspaceContainer
        /// When an unanswered spawn stops waiting and its placeholder goes.
        let deadline: ContinuousClock.Instant
        /// Set once the spawn reply names the agent.
        var agentId: String?
    }

    /// What a spawn's placeholder row and tab are called until the agent arrives.
    static func placeholderTitle(name: String?, agent: String) -> String {
        if let name, !name.isEmpty { return name }
        return agent.isEmpty ? "Agent" : agent
    }

    /// How long a spawn may go unanswered before its placeholder is removed with an error.
    static let spawnTimeout: Duration = .seconds(30)

    private(set) var spawns: [PendingSpawn] = []
    /// Agents hidden because the user asked to kill them.
    private(set) var kills: Set<String> = []

    var isEmpty: Bool { spawns.isEmpty && kills.isEmpty }

    // MARK: - Spawns

    /// A spawn request is about to go out for the tab `token`.
    mutating func requestSpawn(
        token: SpawnPlacement, title: String, container: WorkspaceContainer, now: ContinuousClock.Instant,
        timeout: Duration = spawnTimeout
    ) {
        spawns.removeAll { $0.token == token }
        spawns.append(PendingSpawn(token: token, title: title, container: container, deadline: now + timeout))
    }

    /// The spawn reply named its agent. Returns false when the spawn is no longer pending: the
    /// snapshot already delivered the agent, or the spawn failed or timed out.
    @discardableResult
    mutating func spawnReturned(token: SpawnPlacement, agentId: String) -> Bool {
        guard let index = spawns.firstIndex(where: { $0.token == token }) else { return false }
        spawns[index].agentId = agentId
        return true
    }

    /// The spawn failed. Returns the placeholder to remove, nil if there was none left.
    @discardableResult
    mutating func spawnFailed(token: SpawnPlacement) -> PendingSpawn? {
        guard let index = spawns.firstIndex(where: { $0.token == token }) else { return nil }
        return spawns.remove(at: index)
    }

    /// Spawns past their deadline at `now`, removed and returned. One with no `agentId` was
    /// never answered: the caller reports it. One whose reply arrived but that no snapshot has
    /// listed since means the agent is already gone, so its tab stops being held for it.
    mutating func expire(now: ContinuousClock.Instant) -> [PendingSpawn] {
        let expired = spawns.filter { $0.deadline <= now }
        spawns.removeAll { $0.deadline <= now }
        return expired
    }

    // MARK: - Kills

    mutating func requestKill<S: Sequence<String>>(_ agentIds: S) {
        kills.formUnion(agentIds)
    }

    /// The daemon answered a kill: agents it did not kill (it skipped them) come back.
    mutating func killReturned(requested: [String], killed: [String]) {
        kills.subtract(Set(requested).subtracting(killed))
    }

    /// The daemon refused the kill, or never confirmed it: every agent it named comes back.
    mutating func killFailed<S: Sequence<String>>(_ agentIds: S) {
        kills.subtract(agentIds)
    }

    // MARK: - Reconcile

    /// Settle against an authoritative snapshot. A spawn whose agent it lists (by ID or by the
    /// spawn's placement) and a kill whose agent it no longer lists are done. Returns the spawns
    /// that settled.
    @discardableResult
    mutating func reconcile(live: [LiveAgent]) -> [PendingSpawn] {
        let ids = Set(live.map(\.id))
        let placements = Set(live.compactMap(\.placement))
        let settled = spawns.filter { spawn in
            spawn.agentId.map(ids.contains) == true || placements.contains(spawn.token)
        }
        spawns.removeAll { settled.contains($0) }
        kills.formIntersection(ids)
        return settled
    }

    // MARK: - Render

    /// The snapshot without the agents being killed.
    func visible(rootAgents: [AgentModel], worktrees: [WorktreeModel]) -> ([AgentModel], [WorktreeModel]) {
        guard !kills.isEmpty else { return (rootAgents, worktrees) }
        let root = rootAgents.filter { !kills.contains($0.id) }
        let trees = worktrees.map { worktree in
            var copy = worktree
            copy.agents = worktree.agents.filter { !kills.contains($0.id) }
            return copy
        }
        return (root, trees)
    }

    /// Agents a spawn reply named that `live` does not list yet. Reconciling the layout with
    /// these keeps the tab bound to the agent until the snapshot catches up.
    func pendingLive(excluding live: [LiveAgent]) -> [LiveAgent] {
        let ids = Set(live.map(\.id))
        return spawns.compactMap { spawn in
            guard let id = spawn.agentId, !ids.contains(id) else { return nil }
            return LiveAgent(id: id, container: spawn.container, placement: spawn.token)
        }
    }

    /// The pending spawn for a tab, matched by its token or by the agent it now holds.
    func spawn(workspaceId: String, surfaceId: Int) -> PendingSpawn? {
        spawns.first { $0.token == SpawnPlacement(workspace: workspaceId, surface: surfaceId) }
    }

    /// The pending spawn that named `agentId`.
    func spawn(agentId: String) -> PendingSpawn? {
        spawns.first { $0.agentId == agentId }
    }

    /// The placeholder title for a sidebar row: a workspace that holds nothing but pending
    /// spawns. A row that also holds a real agent keeps its own title.
    func placeholderTitle(workspaceId: String, agentIds: [String]) -> String? {
        let pending = spawns.filter { $0.token.workspace == workspaceId }
        guard let first = pending.first else { return nil }
        let pendingIds = Set(pending.compactMap(\.agentId))
        guard agentIds.allSatisfy(pendingIds.contains) else { return nil }
        return first.title
    }
}
