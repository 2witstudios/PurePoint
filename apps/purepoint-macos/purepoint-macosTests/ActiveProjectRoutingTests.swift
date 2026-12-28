import Foundation
import Observation
import Testing

@testable import PurePoint

// Minimal mock — avoids daemon connections in tests.
private struct StubWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

@MainActor private func makeAgent(id: String) -> AgentModel {
    AgentModel(id: id, name: id, agentType: "claude", status: .running, prompt: "", startedAt: "")
}

@MainActor private func makeProject(
    root: String,
    agentIds: [String] = [],
    worktreeId: String? = nil,
    worktreeAgentIds: [String] = []
) -> ProjectState {
    let project = ProjectState(projectRoot: root, service: StubWorkspaceService(), registry: nil)
    project.rootAgents = agentIds.map { makeAgent(id: $0) }
    if let wtId = worktreeId {
        let wt = WorktreeModel(
            id: wtId, name: "wt", path: "/tmp/wt", branch: "main", status: "active",
            agents: worktreeAgentIds.map { makeAgent(id: $0) }
        )
        project.worktrees = [wt]
    }
    return project
}

/// `AppState.registry` is weak, so a registry assigned straight from `makeRegistry` would be
/// freed immediately. Tests are short-lived; keeping every registry alive is simplest.
@MainActor private var retainedRegistries: [WorkspaceRegistry] = []

/// Build a registry holding one single-pane workspace per agent, mirroring what
/// reconcile produces for a project whose agents have never been grouped.
@MainActor private func makeRegistry(_ projects: [ProjectState]) -> WorkspaceRegistry {
    let registry = WorkspaceRegistry()
    for project in projects {
        registry.reconcile(
            projectRoot: project.projectRoot,
            rootAgents: project.rootAgents,
            worktrees: project.worktrees
        )
    }
    retainedRegistries.append(registry)
    return registry
}

@MainActor private func workspaceId(_ registry: WorkspaceRegistry, forAgent agentId: String) -> String {
    registry.workspaceId(forAgent: agentId) ?? ""
}

// MARK: - updateActiveProject routing

@Suite(.serialized)
@MainActor
struct ActiveProjectRoutingTests {

    @Test func workspaceSelectionSetsActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [
            makeProject(root: "/a", agentIds: ["a1"]),
            makeProject(root: "/b", agentIds: ["b1"]),
        ]
        state.registry = makeRegistry(state.projects)

        state.updateActiveProject(for: .workspace(workspaceId(state.registry!, forAgent: "b1")))

        #expect(state.activeProjectRoot == "/b")
    }

    #if os(macOS)
    @Test func givenAnItemListedBeforeAProjectWasOpenShouldBelongToTheActiveOneSince() {
        let state = AppState(service: StubWorkspaceService())
        #expect(state.libraryProject(at: DefinitionsState.noProject) == nil)

        state.projects = [makeProject(root: "/a"), makeProject(root: "/b")]
        state.updateActiveProject(for: .project("/b"))

        #expect(state.libraryProject(at: DefinitionsState.noProject)?.projectRoot == "/b")
        #expect(state.libraryProject(at: nil)?.projectRoot == "/b")
        #expect(state.libraryProject(at: "/a")?.projectRoot == "/a")
    }
    #endif

    @Test func worktreeSelectionSetsActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [
            makeProject(root: "/a"),
            makeProject(root: "/b", worktreeId: "wt-1"),
        ]

        state.updateActiveProject(for: .worktree("wt-1"))

        #expect(state.activeProjectRoot == "/b")
    }

    @Test func givenSharedWorktreeIdsShouldUseTheSelectedProjectScope() {
        let state = AppState(service: StubWorkspaceService())
        let first = makeProject(root: "/a", worktreeId: "wt-shared")
        let second = makeProject(root: "/b", worktreeId: "wt-shared")
        state.projects = [first, second]

        state.updateActiveProject(for: .worktree("wt-shared", projectId: second.projectId))

        #expect(state.activeProjectRoot == second.projectId)
        #expect(state.projectState(forWorktreeId: "wt-shared", inProject: second.projectId) === second)
    }

    @Test func projectSelectionSetsActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [makeProject(root: "/a"), makeProject(root: "/b")]

        state.updateActiveProject(for: .project("/b"))

        #expect(state.activeProjectRoot == "/b")
    }

    @Test func nilSelectionKeepsExistingActiveProject() {
        let state = AppState(service: StubWorkspaceService())
        state.activeProjectRoot = "/a"

        state.updateActiveProject(for: nil)

        #expect(state.activeProjectRoot == "/a")
    }

    @Test func updateAlsoSetsActiveSidebarSelection() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [makeProject(root: "/a", agentIds: ["a1"])]
        state.registry = makeRegistry(state.projects)
        let wsId = workspaceId(state.registry!, forAgent: "a1")

        state.updateActiveProject(for: .workspace(wsId))

        #expect(state.activeSidebarSelection == .workspace(wsId))
    }

    @Test func unknownWorktreeIdPreservesActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [makeProject(root: "/a"), makeProject(root: "/b")]
        state.activeProjectRoot = "/a"

        state.updateActiveProject(for: .worktree("nonexistent"))

        #expect(state.activeProjectRoot == "/a")
    }

    @Test func unknownWorkspaceIdPreservesActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [makeProject(root: "/a"), makeProject(root: "/b")]
        state.registry = makeRegistry(state.projects)
        state.activeProjectRoot = "/a"

        state.updateActiveProject(for: .workspace("ws-nonexistent"))

        #expect(state.activeProjectRoot == "/a")
    }

    @Test func worktreeAgentWorkspaceRoutesThroughItsProject() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [
            makeProject(root: "/a"),
            makeProject(root: "/b", worktreeId: "wt-1", worktreeAgentIds: ["wt-agent"]),
        ]
        state.registry = makeRegistry(state.projects)

        state.updateActiveProject(for: .workspace(workspaceId(state.registry!, forAgent: "wt-agent")))

        #expect(state.activeProjectRoot == "/b")
    }
}

