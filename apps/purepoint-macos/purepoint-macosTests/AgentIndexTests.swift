import Foundation
import Observation
import Testing

@testable import PurePoint

// The per-agent index panes read their agent from (PERF-NAV-1, M14): an agent change must
// only re-evaluate views that show that agent.

@MainActor
private func indexedAgent(_ id: String, name: String? = nil, status: AgentStatus = .running) -> AgentModel {
    AgentModel(id: id, name: name ?? id, agentType: "claude", status: status, prompt: "", startedAt: "")
}

/// Whether reading `read` registers a dependency that `change` then invalidates.
@MainActor
private func invalidates(_ read: @escaping () -> Void, when change: () -> Void) -> Bool {
    var fired = false
    withObservationTracking(read) { fired = true }
    change()
    return fired
}

@MainActor
struct AgentIndexTests {

    @Test func givenAgentsShouldFindEachByIdInItsOwnSlot() {
        let index = AgentIndex()
        index.update([indexedAgent("ag-a"), indexedAgent("ag-b")])

        #expect(index.slot(for: "ag-a")?.agent?.id == "ag-a")
        #expect(index.slot(for: "ag-b")?.agent?.id == "ag-b")
        #expect(index.slot(for: "ag-c") == nil)
    }

    @Test func givenOneAgentChangingShouldInvalidateOnlyViewsOfThatAgent() throws {
        let index = AgentIndex()
        index.update([indexedAgent("ag-a"), indexedAgent("ag-b")])
        let a = try #require(index.slot(for: "ag-a"))
        let b = try #require(index.slot(for: "ag-b"))

        #expect(!invalidates({ _ = a.agent }, when: {
            index.update([indexedAgent("ag-a"), indexedAgent("ag-b", name: "renamed")])
        }))
        #expect(invalidates({ _ = b.agent }, when: {
            index.update([indexedAgent("ag-a"), indexedAgent("ag-b", status: .broken)])
        }))
    }

    @Test func givenAnUnchangedUpdateShouldInvalidateNothing() throws {
        let index = AgentIndex()
        index.update([indexedAgent("ag-a")])
        let a = try #require(index.slot(for: "ag-a"))
        #expect(!invalidates({ _ = a.agent }, when: { index.update([indexedAgent("ag-a")]) }))
    }

    @Test func givenAnAgentRemovedShouldClearAndDropItsSlot() throws {
        let index = AgentIndex()
        index.update([indexedAgent("ag-a"), indexedAgent("ag-b")])
        let a = try #require(index.slot(for: "ag-a"))

        #expect(invalidates({ _ = a.agent }, when: { index.update([indexedAgent("ag-b")]) }))
        #expect(a.agent == nil)
        #expect(index.slot(for: "ag-a") == nil)
    }

    @Test func givenTheSameIdTwiceShouldKeepTheFirstAsTheLinearLookupDoes() {
        let index = AgentIndex()
        index.update([indexedAgent("ag-a", name: "worktree"), indexedAgent("ag-a", name: "root")])
        #expect(index.slot(for: "ag-a")?.agent?.name == "worktree")
    }

    @Test func givenStatusChangeOnlyShouldNotInvalidateRosterOrLocation() throws {
        let index = AgentIndex()
        let wt = WorktreeModel(
            id: "wt-1", name: "feat", path: "/repo/.pu/worktrees/wt-1", branch: "pu/feat",
            status: "active", agents: [indexedAgent("ag-a", name: "Alpha")], baseBranch: "main")
        index.update(rootAgents: [indexedAgent("ag-b", name: "Beta")], worktrees: [wt])

        let slotA = try #require(index.slot(for: "ag-a"))
        #expect(slotA.location == AgentLocation(worktreePath: wt.path, branch: "pu/feat", baseBranch: "main"))
        #expect(index.roster.names == ["ag-a": "Alpha", "ag-b": "Beta"])

        // Unrelated status change on ag-b invalidates neither slotA nor roster.
        #expect(!invalidates({ _ = slotA.location; _ = index.roster.names }, when: {
            index.update(rootAgents: [indexedAgent("ag-b", name: "Beta", status: .broken)], worktrees: [wt])
        }))

        // Renaming ag-b invalidates roster, not slotA's location.
        #expect(invalidates({ _ = index.roster.names }, when: {
            index.update(rootAgents: [indexedAgent("ag-b", name: "Beta Renamed")], worktrees: [wt])
        }))
        #expect(index.roster.names["ag-b"] == "Beta Renamed")
    }
}
