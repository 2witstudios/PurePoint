import Foundation
import Testing

@testable import PurePoint

private struct RegistryStubService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private func agent(_ id: String) -> AgentModel {
    AgentModel(id: id, name: id, agentType: "claude", status: .running, prompt: "", startedAt: "")
}

@MainActor private func makeRegistry(root: String, agents: [String]) -> WorkspaceRegistry {
    let registry = WorkspaceRegistry()
    registry.reconcile(projectRoot: root, rootAgents: agents.map(agent), worktrees: [])
    return registry
}

@MainActor @Suite
struct WorkspaceRegistryTests {
    private let root = NSTemporaryDirectory() + "pp-registry-tests-" + UUID().uuidString

    @Test func removingAWorktreeDropsTheBrowserLeftOpenInIt() {
        let worktree = WorktreeModel(
            id: "wt-1", name: "wt-1", path: "/tmp/wt-1", branch: "pu/wt-1", status: "active", agents: [agent("ag-a")])
        let registry = WorkspaceRegistry()
        registry.reconcile(projectRoot: root, rootAgents: [], worktrees: [worktree])
        registry.newTab(workspaceId: "ws-ag-a", leafId: 0, content: .browser(tabId: "T-1", url: nil))
        var empty = worktree
        empty.agents = []
        registry.reconcile(projectRoot: root, rootAgents: [], worktrees: [empty], worktreesConfirmed: true)
        #expect(registry.workspaces(forProject: root).map(\.id) == ["ws-ag-a"])

        // Not reported by its machine just now (offline, loading, a snapshot): nothing is dropped.
        registry.reconcile(projectRoot: root, rootAgents: [], worktrees: [])
        #expect(registry.workspaces(forProject: root).map(\.id) == ["ws-ag-a"])

        registry.reconcile(projectRoot: root, rootAgents: [], worktrees: [], worktreesConfirmed: true)

        #expect(registry.workspaces(forProject: root).isEmpty)
    }