// MARK: - openProject initializes activeProjectRoot

@Suite(.serialized)
@MainActor
struct OpenProjectActiveRootTests {

    @Test func firstProjectSetsActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        #expect(state.activeProjectRoot == nil)

        // Manually add project (avoiding startWatching daemon calls)
        let project = makeProject(root: "/first")
        state.projects.append(project)
        state.initializeActiveProjectIfNeeded(root: "/first")

        #expect(state.activeProjectRoot == "/first")
    }

    @Test func secondProjectDoesNotOverrideActiveProjectRoot() {
        let state = AppState(service: StubWorkspaceService())
        state.activeProjectRoot = "/first"

        state.initializeActiveProjectIfNeeded(root: "/second")

        #expect(state.activeProjectRoot == "/first")
    }
}

// MARK: - Switch cost (PERF-NAV-1)

/// Whether reading `read` registers a dependency that `change` then invalidates.
@MainActor
private func invalidates(_ read: @escaping () -> Void, when change: () -> Void) -> Bool {
    var fired = false
    withObservationTracking(read) { fired = true }
    change()
    return fired
}

@MainActor private func renamed(_ id: String) -> AgentModel {
    AgentModel(id: id, name: id + "-renamed", agentType: "claude", status: .running, prompt: "", startedAt: "")
}

@Suite(.serialized)
@MainActor
struct SwitchCostTests {

    @Test func givenAnAgentChangeElsewhereShouldNotReevaluateAPaneShowingAnotherAgent() {
        let state = AppState(service: StubWorkspaceService())
        let first = makeProject(root: "/a", agentIds: ["ag-a", "ag-a2"])
        let second = makeProject(root: "/b", agentIds: ["ag-b"])
        state.projects = [first, second]

        #expect(state.observedAgent(byId: "ag-b")?.id == "ag-b")
        // Another project's agent.
        #expect(!invalidates({ _ = state.observedAgent(byId: "ag-b") }, when: {
            first.rootAgents = [renamed("ag-a"), makeAgent(id: "ag-a2")]
        }))
        // Another agent in the same project.
        #expect(!invalidates({ _ = state.observedAgent(byId: "ag-a2") }, when: {
            first.rootAgents = [makeAgent(id: "ag-a"), makeAgent(id: "ag-a2")]
        }))
        // The pane's own agent.
        #expect(invalidates({ _ = state.observedAgent(byId: "ag-b") }, when: {
            second.rootAgents = [renamed("ag-b")]
        }))
        #expect(state.observedAgent(byId: "ag-b")?.name == "ag-b-renamed")
    }

    @Test func givenAnAgentNotDeliveredYetShouldPickItUpWhenItArrives() {
        let state = AppState(service: StubWorkspaceService())
        let project = makeProject(root: "/a", worktreeId: "wt-1", worktreeAgentIds: ["ag-wt"])
        state.projects = [project]

        #expect(state.observedAgent(byId: "ag-wt")?.id == "ag-wt")
        #expect(state.observedAgent(byId: "ag-new") == nil)
        #expect(invalidates({ _ = state.observedAgent(byId: "ag-new") }, when: {
            project.rootAgents = [makeAgent(id: "ag-new")]
        }))
        #expect(state.observedAgent(byId: "ag-new")?.id == "ag-new")
    }

    @Test func givenASelectionAlreadyAppliedShouldInvalidateNothingWhenAppliedAgain() {
        // The sidebar applies a click itself, in the same transaction as the selection;
        // ContentView's onChange then applies it again, which must cost no second body pass.
        let state = AppState(service: StubWorkspaceService())
        state.projects = [makeProject(root: "/a", agentIds: ["ag-a"]), makeProject(root: "/b", agentIds: ["ag-b"])]
        let registry = makeRegistry(state.projects)
        state.registry = registry
        let target = SidebarSelection.workspace(workspaceId(registry, forAgent: "ag-b"))

        let read = {
            _ = state.activeSidebarSelection
            _ = state.activeProjectRoot
            _ = registry.activeWorkspaceId
            _ = registry.workspacesByProject
        }
        #expect(invalidates(read, when: { state.applySidebarSelection(target) }))
        #expect(registry.activeWorkspaceId == workspaceId(registry, forAgent: "ag-b"))
        #expect(state.activeProjectRoot == "/b")

        #expect(!invalidates(read, when: { state.applySidebarSelection(target) }))
    }

    @Test func givenANonWorkspaceSelectionShouldClearTheActiveWorkspaceOnce() {
        let state = AppState(service: StubWorkspaceService())
        state.projects = [makeProject(root: "/a", agentIds: ["ag-a"])]
        let registry = makeRegistry(state.projects)
        state.registry = registry
        state.applySidebarSelection(.workspace(workspaceId(registry, forAgent: "ag-a")))

        state.applySidebarSelection(.project("/a"))
        #expect(registry.activeWorkspaceId == nil)
        #expect(!invalidates({ _ = registry.activeWorkspaceId }, when: { state.applySidebarSelection(.project("/a")) }))
    }
}
