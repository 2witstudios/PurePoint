import Foundation
import Testing

@testable import PurePoint

// PERF-AG-1: the pure reducer behind optimistic spawns and kills. The snapshot always wins; a
// pending entry only fills the gap until it says the same thing.

private let tab = SpawnPlacement(workspace: "ws-new-1", surface: 0)
private let otherTab = SpawnPlacement(workspace: "ws-new-2", surface: 0)
private let t0 = ContinuousClock.now

private func agent(_ id: String, placement: SpawnPlacement? = nil) -> AgentModel {
    AgentModel(id: id, name: id, agentType: "claude", status: .running, prompt: "", startedAt: "", placement: placement)
}

private func worktree(_ id: String, agents: [AgentModel]) -> WorktreeModel {
    WorktreeModel(id: id, name: id, path: "/tmp/\(id)", branch: "pu/\(id)", status: "active", agents: agents)
}

private func live(_ id: String, placement: SpawnPlacement? = nil, in container: WorkspaceContainer = .projectRoot)
    -> LiveAgent
{
    LiveAgent(id: id, container: container, placement: placement)
}

private func pending(_ token: SpawnPlacement = tab, title: String = "claude") -> OptimisticAgents {
    var state = OptimisticAgents()
    state.requestSpawn(token: token, title: title, container: .projectRoot, now: t0)
    return state
}

@Suite struct OptimisticSpawnReducerTests {

    @Test func givenNothingPendingItIsEmptyAndChangesNothing() {
        let state = OptimisticAgents()
        let root = [agent("ag-1")]
        let trees = [worktree("wt-1", agents: [agent("ag-2")])]

        #expect(state.isEmpty)
        let (visibleRoot, visibleTrees) = state.visible(rootAgents: root, worktrees: trees)
        #expect(visibleRoot == root)
        #expect(visibleTrees == trees)
        #expect(state.pendingLive(excluding: []).isEmpty)
    }

    @Test func givenASpawnRequestItIsPendingUnderItsTokenUntilTheTimeout() throws {
        let state = pending(title: "reviewer")

        let spawn = try #require(state.spawn(workspaceId: tab.workspace, surfaceId: tab.surface))
        #expect(spawn.title == "reviewer")
        #expect(spawn.agentId == nil)
        #expect(spawn.container == .projectRoot)
        #expect(spawn.deadline == t0 + OptimisticAgents.spawnTimeout)
        #expect(!state.isEmpty)
    }

    @Test func givenTheSameTokenTwiceTheLaterRequestReplacesTheFirst() {
        var state = pending(title: "first")
        state.requestSpawn(token: tab, title: "second", container: .worktree("wt-1"), now: t0)

        #expect(state.spawns.count == 1)
        #expect(state.spawns.first?.title == "second")
        #expect(state.spawns.first?.container == .worktree("wt-1"))
    }

    @Test func givenTheSpawnReplyItRecordsTheAgentAndKeepsThePlaceholder() {
        var state = pending()

        let r1 = state.spawnReturned(token: tab, agentId: "ag-new")
        #expect(r1)

        #expect(state.spawn(agentId: "ag-new")?.token == tab)
        #expect(state.spawns.count == 1)
    }

    @Test func givenAReplyForASpawnNoLongerPendingItReportsThat() {
        var state = OptimisticAgents()

        let r2 = state.spawnReturned(token: tab, agentId: "ag-new")
        #expect(!r2)
        #expect(state.isEmpty)
    }

    @Test func givenAFailedSpawnItRemovesAndReturnsThePlaceholder() {
        var state = pending()
        state.requestSpawn(token: otherTab, title: "other", container: .projectRoot, now: t0)

        let failed = state.spawnFailed(token: tab)

        #expect(failed?.token == tab)
        #expect(state.spawns.map(\.token) == [otherTab])
        let r3 = state.spawnFailed(token: tab)
        #expect(r3 == nil)
    }

