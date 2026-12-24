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

    @Test func givenASpawnRequestItIsPendingUnderItsTokenWithNoDeadline() throws {
        let state = pending(title: "reviewer")

        let spawn = try #require(state.spawn(workspaceId: tab.workspace, surfaceId: tab.surface))
        #expect(spawn.title == "reviewer")
        #expect(spawn.agentId == nil)
        #expect(spawn.container == .projectRoot)
        #expect(spawn.requestedAt == t0)
        #expect(spawn.deadline == nil)
        #expect(!spawn.isSlow)
        #expect(!state.isEmpty)
    }

    @Test func givenTheSameTokenTwiceTheLaterRequestReplacesTheFirst() {
        var state = pending(title: "first")
        state.requestSpawn(token: tab, title: "second", container: .worktree("wt-1"), now: t0)

        #expect(state.spawns.count == 1)
        #expect(state.spawns.first?.title == "second")
        #expect(state.spawns.first?.container == .worktree("wt-1"))
    }

    @Test func givenTheSpawnReplyItRecordsTheAgentAndStartsTheSnapshotDeadline() {
        var state = pending()
        state.markSlow(now: t0 + OptimisticAgents.slowAfter)

        let bound = state.spawnReturned(token: tab, agentId: "ag-new", now: t0 + .seconds(40))
        #expect(bound)

        let spawn = state.spawn(agentId: "ag-new")
        #expect(spawn?.token == tab)
        #expect(spawn?.deadline == t0 + .seconds(40) + OptimisticAgents.settleTimeout)
        #expect(spawn?.isSlow == false)
        #expect(state.spawns.count == 1)
    }

    @Test func givenAReplyForASpawnNoLongerPendingItReportsThat() {
        var state = OptimisticAgents()

        let bound = state.spawnReturned(token: tab, agentId: "ag-new", now: t0)
        #expect(!bound)
        #expect(state.isEmpty)
    }

    @Test func givenAFailedSpawnItRemovesAndReturnsThePlaceholder() {
        var state = pending()
        state.requestSpawn(token: otherTab, title: "other", container: .projectRoot, now: t0)

        let failed = state.spawnFailed(token: tab)

        #expect(failed?.token == tab)
        #expect(state.spawns.map(\.token) == [otherTab])
        let again = state.spawnFailed(token: tab)
        #expect(again == nil)
    }

    @Test func givenAnUnansweredSpawnItNeverExpiresHoweverLongItTakes() {
        var state = pending()

        let expired = state.expire(now: t0 + .seconds(3600))

        #expect(expired.isEmpty)
        #expect(state.spawns.count == 1)
    }

    @Test func givenAnUnansweredSpawnPastTheThresholdItIsMarkedStillStarting() {
        var state = pending()
        let later = SpawnPlacement(workspace: "ws-new-3", surface: 0)
        state.requestSpawn(token: later, title: "later", container: .projectRoot, now: t0 + .seconds(5))

        let early = state.markSlow(now: t0 + OptimisticAgents.slowAfter - .milliseconds(1))
        #expect(!early)
        let changed = state.markSlow(now: t0 + OptimisticAgents.slowAfter)
        #expect(changed)

        #expect(state.spawns.map(\.isSlow) == [true, false])
        let again = state.markSlow(now: t0 + OptimisticAgents.slowAfter)
        #expect(!again)  // already slow: nothing to redraw
    }

    @Test func givenAnAnsweredSpawnItIsNeverMarkedSlow() {
        var state = pending()
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)

        let changed = state.markSlow(now: t0 + .seconds(3600))

        #expect(!changed)
        #expect(state.spawns.first?.isSlow == false)
    }

    @Test func givenAnAnsweredSpawnTheSnapshotNeverListsItExpiresAtItsDeadline() {
        var state = pending()
        state.requestSpawn(token: otherTab, title: "other", container: .projectRoot, now: t0)
        state.spawnReturned(token: otherTab, agentId: "ag-gone", now: t0)
        let deadline = t0 + OptimisticAgents.settleTimeout

        let early = state.expire(now: deadline - .milliseconds(1))
        #expect(early.isEmpty)
        let expired = state.expire(now: deadline)

        #expect(expired.map(\.token) == [otherTab])
        #expect(expired.first?.agentId == "ag-gone")
        #expect(state.spawns.map(\.token) == [tab])  // still unanswered: kept
    }

    @Test func givenASnapshotListingTheSpawnedAgentByIdTheSpawnSettles() {
        var state = pending()
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)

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
        let bound = state.spawnReturned(token: tab, agentId: "ag-new", now: t0)
        #expect(!bound)
    }

    @Test func givenASnapshotWithoutTheAgentTheSpawnStaysPending() {
        var state = pending()
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)

        let settled = state.reconcile(live: [live("ag-other"), live("ag-placed", placement: otherTab)])

        #expect(settled.isEmpty)
        #expect(state.spawns.map(\.token) == [tab])
    }

    @Test func givenAnUnansweredSpawnAnAgentWithoutItsPlacementDoesNotSettleIt() {
        var state = pending()

        let settled = state.reconcile(live: [live("ag-unrelated")])
        #expect(settled.isEmpty)
        #expect(state.spawns.count == 1)
    }

    @Test func givenAnAnsweredSpawnTheSnapshotLacksPendingLiveKeepsItsTabBound() {
        var state = OptimisticAgents()
        state.requestSpawn(token: tab, title: "claude", container: .worktree("wt-1"), now: t0)
        state.requestSpawn(token: otherTab, title: "unanswered", container: .projectRoot, now: t0)
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)

        #expect(state.pendingLive(excluding: []) == [live("ag-new", placement: tab, in: .worktree("wt-1"))])
        #expect(state.pendingLive(excluding: [live("ag-new", in: .worktree("wt-1"))]).isEmpty)
    }

    @Test func givenAnEmptyPlaceholderWorkspaceItIsTitledAfterTheSpawn() {
        let state = pending(title: "reviewer")

        #expect(state.placeholder(workspaceId: tab.workspace, agentIds: [])?.title == "reviewer")
        #expect(state.placeholder(workspaceId: otherTab.workspace, agentIds: []) == nil)
    }

    @Test func givenAPlaceholderBoundToItsAgentTheRowKeepsThePlaceholderTitle() {
        var state = pending(title: "reviewer")
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)

        #expect(state.placeholder(workspaceId: tab.workspace, agentIds: ["ag-new"])?.title == "reviewer")
    }

    @Test func givenARowThatAlsoHoldsARealAgentItKeepsItsOwnTitle() {
        var state = pending(title: "reviewer")
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)

        #expect(state.placeholder(workspaceId: tab.workspace, agentIds: ["ag-real", "ag-new"]) == nil)
    }

    @Test func givenAFullSpawnReplyThenSnapshotNothingIsLeftPending() {
        var state = pending()
        let early = state.reconcile(live: [])  // a snapshot from before the spawn landed
        #expect(early.isEmpty)
        state.spawnReturned(token: tab, agentId: "ag-new", now: t0)
        let settled = state.reconcile(live: [live("ag-new", placement: tab)])
        #expect(settled.count == 1)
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

        state.killReturned(requested: ["ag-1", "ag-2", "ag-pg"], killed: ["ag-1", "ag-2"], now: t0)

        #expect(state.kills == ["ag-1", "ag-2"])
        #expect(state.killDeadlines.keys.sorted() == ["ag-1", "ag-2"])
    }

    @Test func givenAnUnconfirmedKillItHasNoDeadline() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1"])

        let expired = state.expireKills(now: t0 + .seconds(3600))

        #expect(expired.isEmpty)
        #expect(state.kills == ["ag-1"])
    }

    @Test func givenAConfirmedKillTheSnapshotStillListsPastItsDeadlineTheRowComesBack() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1", "ag-2"])
        state.killReturned(requested: ["ag-1", "ag-2"], killed: ["ag-1", "ag-2"], now: t0)
        state.reconcile(live: [live("ag-1")])  // ag-2 is gone; ag-1's manifest write failed
        let deadline = t0 + OptimisticAgents.killSettleTimeout

        let early = state.expireKills(now: deadline - .milliseconds(1))
        #expect(early.isEmpty)
        let expired = state.expireKills(now: deadline)

        #expect(expired == ["ag-1"])
        #expect(state.isEmpty)
        #expect(state.killDeadlines.isEmpty)
    }

    @Test func givenARefusedKillItsDeadlineGoesWithIt() {
        var state = OptimisticAgents()
        state.requestKill(["ag-1"])
        state.killReturned(requested: ["ag-1"], killed: ["ag-1"], now: t0)

        state.killFailed(["ag-1"])

        #expect(state.isEmpty)
        #expect(state.killDeadlines.isEmpty)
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

    @Test func givenAnAgentThePlaceholderIsANewOneOfItsKind() {
        #expect(OptimisticAgents.placeholderTitle(agent: "claude") == "New Claude")
        #expect(OptimisticAgents.placeholderTitle(agent: "opencode") == "New OpenCode")
        #expect(OptimisticAgents.placeholderTitle(agent: "pi") == "New Pi")
        #expect(OptimisticAgents.placeholderTitle(agent: "gemini") == "New Gemini")
        #expect(OptimisticAgents.placeholderTitle(agent: "kimi") == "New Kimi")
        #expect(OptimisticAgents.placeholderTitle(agent: "my-agent") == "New My-agent")
    }

    @Test func givenATerminalThePlaceholderIsTerminal() {
        #expect(OptimisticAgents.placeholderTitle(agent: "terminal") == "Terminal")
    }

    @Test func givenNoAgentTypeThePlaceholderIsNewAgent() {
        #expect(OptimisticAgents.placeholderTitle(agent: "") == "New Agent")
    }
}
