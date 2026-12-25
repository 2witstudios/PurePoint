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
///
/// Nothing here gives up on a request the daemon is still working on: a spawn can take minutes
/// (a big repo's worktree, setup hooks, a remote machine), so it only turns "still starting".
/// The clocks start at the reply: from then the snapshot has a bounded time to agree.
nonisolated struct OptimisticAgents: Equatable, Sendable {

    struct PendingSpawn: Equatable, Sendable {
        /// The tab reserved for the agent, and the request token that identifies the spawn.
        let token: SpawnPlacement
        /// What the placeholder row and tab show until the agent arrives.
        let title: String
        /// Where the agent will live, as far as the request says.
        let container: WorkspaceContainer
        /// When the request went out.
        let requestedAt: ContinuousClock.Instant
        /// Set once the spawn reply names the agent.
        var agentId: String?
        /// Set with `agentId`: when a snapshot that still has not listed the agent means it is
        /// already gone, and the tab stops being held for it. Never set while the request is out.
        var deadline: ContinuousClock.Instant?
        /// Unanswered for longer than `slowAfter`: the placeholder says it is still starting.
        var isSlow = false
    }

    /// What a spawn's placeholder row and tab are called until the agent arrives: the daemon's own
    /// placeholder name for it, so the row does not change when it does.
    static func placeholderTitle(agent: String) -> String {
        if agent == "terminal" { return "Terminal" }
        if agent.isEmpty { return "New Agent" }
        var name = KnownAgent.all[agent]?.name ?? agent
        if let suffix = [" Code", " CLI"].first(where: name.hasSuffix) { name.removeLast(suffix.count) }
        return "New \(name.prefix(1).uppercased())\(name.dropFirst())"
    }

    /// How long an unanswered spawn waits before its placeholder says it is still starting.
    static let slowAfter: Duration = .seconds(30)
    /// How long after the spawn reply the snapshot has to list the agent.
    static let settleTimeout: Duration = .seconds(30)
    /// How long after the daemon confirms a kill the snapshot has to drop the agent. Past it the
    /// manifest write failed, the agent is still there, and its row comes back.
    static let killSettleTimeout: Duration = .seconds(10)

    private(set) var spawns: [PendingSpawn] = []
    /// Agents hidden because the user asked to kill them.
    private(set) var kills: Set<String> = []
    /// For each kill the daemon confirmed: when its row comes back if the snapshot still lists it.
    private(set) var killDeadlines: [String: ContinuousClock.Instant] = [:]

    var isEmpty: Bool { spawns.isEmpty && kills.isEmpty }

    // MARK: - Spawns

    /// A spawn request is about to go out for the tab `token`.
    mutating func requestSpawn(
        token: SpawnPlacement, title: String, container: WorkspaceContainer, now: ContinuousClock.Instant
    ) {
        spawns.removeAll { $0.token == token }
        spawns.append(PendingSpawn(token: token, title: title, container: container, requestedAt: now))
    }

    /// The spawn reply named its agent; the snapshot now has `settleWithin` to list it. Returns
    /// false when the spawn is no longer pending: the snapshot already delivered the agent, or
    /// the spawn failed or was cancelled.
    @discardableResult
    mutating func spawnReturned(
        token: SpawnPlacement, agentId: String, now: ContinuousClock.Instant, settleWithin: Duration = settleTimeout
    ) -> Bool {
        guard let index = spawns.firstIndex(where: { $0.token == token }) else { return false }
        spawns[index].agentId = agentId
        spawns[index].deadline = now + settleWithin
        spawns[index].isSlow = false
        return true
    }

    /// Mark spawns still unanswered `after` their request as slow. Returns whether any changed.
    @discardableResult
    mutating func markSlow(now: ContinuousClock.Instant, after: Duration = slowAfter) -> Bool {
        var changed = false
        for index in spawns.indices
        where spawns[index].agentId == nil && !spawns[index].isSlow && spawns[index].requestedAt + after <= now {
            spawns[index].isSlow = true
            changed = true
        }
        return changed
    }

    /// The spawn failed. Returns the placeholder to remove, nil if there was none left.
    @discardableResult
    mutating func spawnFailed(token: SpawnPlacement) -> PendingSpawn? {
        guard let index = spawns.firstIndex(where: { $0.token == token }) else { return nil }
        return spawns.remove(at: index)
    }

    /// Answered spawns past their deadline at `now`, removed and returned: no snapshot listed
    /// the agent in time, so it is already gone. An unanswered spawn never expires; the request
    /// ends it, with a reply or a failure.
    mutating func expire(now: ContinuousClock.Instant) -> [PendingSpawn] {
        let isExpired = { (spawn: PendingSpawn) in spawn.deadline.map { $0 <= now } ?? false }
        let expired = spawns.filter(isExpired)
        spawns.removeAll(where: isExpired)
        return expired
    }

    // MARK: - Kills

    mutating func requestKill<S: Sequence<String>>(_ agentIds: S) {
        kills.formUnion(agentIds)
    }

    /// The daemon answered a kill: agents it did not kill (it skipped them) come back, and the
    /// snapshot has `settleWithin` to drop the ones it did.
    mutating func killReturned(
        requested: [String], killed: [String], now: ContinuousClock.Instant,
        settleWithin: Duration = killSettleTimeout
    ) {
        let skipped = Set(requested).subtracting(killed)
        kills.subtract(skipped)
        for id in skipped { killDeadlines[id] = nil }
        for id in killed where kills.contains(id) { killDeadlines[id] = now + settleWithin }
    }

    /// The daemon refused the kill, or never confirmed it: every agent it named comes back.
    mutating func killFailed<S: Sequence<String>>(_ agentIds: S) {
        for id in agentIds {
            kills.remove(id)
            killDeadlines[id] = nil
        }
    }

    /// Confirmed kills the snapshot still lists past their deadline: removed and returned, so
    /// their rows come back.
    mutating func expireKills(now: ContinuousClock.Instant) -> [String] {
        let expired = killDeadlines.filter { $0.value <= now }.keys.sorted()
        for id in expired { killFailed([id]) }
        return expired
    }

    // MARK: - Reconcile

    /// Settle against an authoritative snapshot. A spawn whose agent it lists (by ID or by the
    /// spawn's placement, which `stored` gives as the daemon records it) and a kill whose agent it
    /// no longer lists are done. Returns the spawns that settled.
    @discardableResult
    mutating func reconcile(
        live: [LiveAgent], stored: (SpawnPlacement) -> SpawnPlacement = { $0 }
    ) -> [PendingSpawn] {
        let ids = Set(live.map(\.id))
        let placements = Set(live.compactMap(\.placement))
        let settled = spawns.filter { spawn in
            spawn.agentId.map(ids.contains) == true || placements.contains(stored(spawn.token))
        }
        spawns.removeAll { settled.contains($0) }
        kills.formIntersection(ids)
        killDeadlines = killDeadlines.filter { kills.contains($0.key) }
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

    /// The spawn a sidebar row is a placeholder for: a workspace that holds nothing but pending
    /// spawns. A row that also holds a real agent is not a placeholder.
    func placeholder(workspaceId: String, agentIds: [String]) -> PendingSpawn? {
        let pending = spawns.filter { $0.token.workspace == workspaceId }
        guard let first = pending.first else { return nil }
        let pendingIds = Set(pending.compactMap(\.agentId))
        guard agentIds.allSatisfy(pendingIds.contains) else { return nil }
        return first
    }
}