    @Test func givenTheDeadlineHasNotPassedNothingExpires() {
        var state = pending()

        let r4 = state.expire(now: t0 + OptimisticAgents.spawnTimeout - .milliseconds(1))
        #expect(r4.isEmpty)
        #expect(state.spawns.count == 1)
    }

    @Test func givenTheDeadlinePassedUnansweredAndAnsweredSpawnsBothExpire() {
        var state = pending()
        state.requestSpawn(token: otherTab, title: "other", container: .projectRoot, now: t0)
        state.spawnReturned(token: otherTab, agentId: "ag-gone")
        let later = SpawnPlacement(workspace: "ws-new-3", surface: 0)
        state.requestSpawn(token: later, title: "later", container: .projectRoot, now: t0 + .seconds(5))

        let expired = state.expire(now: t0 + OptimisticAgents.spawnTimeout)

        #expect(expired.map(\.token) == [tab, otherTab])
        #expect(expired.first?.agentId == nil)  // never answered: the caller reports it
        #expect(expired.last?.agentId == "ag-gone")
        #expect(state.spawns.map(\.token) == [later])
    }

    @Test func givenASnapshotListingTheSpawnedAgentByIdTheSpawnSettles() {
        var state = pending()
        state.spawnReturned(token: tab, agentId: "ag-new")

        let settled = state.reconcile(live: [live("ag-new")])

        #expect(settled.map(\.token) == [tab])
        #expect(state.isEmpty)
    }

    @Test func givenTheSnapshotDeliversTheAgentBeforeTheReplyItSettlesByPlacement() {
        var state = pending()

        let settled = state.reconcile(live: [live("ag-new", placement: tab)])

        #expect(settled.map(\.token) == [tab])
        #expect(state.isEmpty)
        // The reply that follows finds nothing pending: no second row, no rebinding.
        let r5 = state.spawnReturned(token: tab, agentId: "ag-new")
        #expect(!r5)
    }

    @Test func givenASnapshotWithoutTheAgentTheSpawnStaysPending() {
        var state = pending()
        state.spawnReturned(token: tab, agentId: "ag-new")

        let settled = state.reconcile(live: [live("ag-other"), live("ag-placed", placement: otherTab)])

        #expect(settled.isEmpty)
        #expect(state.spawns.map(\.token) == [tab])
    }

    @Test func givenAnUnansweredSpawnAnAgentWithoutItsPlacementDoesNotSettleIt() {
        var state = pending()

        let r6 = state.reconcile(live: [live("ag-unrelated")])
        #expect(r6.isEmpty)
        #expect(state.spawns.count == 1)
    }

    @Test func givenAnAnsweredSpawnTheSnapshotLacksPendingLiveKeepsItsTabBound() {
        var state = OptimisticAgents()
        state.requestSpawn(token: tab, title: "claude", container: .worktree("wt-1"), now: t0)
        state.requestSpawn(token: otherTab, title: "unanswered", container: .projectRoot, now: t0)
        state.spawnReturned(token: tab, agentId: "ag-new")

        #expect(state.pendingLive(excluding: []) == [live("ag-new", placement: tab, in: .worktree("wt-1"))])
        #expect(state.pendingLive(excluding: [live("ag-new", in: .worktree("wt-1"))]).isEmpty)
    }

    @Test func givenAnEmptyPlaceholderWorkspaceItIsTitledAfterTheSpawn() {
        let state = pending(title: "reviewer")

        #expect(state.placeholderTitle(workspaceId: tab.workspace, agentIds: []) == "reviewer")
        #expect(state.placeholderTitle(workspaceId: otherTab.workspace, agentIds: []) == nil)
    }

    @Test func givenAPlaceholderBoundToItsAgentTheRowKeepsThePlaceholderTitle() {
        var state = pending(title: "reviewer")
        state.spawnReturned(token: tab, agentId: "ag-new")

        #expect(state.placeholderTitle(workspaceId: tab.workspace, agentIds: ["ag-new"]) == "reviewer")
    }