    @Test func removingAWorktreeKeepsATabWithUnsavedEdits() throws {
        let project = root + "-unsaved"
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in [] })
        let worktree = WorktreeModel(
            id: "wt-1", name: "wt-1", path: "/tmp/wt-1", branch: "pu/wt-1", status: "active", agents: [agent("ag-a")])
        registry.reconcile(projectRoot: project, rootAgents: [], worktrees: [worktree])
        let tab = try #require(registry.newTab(workspaceId: "ws-ag-a", leafId: 0, content: .file(path: "/tmp/wt-1/a.md")))
        let session = registry.fileTabs.session(workspaceId: "ws-ag-a", surfaceId: tab, initialPath: nil)
        session.editor.currentFile = EditorTab(
            id: "/tmp/wt-1/a.md", name: "a.md", content: "x", isDirty: true, lastModified: nil, isBinary: false,
            language: .plaintext)

        registry.reconcile(projectRoot: project, rootAgents: [], worktrees: [], worktreesConfirmed: true)

        #expect(registry.workspaces(forProject: project).map(\.id) == ["ws-ag-a"])
    }

    @Test func aDroppedWorkspaceIsSavedOnce() {
        let project = ProjectKey(machineId: UUID(), root: "/srv/app").id
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in [] })
        var gone = Workspace.adopting(agentId: "ag-gone", container: .worktree("wt-1"))
        gone.setContent(.browser(tabId: "T-1", url: nil), forSurface: 0)
        var saves: [[Workspace]] = []
        registry.registerRemoteProject(project, restored: [gone]) { workspaces, _ in saves.append(workspaces) }

        registry.reconcile(projectRoot: project, rootAgents: [], worktrees: [], worktreesConfirmed: true)
        registry.saveAll()
        registry.reconcile(projectRoot: project, rootAgents: [], worktrees: [], worktreesConfirmed: true)
        registry.saveAll()

        #expect(saves == [[]])
        registry.forgetProject(project)
    }

    @Test func aLayoutAdoptedInTheSamePassKeepsAWorktreeTheStatusDoesNotListYet() throws {
        let project = root + "-adopted-worktree"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        registry.saveAll()
        var theirs = Workspace.adopting(agentId: "ag-gone", container: .worktree("wt-new"))
        theirs.setContent(.browser(tabId: "T-1", url: nil), forSurface: 0)
        let ours = try #require(registry.workspace(id: "ws-ag-a"))
        try writeLayoutFromAnotherMac([ours, theirs], projectRoot: project)

        registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a")], worktrees: [], worktreesConfirmed: true)
        #expect(registry.workspaces(forProject: project).map(\.id) == ["ws-ag-a", "ws-ag-gone"])

        // Nothing new to adopt: this status is the later word.
        registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a")], worktrees: [], worktreesConfirmed: true)
        #expect(registry.workspaces(forProject: project).map(\.id) == ["ws-ag-a"])
    }

    // MARK: - Reservations

    @Test func pendingReservationDoesNotAdoptUnrelatedAgent() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.reserveSurface(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: 0)

        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-a"), agent("ag-x")], worktrees: [])

        #expect(registry.workspaces(forProject: root).map(\.id) == ["ws-ag-a"])
        #expect(registry.workspaceId(forAgent: "ag-x") == nil)
    }

    @Test func fulfillingByAgentIdPlacesTheBoundAgentNotTheFirstLiveOne() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        let newTab = registry.workspace(id: "ws-ag-a")!.focusedSurface!.id
        registry.reserveSurface(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: newTab)

        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-a"), agent("ag-x"), agent("ag-new")], worktrees: [])
        registry.fulfillReservation(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: newTab, agentId: "ag-new")

        #expect(registry.workspace(id: "ws-ag-a")?.surface(id: newTab)?.content == .agent("ag-new"))
        #expect(registry.workspaceId(forAgent: "ag-x") == "ws-ag-x")
        #expect(registry.workspaces(forProject: root).map(\.id) == ["ws-ag-a", "ws-ag-x"])
    }

    @Test func releasedReservationLetDeferredAgentsSurface() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.reserveSurface(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: 0)
        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-a"), agent("ag-x")], worktrees: [])

        registry.releaseReservation(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: 0)

        #expect(registry.workspaceId(forAgent: "ag-x") == "ws-ag-x")
    }

    @Test func givenNoSnapshotYetReleasingAPlaceholderRemovesOnlyItsEmptyWorkspace() throws {
        try FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(atPath: root) }
        let registry = WorkspaceRegistry()
        defer { registry.forgetProject(root) }
        let failed = try #require(registry.addReservedWorkspace(projectRoot: root, container: .projectRoot))
        let waiting = try #require(registry.addReservedWorkspace(projectRoot: root, container: .projectRoot))

        registry.releaseReservation(projectRoot: root, workspaceId: failed.workspace, surfaceId: failed.surface)

        #expect(registry.workspaces(forProject: root).map(\.id) == [waiting.workspace])
        #expect(registry.isReserved(workspaceId: waiting.workspace, surfaceId: waiting.surface))
    }

    // MARK: - setAgent

    @Test func bindingAnAgentRemovesItsOtherTabClaims() {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])
        registry.split(workspaceId: "ws-ag-b", leafId: 0, axis: .vertical)
        let newTab = registry.workspace(id: "ws-ag-b")!.focusedSurface!.id

        registry.setAgent("ag-a", workspaceId: "ws-ag-b", surfaceId: newTab)

        #expect(registry.workspaceId(forAgent: "ag-a") == "ws-ag-b")
        #expect(registry.workspace(id: "ws-ag-a") == nil)
        #expect(registry.workspace(id: "ws-ag-b")?.agentIds == ["ag-b", "ag-a"])
    }

    @Test func bindingAnAgentAlreadyInAnotherTabOfTheSameWorkspaceMovesIt() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        let newTab = registry.newTab(workspaceId: "ws-ag-a", leafId: 0)!

        registry.setAgent("ag-a", workspaceId: "ws-ag-a", surfaceId: newTab)

        let workspace = registry.workspace(id: "ws-ag-a")
        #expect(workspace?.agentIds == ["ag-a"])
        #expect(workspace?.surface(id: newTab)?.content == .agent("ag-a"))
        #expect(workspace?.tabCount == 1)
    }

    // MARK: - Tabs

    @Test func closingATabKillsOnlyItsAgent() {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])
        registry.setAgent("ag-b", workspaceId: "ws-ag-a", surfaceId: registry.newTab(workspaceId: "ws-ag-a", leafId: 0)!)
        var killed: [String] = []
        registry.onCloseAgent = { _, agentId in killed.append(agentId) }

        let tab = registry.workspace(id: "ws-ag-a")!.location(ofAgent: "ag-b")!.surfaceId
        registry.closeTab(workspaceId: "ws-ag-a", surfaceId: tab)

        #expect(killed == ["ag-b"])
        #expect(registry.workspace(id: "ws-ag-a")?.agentIds == ["ag-a"])
    }

    /// A tapped push or a new agent: its tab comes forward, not just its workspace.
    @Test func anAgentWaitedForShouldShowItsOwnTab() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])
        registry.setAgent("ag-b", workspaceId: "ws-ag-a", surfaceId: registry.newTab(workspaceId: "ws-ag-a", leafId: 0)!)
        let first = try #require(registry.workspace(id: "ws-ag-a")?.location(ofAgent: "ag-a"))
        registry.selectTab(workspaceId: "ws-ag-a", surfaceId: first.surfaceId)
        #expect(registry.workspace(id: "ws-ag-a")?.focusedAgentId == "ag-a")
        let app = AppState(startProject: { _ in }, followsLocalDaemon: false)
        app.selectWhenReady(agentId: "ag-b", machineId: nil)

        #expect(app.takePendingAgent(in: registry)?.workspaceId == "ws-ag-a")

        #expect(registry.workspace(id: "ws-ag-a")?.focusedAgentId == "ag-b")
    }

    @Test func closingTheLastTabDropsTheWorkspace() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.activeWorkspaceId = "ws-ag-a"
        var killed: [String] = []
        registry.onCloseAgent = { _, agentId in killed.append(agentId) }

        registry.closeTab(workspaceId: "ws-ag-a", surfaceId: 0)

        #expect(killed == ["ag-a"])
        #expect(registry.workspace(id: "ws-ag-a") == nil)
        #expect(registry.activeWorkspaceId == nil)
    }

    @Test func closingTheLastAgentTabKeepsAWorkspaceThatStillHasAFileTab() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.newTab(workspaceId: "ws-ag-a", leafId: 0, content: .file(path: "/tmp/x.md"))

        registry.closeTab(workspaceId: "ws-ag-a", surfaceId: 0)
        registry.reconcile(projectRoot: root, rootAgents: [], worktrees: [])

        #expect(registry.workspace(id: "ws-ag-a")?.panes[0]?.tabs.map(\.content) == [.file(path: "/tmp/x.md")])
    }

    @Test func closingTheLastAgentTabBesideAnEmptyTabDropsTheWorkspaceAtOnce() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.newTab(workspaceId: "ws-ag-a", leafId: 0)

        registry.closeTab(workspaceId: "ws-ag-a", surfaceId: 0)

        #expect(registry.workspace(id: "ws-ag-a") == nil)
    }

    @Test func anEmptyTabWaitingForASpawnKeepsItsWorkspace() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        let pending = registry.newTab(workspaceId: "ws-ag-a", leafId: 0)!
        registry.reserveSurface(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: pending)

        registry.closeTab(workspaceId: "ws-ag-a", surfaceId: 0)
        registry.reconcile(projectRoot: root, rootAgents: [], worktrees: [])
        registry.fulfillReservation(projectRoot: root, workspaceId: "ws-ag-a", surfaceId: pending, agentId: "ag-new")

        #expect(registry.workspace(id: "ws-ag-a")?.agentIds == ["ag-new"])
    }

    @Test func closingAWorkspaceKillsItsAgentsAndRemovesFileOnlyWorkspacesToo() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.newTab(workspaceId: "ws-ag-a", leafId: 0, content: .file(path: nil))
        var killed: [String] = []
        registry.onCloseAgent = { _, agentId in killed.append(agentId) }

        registry.closeWorkspace("ws-ag-a")

        #expect(killed == ["ag-a"])
        #expect(registry.workspace(id: "ws-ag-a") == nil)
    }

    @Test func fileTabSessionsLiveUntilTheirTabCloses() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        let fileTab = registry.newTab(workspaceId: "ws-ag-a", leafId: 0, content: .file(path: nil))!
        let session = registry.fileTabs.session(workspaceId: "ws-ag-a", surfaceId: fileTab, initialPath: nil)

        registry.selectTab(workspaceId: "ws-ag-a", surfaceId: 0)
        #expect(registry.fileTabs.existingSession(workspaceId: "ws-ag-a", surfaceId: fileTab) === session)

        registry.closeTab(workspaceId: "ws-ag-a", surfaceId: fileTab)
        #expect(registry.fileTabs.existingSession(workspaceId: "ws-ag-a", surfaceId: fileTab) == nil)
    }

    @Test func activatingAWorkspaceRecordsItInTheSavedLayout() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])
        registry.activeWorkspaceId = "ws-ag-b"
        registry.saveAll()

        let data = try Data(contentsOf: URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: root)))
        let document = try JSONDecoder().decode(PersistedWorkspaceDocument.self, from: data)
        #expect(document.activeWorkspaceId == "ws-ag-b")
        try? FileManager.default.removeItem(atPath: root)
    }

    @Test func closingAPaneKillsEveryAgentInItsTabs() {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b", "ag-c"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        let ws = registry.workspace(id: "ws-ag-a")!
        let newLeaf = ws.focusedLeafId
        registry.setAgent("ag-b", workspaceId: "ws-ag-a", surfaceId: ws.focusedSurface!.id)
        registry.setAgent("ag-c", workspaceId: "ws-ag-a", surfaceId: registry.newTab(workspaceId: "ws-ag-a", leafId: newLeaf)!)
        var killed: [String] = []
        registry.onCloseAgent = { _, agentId in killed.append(agentId) }

        registry.closePane(workspaceId: "ws-ag-a", leafId: newLeaf)

        #expect(Set(killed) == ["ag-b", "ag-c"])
        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 1)
    }

    // MARK: - Layout written by another Mac

    /// Write `workspaces` as another Mac reaching this project over the mesh would.
    private func writeLayoutFromAnotherMac(_ workspaces: [Workspace], projectRoot: String) throws {
        let path = WorkspacePersistence.filePath(projectRoot: projectRoot)
        try FileManager.default.createDirectory(
            atPath: (path as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        let data = try #require(WorkspacePersistence.documentData(workspaces, activeWorkspaceId: nil))
        // A distinct modification time, as a write from another process would have.
        Thread.sleep(forTimeInterval: 0.01)
        try data.write(to: URL(fileURLWithPath: path), options: .atomic)
    }

    @Test func givenAnotherMacSplitAPaneShouldPlaceItsNewAgentInThatPane() throws {
        let project = root + "-split"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        var theirs = try #require(registry.workspace(id: "ws-ag-a"))
        theirs.split(leafId: 0, axis: .vertical)
        let tab = try #require(theirs.focusedSurface).id
        try writeLayoutFromAnotherMac([theirs], projectRoot: project)

        var spawned = agent("ag-new")
        spawned.placement = SpawnPlacement(workspace: "ws-ag-a", surface: tab)
        registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a"), spawned], worktrees: [])

        #expect(registry.workspaces(forProject: project).map(\.id) == ["ws-ag-a"])
        #expect(registry.workspace(id: "ws-ag-a")?.surface(id: tab)?.content == .agent("ag-new"))
    }

    @Test func givenAnotherMacWroteTheLayoutASaveShouldAdoptItNotOverwriteIt() throws {
        let project = root + "-save"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        var theirs = try #require(registry.workspace(id: "ws-ag-a"))
        theirs.split(leafId: 0, axis: .vertical)
        try writeLayoutFromAnotherMac([theirs], projectRoot: project)
        let written = try Data(contentsOf: URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: project)))

        registry.saveAll()

        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 2)
        let onDisk = try Data(contentsOf: URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: project)))
        #expect(onDisk == written)
    }

    @Test func givenLayoutFileDeletedASaveShouldWriteItAgain() throws {
        let project = root + "-deleted"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        registry.saveAll()
        let path = WorkspacePersistence.filePath(projectRoot: project)
        try FileManager.default.removeItem(atPath: path)
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)

        registry.saveAll()

        let restored = try WorkspacePersistence.loadForRegistry(projectRoot: project)
        #expect(restored.first { $0.id == "ws-ag-a" }?.paneCount == 2)
    }

    @Test func givenAnotherMacChangedADifferentWorkspaceASaveShouldKeepBothChanges() throws {
        let project = root + "-merge"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a", "ag-b"])
        registry.saveAll()
        var theirs = registry.workspaces(forProject: project)
        let b = try #require(theirs.firstIndex { $0.id == "ws-ag-b" })
        theirs[b].split(leafId: 0, axis: .vertical)
        try writeLayoutFromAnotherMac(theirs, projectRoot: project)
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)

        registry.saveAll()  // conflicts, merges
        registry.saveAll()  // writes the merged layout

        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 2)
        #expect(registry.workspace(id: "ws-ag-b")?.paneCount == 2)
        let onDisk = try WorkspacePersistence.loadForRegistry(projectRoot: project)
        #expect(onDisk.map(\.paneCount) == [2, 2])
    }

    @Test func givenBothMacsChangedTheSameWorkspaceOneSaveShouldKeepThisMacsNewTabOnDisk() throws {
        let project = root + "-same"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        registry.saveAll()
        var theirs = registry.workspaces(forProject: project)
        theirs[0].split(leafId: 0, axis: .horizontal)
        try writeLayoutFromAnotherMac(theirs, projectRoot: project)
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        let tab = try #require(registry.workspace(id: "ws-ag-a")?.focusedSurface).id

        registry.saveNow(projectRoot: project)  // as a spawn does: conflicts, merges, writes

        #expect(registry.workspace(id: "ws-ag-a")?.surface(id: tab)?.content == .empty)
        let onDisk = try WorkspacePersistence.loadForRegistry(projectRoot: project)
        #expect(onDisk.first?.surface(id: tab)?.content == .empty)
        #expect(!registry.hasPendingSave(projectRoot: project))
    }

    @Test func givenAnotherMacsLayoutNamesAnAgentThisMacHasNotSeenYetItsTabShouldWaitForTheManifest() throws {
        let project = root + "-unseen"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        registry.saveAll()
        var theirs = try #require(registry.workspace(id: "ws-ag-a"))
        theirs.split(leafId: 0, axis: .vertical, content: .agent("ag-new"))
        try writeLayoutFromAnotherMac([theirs], projectRoot: project)

        registry.adoptLocalLayoutIfChanged(projectRoot: project)  // the file watcher, before the manifest

        #expect(registry.workspace(id: "ws-ag-a")?.agentIds == ["ag-a", "ag-new"])
        registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a"), agent("ag-new")], worktrees: [])
        #expect(registry.workspace(id: "ws-ag-a")?.agentIds == ["ag-a", "ag-new"])
        // A manifest without it means the agent exited: its tab goes.
        registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a")], worktrees: [])
        #expect(registry.workspace(id: "ws-ag-a")?.agentIds == ["ag-a"])
    }

    @Test func givenAnotherMacSplitsAgainBeforeTheManifestCatchesUpItsNewTabShouldSurvive() throws {
        let project = root + "-unseen-twice"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        registry.saveAll()
        var theirs = try #require(registry.workspace(id: "ws-ag-a"))
        theirs.split(leafId: 0, axis: .vertical, content: .agent("ag-z"))
        try writeLayoutFromAnotherMac([theirs], projectRoot: project)
        registry.adoptLocalLayoutIfChanged(projectRoot: project)
        // Before this Mac's manifest lists ag-z, the other Mac splits again for its next spawn.
        theirs.split(leafId: theirs.focusedLeafId, axis: .horizontal)
        let tab = try #require(theirs.focusedSurface).id
        try writeLayoutFromAnotherMac([theirs], projectRoot: project)

        registry.adoptLocalLayoutIfChanged(projectRoot: project)

        #expect(registry.workspace(id: "ws-ag-a")?.surface(id: tab)?.content == .empty)
        #expect(registry.workspace(id: "ws-ag-a")?.agentIds == ["ag-a", "ag-z"])
        #expect(!registry.hasPendingSave(projectRoot: project))
    }

    @Test func twoCheckoutsWithOneWorkspaceIdStayApart() throws {
        let (here, there) = (root + "-here", root + "-there")
        defer { for project in [here, there] { try? FileManager.default.removeItem(atPath: project) } }
        let shared = Workspace.adopting(agentId: "ag-a", container: .projectRoot, id: "ws-x")
        for project in [here, there] { try writeLayoutFromAnotherMac([shared], projectRoot: project) }
        let registry = WorkspaceRegistry()
        for project in [here, there] { registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a")], worktrees: []) }
        let second = try #require(registry.workspaces(forProject: there).first).id
        #expect(registry.workspaces(forProject: here).map(\.id) == ["ws-x"])
        #expect(second != "ws-x")
        #expect(registry.projectRoot(forWorkspace: "ws-x") == here)
        #expect(registry.projectRoot(forWorkspace: second) == there)

        // A change reaches only the one it is for, whose layout keeps the saved ID.
        registry.newTab(workspaceId: second, leafId: 0)
        registry.saveAll()
        #expect(registry.workspace(id: "ws-x")?.tabCount == 1)
        #expect(registry.workspace(id: second)?.tabCount == 2)
        let saved = try WorkspacePersistence.loadForRegistry(projectRoot: there)
        #expect(saved.map(\.id) == ["ws-x"])
        #expect(saved.map(\.tabCount) == [2])
        #expect(try WorkspacePersistence.loadForRegistry(projectRoot: here).map(\.tabCount) == [1])

        // Commands and other apps use the saved ID; the app's own stays the same through both.
        let answer = registry.answer(
            WorkspaceEvent(
                projectRoot: there, requestId: "r", caller: nil, workspace: "ws-x", command: .snapshot(all: true)),
            projectId: there)
        #expect(answer.snapshot?.id == "ws-x")
        #expect(answer.snapshot?.panes.first?.tabs.count == 2)
        try writeLayoutFromAnotherMac(
            [shared, .adopting(agentId: "ag-b", container: .projectRoot, id: "ws-y")], projectRoot: there)
        registry.reconcile(projectRoot: there, rootAgents: [agent("ag-a"), agent("ag-b")], worktrees: [])
        #expect(registry.workspaces(forProject: there).map(\.id) == [second, "ws-y"])
    }

    @Test func aSpawnRecordedUnderTheSavedIdLandsInItsTab() throws {
        let (here, there) = (root + "-placed-here", root + "-placed-there")
        defer { for project in [here, there] { try? FileManager.default.removeItem(atPath: project) } }
        let shared = Workspace.adopting(agentId: "ag-a", container: .projectRoot, id: "ws-x")
        for project in [here, there] { try writeLayoutFromAnotherMac([shared], projectRoot: project) }
        let registry = WorkspaceRegistry()
        for project in [here, there] { registry.reconcile(projectRoot: project, rootAgents: [agent("ag-a")], worktrees: []) }
        let second = try #require(registry.workspaces(forProject: there).first).id
        let tab = try #require(registry.newTab(workspaceId: second, leafId: 0))
        registry.reserveSurface(projectRoot: there, workspaceId: second, surfaceId: tab)

        var spawned = agent("ag-new")
        spawned.placement = SpawnPlacement(workspace: "ws-x", surface: tab)
        registry.reconcile(projectRoot: there, rootAgents: [agent("ag-a"), spawned], worktrees: [])

        #expect(registry.workspace(id: second)?.surface(id: tab)?.content == .agent("ag-new"))
        #expect(registry.workspaces(forProject: there).map(\.id) == [second])
        #expect(registry.workspaces(forProject: here).flatMap(\.agentIds) == ["ag-a"])
    }

    @Test func givenOwnSavesShouldNotBeMistakenForAnotherMacs() throws {
        let project = root + "-own"
        defer { try? FileManager.default.removeItem(atPath: project) }
        let registry = makeRegistry(root: project, agents: ["ag-a"])
        registry.saveAll()
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)

        registry.adoptLocalLayoutIfChanged(projectRoot: project)

        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 2)
    }

    // MARK: - Workspace commands

    private func event(
        _ command: WorkspaceCommand, caller: String? = nil, workspace: String? = nil
    ) -> WorkspaceEvent {
        WorkspaceEvent(projectRoot: root, requestId: "w1", caller: caller, workspace: workspace, command: command)
    }

    private func pageTabIds(_ pane: Pane?) -> [String] {
        (pane?.tabs ?? []).compactMap { tab -> String? in
            if case .browser(let tabId?, _) = tab.content { return tabId }
            return nil
        }
    }

    @Test func givenRoomShowPageShouldSplitRightOfTheCallersChatAndKeepFocus() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.now = { Date(timeIntervalSince1970: 1_000) }

        let answer = registry.answer(event(.showPage(browserTab: "T1"), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .applied)
        #expect(answer.message == "Opened the page as t1 in a new pane p1 to the right of your chat.")
        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.paneCount == 2)
        #expect(workspace.focusedLeafId == 0)
        let page = try #require(workspace.surface(id: 1))
        #expect(page.content == .browser(tabId: "T1", url: nil))
        #expect(page.openedBy == "ag-a")
        #expect(page.openedAtMs == 1_000_000)
        let snapshot = try #require(answer.snapshot)
        #expect(snapshot.panes.map(\.id) == [0, 1])
        #expect(snapshot.panes[1].tabs.first?.content == .page)
        #expect(snapshot.panes[1].tabs.first?.openedBy == "ag-a")
    }

    @Test func givenTheSamePageShownThreeTimesShouldKeepOneTab() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        let show = event(.showPage(browserTab: "T1"), caller: "ag-a")

        let answers = (0..<3).map { _ in registry.answer(show, projectId: root) }

        #expect(answers.map(\.outcome) == [.applied, .unchanged, .unchanged])
        #expect(answers[1].message == "Already open as t1 in p1.")
        #expect(registry.workspace(id: "ws-ag-a")?.tabCount == 2)
    }

    @Test func givenFourPagesShouldOpenOnePreviewPaneWithFourTabs() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let answers = ["T1", "T2", "T3", "T4"].map {
            registry.answer(event(.showPage(browserTab: $0), caller: "ag-a"), projectId: root)
        }

        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.paneCount == 2)
        #expect(pageTabIds(workspace.panes[1]) == ["T1", "T2", "T3", "T4"])
        #expect(workspace.panes[1]?.activeTab?.content == .browser(tabId: "T4", url: nil))
        #expect(workspace.panes[0]?.activeTab?.content == .agent("ag-a"))
        #expect(workspace.focusedLeafId == 0)
        #expect(answers[1].message == "Opened the page as t2 in p1, beside your other pages.")
    }

    @Test func showSimShouldOpenBesideTheChatOnceKeepingFocusAndShareThePagesPane() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let first = registry.answer(event(.showSim(simId: "S1"), caller: "ag-a"), projectId: root)
        #expect(first.outcome == .applied)
        #expect(first.message == "Opened the simulator as t1 in a new pane p1 to the right of your chat.")
        #expect(registry.workspace(id: "ws-ag-a")?.focusedLeafId == 0)
        let tab = try #require(first.snapshot?.panes.last?.tabs.first)
        #expect(tab.content == .simulator)
        #expect(tab.simId == "S1")

        // The pane learns the simulator's name; showing it again still finds it.
        registry.updateSimulator(workspaceId: "ws-ag-a", surfaceId: 1, simId: "S1", name: "iPhone 17")
        let again = registry.answer(event(.showSim(simId: "S1"), caller: "ag-a"), projectId: root)
        #expect(again.outcome == .unchanged)
        #expect(again.message == "Already open as t1 in p1.")

        _ = registry.answer(event(.showPage(browserTab: "T1"), caller: "ag-a"), projectId: root)
        _ = registry.answer(event(.showSim(simId: "S2"), caller: "ag-a"), projectId: root)
        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.paneCount == 2)
        #expect(workspace.panes[1]?.tabs.map(\.content) == [
            .simulator(simId: "S1", name: "iPhone 17"), .browser(tabId: "T1", url: nil), .simulator(simId: "S2", name: nil),
        ])
        #expect(workspace.focusedLeafId == 0)
    }

    private final class ShownSimulator: SimOnScreen {
        var hasEnded = false
        var holdsControl = false
        var tries = 0
        func tryAgain() { (hasEnded, tries) = (false, tries + 1) }
    }

    @Test func showSimShouldConnectAgainToOneWhoseStreamEnded() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        let show = event(.showSim(simId: "S1"), caller: "ag-a")
        _ = registry.answer(show, projectId: root)
        let shown = ShownSimulator()
        registry.simulatorAppeared(shown, workspaceId: "ws-ag-a", surfaceId: 1)
        #expect(registry.answer(show, projectId: root).outcome == .unchanged)
        #expect(shown.tries == 0)

        shown.hasEnded = true
        let again = registry.answer(show, projectId: root)
        #expect(again.outcome == .applied)
        #expect(again.message == "Already open as t1 in p1; connected to it again.")
        #expect(shown.tries == 1)
        #expect(registry.workspace(id: "ws-ag-a")?.tabCount == 2)
    }

    @Test func aShownPageShouldNotCoverASimulatorThePersonDrives() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        _ = registry.answer(event(.showSim(simId: "S1"), caller: "ag-a"), projectId: root)
        let shown = ShownSimulator()
        shown.holdsControl = true
        registry.simulatorAppeared(shown, workspaceId: "ws-ag-a", surfaceId: 1)
        let show = event(.showPage(browserTab: "T1"), caller: "ag-a")
        func inFront() -> Int? { registry.workspace(id: "ws-ag-a")?.panes[1]?.activeTabId }

        let opened = registry.answer(show, projectId: root)
        #expect(opened.outcome == .applied)
        #expect(
            opened.message
                == "Opened the page as t2 in p1, behind the simulator the person is driving. Ask them to look at it.")
        #expect(inFront() == 1)
        let again = registry.answer(show, projectId: root)
        #expect(again.outcome == .unchanged)
        #expect(
            again.message
                == "Already open as t2 in p1, behind the simulator the person is driving. Ask them to look at it.")
        #expect(inFront() == 1)

        // Handed back: a page comes forward as before.
        shown.holdsControl = false
        #expect(registry.answer(show, projectId: root).message == "Already open as t2 in p1; brought it forward.")
        #expect(inFront() == 2)
    }

    @Test func aSimulatorsTabMovedToAnotherPaneShouldStayKnown() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        let show = event(.showSim(simId: "S1"), caller: "ag-a")
        _ = registry.answer(show, projectId: root)
        let (before, after) = (ShownSimulator(), ShownSimulator())
        after.hasEnded = true
        registry.simulatorAppeared(before, workspaceId: "ws-ag-a", surfaceId: 1)
        registry.simulatorAppeared(after, workspaceId: "ws-ag-a", surfaceId: 1)
        registry.simulatorDisappeared(before, workspaceId: "ws-ag-a", surfaceId: 1)
        _ = registry.answer(show, projectId: root)
        #expect(after.tries == 1)
        #expect(before.tries == 0)
    }

    @Test func aSimulatorsAnswerShouldNotReplaceWhatTheTabShowsNow() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.newTab(workspaceId: "ws-ag-a", leafId: 0, content: .file(path: "/a"))
        registry.updateSimulator(workspaceId: "ws-ag-a", surfaceId: 1, simId: "S1", name: "iPhone 17")
        #expect(registry.workspace(id: "ws-ag-a")?.surface(id: 1)?.content == .file(path: "/a"))
    }

    @Test func givenThreePanesShowPageShouldAddATabBesideTheChatWithoutSplitting() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        registry.split(workspaceId: "ws-ag-a", leafId: 1, axis: .horizontal)

        let answer = registry.answer(event(.showPage(browserTab: "T1"), caller: "ag-a"), projectId: root)

        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.paneCount == 3)
        #expect(pageTabIds(workspace.panes[0]) == ["T1"])
        // The chat stays visible; the page waits behind it.
        #expect(workspace.panes[0]?.activeTab?.content == .agent("ag-a"))
        let tab = try #require(workspace.surfaces.first { $0.surface.content == .browser(tabId: "T1", url: nil) })
        #expect(
            answer.message
                == "Opened the page as t\(tab.surface.id) in p0, beside your chat; there is no room for another pane. "
                + "Ask the person to look at it, or select it with `pu tab select t\(tab.surface.id)`.")

        let again = registry.answer(event(.showPage(browserTab: "T1"), caller: "ag-a"), projectId: root)
        #expect(again.message == "Already open as t\(tab.surface.id) in p0; brought it forward.")
        #expect(registry.workspace(id: "ws-ag-a")?.panes[0]?.activeTabId == tab.surface.id)
    }

    @Test func givenANarrowWorkspaceShowPageShouldNotSplit() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.setContainerSize(CGSize(width: 800, height: 600), workspaceId: "ws-ag-a")

        _ = registry.answer(event(.showPage(browserTab: "T1"), caller: "ag-a"), projectId: root)

        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.paneCount == 1)
        #expect(pageTabIds(workspace.panes[0]) == ["T1"])
        #expect(workspace.panes[0]?.activeTab?.content == .agent("ag-a"))
    }

    @Test func givenASplitUnderTheMinimumShouldRefuseAndSuggestATab() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.setContainerSize(CGSize(width: 900, height: 600), workspaceId: "ws-ag-a")

        let answer = registry.answer(event(.splitPane(pane: nil, side: .right), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .refused)
        #expect(
            answer.message
                == "Splitting p0 would leave panes 450pt wide, under the 480pt minimum; open a tab in p0 instead.")
        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 1)
    }

    @Test func givenThreePanesAnAgentSplitShouldBeRefused() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .horizontal)

        let answer = registry.answer(event(.splitPane(pane: 0, side: .right), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .refused)
        #expect(answer.message == "This workspace already has 3 panes; open a tab in one of them instead.")
    }

    @Test func givenAnAgentSplitShouldKeepThePersonsFocus() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let answer = registry.answer(event(.splitPane(pane: nil, side: .below), caller: "ag-a"), projectId: root)

        #expect(answer.message == "Split p0; new empty pane p1 is below.")
        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.paneCount == 2)
        #expect(workspace.focusedLeafId == 0)
    }

    @Test func givenACallerShouldActOnItsOwnWorkspaceNotTheOneOnScreen() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])
        registry.activeWorkspaceId = "ws-ag-a"

        let answer = registry.answer(event(.splitPane(pane: nil, side: .right), caller: "ag-b"), projectId: root)

        #expect(registry.workspace(id: "ws-ag-b")?.paneCount == 2)
        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 1)
        let snapshot = try #require(answer.snapshot)
        #expect(snapshot.id == "ws-ag-b")
        #expect(snapshot.onScreen == false)
        #expect(snapshot.personIn == "ag-a")
        #expect(registry.activeWorkspaceId == "ws-ag-a")
    }

    @Test func givenNoCallerShouldActOnTheWorkspaceOnScreen() {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])
        registry.activeWorkspaceId = "ws-ag-b"

        let answer = registry.answer(event(.snapshot(all: true)), projectId: root)

        #expect(answer.outcome == .unchanged)
        #expect(answer.snapshot?.id == "ws-ag-b")
        #expect(answer.snapshot?.onScreen == true)
        #expect(answer.snapshot?.personIn == nil)
        #expect(answer.others.map(\.id) == ["ws-ag-a"])
    }

    @Test func givenAnUnknownWorkspaceOrPaneShouldAnswerNotFound() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let workspace = registry.answer(event(.snapshot(all: false), workspace: "ws-nope"), projectId: root)
        let pane = registry.answer(event(.closePane(pane: 9), caller: "ag-a"), projectId: root)

        #expect(workspace.outcome == .notFound)
        #expect(workspace.message == "No workspace ws-nope.")
        #expect(pane.outcome == .notFound)
        #expect(pane.message == "No pane p9 in ag-a.")
    }

    @Test func givenATabShowingAnAgentCloseShouldRefuseRatherThanStopIt() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        var killed: [String] = []
        registry.onCloseAgent = { _, agentId in killed.append(agentId) }

        let answer = registry.answer(event(.closeTab(tab: 0), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .refused)
        #expect(killed.isEmpty)
        #expect(registry.workspace(id: "ws-ag-a") != nil)
    }

    @Test func givenOpenTabWithAnAgentShouldMoveItBesideTheChatAndKeepFocus() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a", "ag-b"])

        let answer = registry.answer(
            event(.openTab(pane: nil, newPane: nil, agentId: "ag-b"), caller: "ag-a"), projectId: root)

        #expect(answer.message == "Opened ag-b as t1 in p0.")
        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.panes[0]?.tabs.map(\.content) == [.agent("ag-a"), .agent("ag-b")])
        #expect(workspace.surface(id: 1)?.openedBy == "ag-a")
        #expect(registry.workspace(id: "ws-ag-b") == nil)
    }

    @Test func givenSelectTabShouldShowItWithoutMovingFocus() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        registry.newTab(workspaceId: "ws-ag-a", leafId: 1)
        registry.setFocus(workspaceId: "ws-ag-a", leafId: 0)

        let answer = registry.answer(event(.selectTab(tab: 1), caller: "ag-a"), projectId: root)

        #expect(answer.message == "Showing t1 in p1.")
        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        #expect(workspace.panes[1]?.activeTabId == 1)
        #expect(workspace.focusedLeafId == 0)
    }

    @Test func givenFocusPaneShouldMoveTheFocus() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)

        let left = registry.answer(event(.focusPane(pane: nil, direction: .left), caller: "ag-a"), projectId: root)
        let again = registry.answer(event(.focusPane(pane: 0, direction: nil), caller: "ag-a"), projectId: root)

        #expect(left.message == "Focused p0.")
        #expect(again.outcome == .unchanged)
        #expect(registry.workspace(id: "ws-ag-a")?.focusedLeafId == 0)
    }

    @Test func givenASnapshotShouldListPanesInReadingOrderWithTheirRegions() {
        // p0 over p2 on the left, p1 filling the right.
        let workspace = Workspace(
            id: "ws", container: .projectRoot,
            root: .split(
                axis: .vertical, ratio: 0.5,
                first: .split(axis: .horizontal, ratio: 0.5, first: .leaf(id: 0), second: .leaf(id: 2)),
                second: .leaf(id: 1)),
            focusedLeafId: 1, nextLeafId: 3)

        let snapshot = WorkspaceCommandSupport.snapshot(
            workspace, name: "fix", onScreen: true, personIn: nil, agentName: { _ in nil })

        #expect(workspace.root.allLeafIds == [0, 2, 1])
        #expect(snapshot.panes.map(\.id) == [0, 1, 2])
        #expect(snapshot.panes.map(\.x) == [0, 0.5, 0])
        #expect(snapshot.panes.map(\.y) == [0, 0, 0.5])
        #expect(snapshot.panes.map(\.width) == [0.5, 0.5, 0.5])
        #expect(snapshot.panes.map(\.height) == [0.5, 1, 0.5])
        #expect(snapshot.panes.map(\.focused) == [false, true, false])
        #expect(snapshot.panes[0].tabs.first?.content == .empty)
        #expect(snapshot.panes[0].tabs.first?.shown == true)
    }

    // MARK: - Answers that match the Windows app

    @Test func givenAPaneJustUnderTwiceTheMinimumASplitShouldBeRefusedInWholePoints() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.setContainerSize(CGSize(width: 959, height: 900), workspaceId: "ws-ag-a")

        let answer = registry.answer(event(.splitPane(pane: nil, side: .right), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .refused)
        #expect(
            answer.message
                == "Splitting p0 would leave panes 479pt wide, under the 480pt minimum; open a tab in p0 instead.")
    }

    @Test func givenASplitShouldRecordTheCallerAsTheOpenerOfItsEmptyTab() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.now = { Date(timeIntervalSince1970: 1_000) }

        _ = registry.answer(event(.splitPane(pane: nil, side: .right), caller: "ag-a"), projectId: root)

        let tab = try #require(registry.workspace(id: "ws-ag-a")?.panes[1]?.tabs.first)
        #expect(tab.openedBy == "ag-a")
        #expect(tab.openedAtMs == 1_000_000)
    }

    @Test func givenAnAgentTheProjectIsNotRunningOpenTabShouldAnswerNotFound() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let answer = registry.answer(
            event(.openTab(pane: nil, newPane: nil, agentId: "ag-gone"), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .notFound)
        #expect(answer.message == "No agent ag-gone.")
        #expect(registry.workspace(id: "ws-ag-a")?.tabCount == 1)
    }

    @Test func givenAPanesOnlyTabMovingItToANewPaneShouldChangeNothing() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let answer = registry.answer(
            event(.moveTab(tab: 0, toPane: nil, index: nil, newPane: .right), caller: "ag-a"), projectId: root)

        #expect(answer.outcome == .unchanged)
        #expect(answer.message == "t0 is the only tab in p0; it already has a pane of its own.")
        #expect(registry.workspace(id: "ws-ag-a")?.paneCount == 1)
    }

    @Test func givenTheChatIsNotTheShownTabShowPageShouldStillAddThePageUnselected() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        registry.split(workspaceId: "ws-ag-a", leafId: 1, axis: .horizontal)
        registry.setFocus(workspaceId: "ws-ag-a", leafId: 0)
        _ = registry.answer(event(.openTab(pane: 0, newPane: nil, agentId: nil), caller: "ag-a"), projectId: root)
        let shown = registry.workspace(id: "ws-ag-a")?.panes[0]?.activeTabId

        let answer = registry.answer(event(.showPage(browserTab: "T1"), caller: "ag-a"), projectId: root)

        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        let page = try #require(workspace.surfaces.first { $0.surface.content == .browser(tabId: "T1", url: nil) })
        #expect(page.leafId == 0)
        #expect(workspace.panes[0]?.activeTabId == shown)
        #expect(
            answer.message
                == "Opened the page as t\(page.surface.id) in p0, beside your chat; there is no room for another pane. "
                + "Ask the person to look at it, or select it with `pu tab select t\(page.surface.id)`.")
    }

    @Test func givenNoChatInTheWorkspaceShowPageWithoutRoomShouldSelectThePage() throws {
        let registry = makeRegistry(root: root, agents: ["ag-a"])
        registry.activeWorkspaceId = "ws-ag-a"
        registry.split(workspaceId: "ws-ag-a", leafId: 0, axis: .vertical)
        registry.split(workspaceId: "ws-ag-a", leafId: 1, axis: .horizontal)
        registry.setFocus(workspaceId: "ws-ag-a", leafId: 1)

        let answer = registry.answer(event(.showPage(browserTab: "T1")), projectId: root)

        let workspace = try #require(registry.workspace(id: "ws-ag-a"))
        let page = try #require(workspace.surfaces.first { $0.surface.content == .browser(tabId: "T1", url: nil) })
        #expect(page.leafId == 1)
        #expect(workspace.panes[1]?.activeTabId == page.surface.id)
        #expect(answer.message == "Opened the page as t\(page.surface.id) in p1.")
    }

    @Test func givenNotFoundAnswersShouldNameTheWorkspaceOrAskForAnId() {
        let registry = makeRegistry(root: root, agents: ["ag-a"])

        let tab = registry.answer(event(.selectTab(tab: 9), caller: "ag-a"), projectId: root)
        registry.activeWorkspaceId = nil
        let noneOnScreen = registry.answer(event(.snapshot(all: false)), projectId: root)

        #expect(tab.outcome == .notFound)
        #expect(tab.message == "No tab t9 in ag-a.")
        #expect(noneOnScreen.outcome == .notFound)
        #expect(noneOnScreen.message == "No workspace of this project is on screen; name one with its id.")
    }

    @Test func givenAWorkspaceCommandTheAppCannotReadShouldFindItsRequestId() {
        let unreadable = Data(
            #"{"type":"workspace_event","project_root":"/p","request_id":"rq-1","command":{"kind":"teleport"}}"#.utf8)

        #expect(DaemonWorkspaceSubscription.unreadableRequestId(unreadable) == "rq-1")
        #expect(DaemonWorkspaceSubscription.unreadableRequestId(Data(#"{"type":"status_event"}"#.utf8)) == nil)
        #expect(DaemonWorkspaceSubscription.unreadableRequestId(Data("not json".utf8)) == nil)
        #expect(DaemonWorkspaceSubscription.notUnderstood.outcome == .notFound)
        #expect(
            DaemonWorkspaceSubscription.notUnderstood.message
                == "This PurePoint app does not understand that command; update the app.")
    }

    // MARK: - Pending workspace restore

    @Test func pendingWorkspaceSurvivesUntilItsProjectReconciles() {
        let registry = WorkspaceRegistry()
        let appState = AppState(service: RegistryStubService())
        appState.registry = registry
        // Appended directly: openProject would start a real daemon watcher.
        appState.projects.append(ProjectState(projectRoot: root, service: RegistryStubService(), registry: registry))
        appState.pendingSelectWorkspaceId = "ws-ag-a"

        #expect(appState.resolvePendingWorkspaceSelection() == nil)
        #expect(appState.pendingSelectWorkspaceId == "ws-ag-a")

        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-a")], worktrees: [])

        #expect(appState.resolvePendingWorkspaceSelection() == "ws-ag-a")
        #expect(appState.pendingSelectWorkspaceId == nil)
        withExtendedLifetime(registry) {}  // AppState.registry is weak
    }

    @Test func pendingWorkspaceClearsOnceAllProjectsReconciledWithoutIt() {
        let registry = WorkspaceRegistry()
        let appState = AppState(service: RegistryStubService())
        appState.registry = registry
        // Appended directly: openProject would start a real daemon watcher.
        appState.projects.append(ProjectState(projectRoot: root, service: RegistryStubService(), registry: registry))
        appState.pendingSelectWorkspaceId = "ws-gone"

        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-a")], worktrees: [])

        #expect(appState.resolvePendingWorkspaceSelection() == nil)
        #expect(appState.pendingSelectWorkspaceId == nil)
        withExtendedLifetime(registry) {}  // AppState.registry is weak
    }
}