    @Test func givenARowThatAlsoHoldsARealAgentItKeepsItsOwnTitle() {
        var state = pending(title: "reviewer")
        state.spawnReturned(token: tab, agentId: "ag-new")

        #expect(state.placeholderTitle(workspaceId: tab.workspace, agentIds: ["ag-real", "ag-new"]) == nil)
    }

    @Test func givenAFullSpawnReplyThenSnapshotNothingIsLeftPending() {
        var state = pending()
        let r7 = state.reconcile(live: [])  // a snapshot from before the spawn landed
        #expect(r7.isEmpty)
        state.spawnReturned(token: tab, agentId: "ag-new")
        let r8 = state.reconcile(live: [live("ag-new", placement: tab)])
        #expect(r8.count == 1)
        #expect(state.isEmpty)
    }
}

@Suite struct OptimisticKillReducerTests {

    @Test func givenAKillTheAgentIsHiddenFromRootAndWorktrees() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1", "ag-3"])

        let (root, trees) = state.visible(
            rootAgents: [agent("ag-1"), agent("ag-2")],
            worktrees: [worktree("wt-1", agents: [agent("ag-3"), agent("ag-4")])])

        #expect(root.map(\.id) == ["ag-2"])
        #expect(trees.map(\.id) == ["wt-1"])
        #expect(trees.first?.agents.map(\.id) == ["ag-4"])
    }

    @Test func givenTheSnapshotStillListsAKilledAgentItStaysHidden() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1"])

        state.reconcile(live: [live("ag-1"), live("ag-2")])

        #expect(state.kills == ["ag-1"])
    }

    @Test func givenTheSnapshotDropsAKilledAgentTheKillIsDone() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1", "ag-2"])

        state.reconcile(live: [live("ag-2")])

        #expect(state.kills == ["ag-2"])
        state.reconcile(live: [])
        #expect(state.isEmpty)
    }

    @Test func givenARefusedKillEveryAgentItNamedComesBack() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1", "ag-2"])
        state.requestKill(["ag-3"])

        state.killFailed(["ag-1", "ag-2"])

        #expect(state.kills == ["ag-3"])
        let (root, _) = state.visible(rootAgents: [agent("ag-1"), agent("ag-2"), agent("ag-3")], worktrees: [])
        #expect(root.map(\.id) == ["ag-1", "ag-2"])
    }

    @Test func givenTheDaemonSkippedSomeAgentsOnlyThoseComeBack() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1", "ag-2", "ag-pg"])

        state.killReturned(requested: ["ag-1", "ag-2", "ag-pg"], killed: ["ag-1", "ag-2"])

        #expect(state.kills == ["ag-1", "ag-2"])
    }

    @Test func givenKillsAndSpawnsTogetherEachSettlesOnItsOwn() {
        var state = pending()
        state.requestKill(["ag-old"])

        state.reconcile(live: [live("ag-old"), live("ag-new", placement: tab)])
        #expect(state.spawns.isEmpty)
        #expect(state.kills == ["ag-old"])

        state.reconcile(live: [live("ag-new", placement: tab)])
        #expect(state.isEmpty)
    }
}

@Suite struct OptimisticPlaceholderTitleTests {

    @Test func givenANameThePlaceholderIsCalledByIt() {
        #expect(OptimisticAgents.placeholderTitle(name: "reviewer", agent: "claude") == "reviewer")
    }

    @Test func givenNoNameThePlaceholderIsCalledByTheAgentType() {
        #expect(OptimisticAgents.placeholderTitle(name: nil, agent: "codex") == "codex")
        #expect(OptimisticAgents.placeholderTitle(name: "", agent: "codex") == "codex")
    }

    @Test func givenNeitherThePlaceholderIsCalledAgent() {
        #expect(OptimisticAgents.placeholderTitle(name: nil, agent: "") == "Agent")
    }
}
