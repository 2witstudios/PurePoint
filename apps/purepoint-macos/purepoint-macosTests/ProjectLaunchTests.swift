import Foundation
import Testing

@testable import PurePoint

/// Counts status loads.
private final class LoadCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    func increment() { lock.withLock { count += 1 } }
    var value: Int { lock.withLock { count } }
}

private let emptySnapshot = WorkspaceSnapshot(worktrees: [], rootAgents: [])

/// PERF-LAUNCH-1: a project opening asks for its status once.
struct ProjectFirstStatusTests {
    @Test func givenStatusStreamDeliversShouldNotLoadTheStatusAgain() async {
        // given
        let (stream, continuation) = AsyncStream<Void>.makeStream()
        let loads = LoadCounter()
        continuation.yield()
        continuation.finish()

        // when
        let outcome = await ProjectState.firstStatus(from: stream, fallbackAfter: .seconds(30)) {
            loads.increment()
            return emptySnapshot
        }

        // then
        guard case .streamed = outcome else {
            Issue.record("expected the streamed status, got \(outcome)")
            return
        }
        #expect(loads.value == 0)
    }

    @Test func givenSilentStatusStreamShouldLoadTheStatusOnceAfterTheFallback() async {
        // given: a stream the daemon never writes to (it cannot read the manifest)
        let (stream, continuation) = AsyncStream<Void>.makeStream()
        let loads = LoadCounter()

        // when
        let outcome = await ProjectState.firstStatus(from: stream, fallbackAfter: .milliseconds(20)) {
            loads.increment()
            return emptySnapshot
        }

        // then
        guard case .loaded = outcome else {
            Issue.record("expected a loaded status, got \(outcome)")
            return
        }
        #expect(loads.value == 1)
        continuation.finish()
    }

    @Test func givenStatusStreamEndingWithoutAnEventShouldLoadTheStatusAtOnce() async {
        // given: the subscription failed, so no event will come
        let (stream, continuation) = AsyncStream<Void>.makeStream()
        continuation.finish()
        let loads = LoadCounter()

        // when
        let started = ContinuousClock.now
        let outcome = await ProjectState.firstStatus(from: stream, fallbackAfter: .seconds(30)) {
            loads.increment()
            throw DaemonWorkspaceError.manifestMigrationRequired("migrate")
        }

        // then: the load reports why, without waiting out the fallback
        guard case .failed(let error) = outcome,
            case .manifestMigrationRequired? = error as? DaemonWorkspaceError
        else {
            Issue.record("expected the load's failure, got \(outcome)")
            return
        }
        #expect(loads.value == 1)
        // Well under the 30 s fallback, with room for a loaded CI host.
        #expect(ContinuousClock.now - started < .seconds(20))
    }
}

#if os(macOS)
/// Answers every status load with one fixed snapshot: the daemon reporting the project as
/// the last session left it.
private struct FixedWorkspaceService: WorkspaceService {
    let snapshot: WorkspaceSnapshot
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot { snapshot }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private func suspendedAgent(_ id: String) -> AgentModel {
    AgentModel(id: id, name: id, agentType: "claude", status: .running, prompt: "", startedAt: "", suspended: true)
}

/// A project directory as the daemon names it: real and with symlinks resolved.
private func makeProjectRoot() throws -> String {
    let url = FileManager.default.temporaryDirectory.appendingPathComponent("launch-" + UUID().uuidString)
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    return AppState.canonicalPath(url.path)
}

/// PERF-LAUNCH-1: the sidebar and last workspace are drawn from disk, then confirmed.
@MainActor @Suite(.serialized)
struct LaunchRestoreTests {
    /// The layout the last session saved for `root`: one workspace per agent.
    private func savedLayout(root: String, agents: [String]) -> [Workspace] {
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in [] })
        registry.reconcile(projectRoot: root, rootAgents: agents.map(suspendedAgent), worktrees: [])
        return registry.workspaces(forProject: root)
    }

    private func lastSession(_ root: String, agents: [String]) -> LaunchSnapshot.Project {
        LaunchSnapshot.Project(
            root: root,
            snapshot: WorkspaceSnapshot(worktrees: [], rootAgents: agents.map(suspendedAgent)),
            layout: LaunchSnapshot.Layout(
                workspaces: savedLayout(root: root, agents: agents),
                modifiedMs: WorkspacePersistence.localModifiedMs(projectRoot: root)))
    }

    private func makeApp(snapshot: WorkspaceSnapshot, loads: LoadCounter) -> (AppState, WorkspaceRegistry) {
        let app = AppState(
            service: FixedWorkspaceService(snapshot: snapshot), startProject: { _ in }, followsLocalDaemon: false)
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in
            loads.increment()
            return []
        })
        app.registry = registry
        return (app, registry)
    }

    @Test func givenLastSessionShouldDrawItsRowsAndLayoutWithoutReadingOrWritingOnMain() throws {
        // given
        let (first, second) = (try makeProjectRoot(), try makeProjectRoot())
        let diskReads = LoadCounter()
        let (app, registry) = makeApp(snapshot: WorkspaceSnapshot(worktrees: [], rootAgents: []), loads: diskReads)

        // when
        app.showLastSession([lastSession(second, agents: ["ag-b"]), lastSession(first, agents: ["ag-a1", "ag-a2"])])

        // then: rows in the daemon's order, each with its saved layout, marked provisional
        #expect(app.projects.map(\.projectRoot) == [second, first])
        #expect(app.projects.allSatisfy { $0.isProvisional })
        #expect(registry.workspaces(forProject: first).map(\.id) == savedLayout(root: first, agents: ["ag-a1", "ag-a2"]).map(\.id))
        #expect(app.agent(byId: "ag-a2") != nil)
        #expect(diskReads.value == 0)
        // Nothing is written while provisional, even after the selection moves.
        registry.activeWorkspaceId = registry.workspaces(forProject: first).first?.id
        #expect(!registry.hasPendingSave(projectRoot: first))
    }

    @Test func givenProvisionalProjectsOnQuitShouldWriteNoLayout() throws {
        // given: last session drawn from disk, then the selection moved
        let root = try makeProjectRoot()
        // Where the layout would be written, so only the fix keeps the file away.
        try FileManager.default.createDirectory(
            atPath: (root as NSString).appendingPathComponent(".pu"), withIntermediateDirectories: true)
        let (app, registry) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        app.showLastSession([lastSession(root, agents: ["ag-a1", "ag-a2"])])
        registry.activeWorkspaceId = registry.workspaces(forProject: root).last?.id

        // when: the app quits before the daemon confirmed the project
        registry.saveAll()

        // then: a layout derived from stale files is not persisted
        let layoutFile = (root as NSString).appendingPathComponent(".pu/workspaces.json")
        #expect(!FileManager.default.fileExists(atPath: layoutFile))
    }

    @Test func givenDaemonFirstStatusShouldConfirmTheRowsWithoutReorderingOrChangingTheSelection() async throws {
        // given: last session drawn, a workspace selected
        let (first, second) = (try makeProjectRoot(), try makeProjectRoot())
        let snapshot = WorkspaceSnapshot(worktrees: [], rootAgents: ["ag-a1", "ag-a2"].map(suspendedAgent))
        let (app, registry) = makeApp(snapshot: snapshot, loads: LoadCounter())
        app.showLastSession([lastSession(first, agents: ["ag-a1", "ag-a2"]), lastSession(second, agents: [])])
        let rows = app.projects.map { ObjectIdentifier($0) }
        let layout = registry.workspaces(forProject: first)
        let selected = layout.last?.id
        registry.activeWorkspaceId = selected

        // when: the daemon lists the same projects, then reports the first one's status
        app.applyLocalProjects([first, second])
        let project = try #require(app.projectState(forRoot: first))
        project.refresh()
        while project.isRefreshing { await Task.yield() }

        // then: the same rows in the same order, the same layout and selection, now current
        #expect(app.projects.map { ObjectIdentifier($0) } == rows)
        #expect(registry.workspaces(forProject: first) == layout)
        #expect(registry.activeWorkspaceId == selected)
        #expect(!project.isProvisional)
        #expect(app.projectState(forRoot: second)?.isProvisional == true)
    }

    @Test func givenWaitForTheLastSessionCancelledShouldReturnWithoutItBeingShown() async {
        // given: a launch that never shows the last session
        let (app, _) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        let waiter = Task { await app.untilLastSessionShown() }

        // when: the waiter gives up, as Point Guard does after its wait
        await Task.yield()
        waiter.cancel()

        // then: the wait ends, so work queued behind it can start
        let ended = await withTaskGroup(of: Bool.self) { group in
            group.addTask {
                await waiter.value
                return true
            }
            group.addTask {
                try? await Task.sleep(for: .seconds(5))
                return false
            }
            let first = await group.next() ?? false
            group.cancelAll()
            return first
        }
        #expect(ended)
    }

    @Test func givenDaemonThatNeverReportsShouldShowTheProjectAsNotConnectedUntilItDoes() async throws {
        // given: last session drawn, with a short wait for the daemon
        let root = try makeProjectRoot()
        let (app, _) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        app.showLastSession([lastSession(root, agents: ["ag-a"])])
        let project = try #require(app.projectState(forRoot: root))
        #expect(project.daemonWaitFailure == nil)
        project.showProvisional(nil, layout: nil, waitingAtMost: .milliseconds(20))

        // when: the daemon does not report the project in time
        let deadline = ContinuousClock.now + .seconds(5)
        while project.daemonWaitFailure == nil, ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(10)) }

        // then: not connected, with the reason, and still not trusted
        #expect(project.daemonWaitFailure != nil)
        #expect(project.isProvisional)

        // and once the daemon reports it, it is current
        project.refresh()
        while project.isRefreshing { await Task.yield() }
        #expect(project.daemonWaitFailure == nil)
        #expect(!project.isProvisional)
    }

    @Test func givenProjectAwaitingTheDaemonShouldSaySoOnItsRowAndDimItsAgents() async throws {
        // given
        let root = try makeProjectRoot()
        let (app, registry) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        app.showLastSession([lastSession(root, agents: ["ag-a"])])
        let project = try #require(app.projectState(forRoot: root))
        let workspace = try #require(registry.workspaces(forProject: root).first)

        // then: the row says it is waiting, and the agent's status is dimmed
        let waiting = SidebarNode(kind: .project(project), rowKey: "p").presentation(isExpanded: true)
        #expect(waiting.notes.contains { $0.text == "Waiting for daemon…" })
        let state = SidebarRenderState.workspace(workspace, in: project)
        #expect(state.isProvisional)
        let agentRow = SidebarNode(kind: .workspace(workspace), rowKey: "w", workspaceState: state)
            .presentation(isExpanded: true)
        #expect(agentRow.glyphIsDimmed)

        // when: the wait fails
        project.showProvisional(nil, layout: nil, waitingAtMost: .milliseconds(20))
        let deadline = ContinuousClock.now + .seconds(5)
        while project.daemonWaitFailure == nil, ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(10)) }

        // then: the row says not connected, with the reason in its tooltip
        let failed = SidebarNode(kind: .project(project), rowKey: "p").presentation(isExpanded: true)
        #expect(failed.warning == "Not connected")
        #expect(failed.tooltip?.contains(project.daemonWaitFailure ?? "-") == true)

        // and once confirmed, the agent's status is drawn normally
        project.refresh()
        while project.isRefreshing { await Task.yield() }
        #expect(!SidebarRenderState.workspace(workspace, in: project).isProvisional)
    }

    @Test func givenDaemonNotListingAProvisionalProjectShouldCloseIt() throws {
        // given: two projects drawn from the last session
        let (kept, dropped) = (try makeProjectRoot(), try makeProjectRoot())
        let (app, registry) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        app.showLastSession([lastSession(kept, agents: ["ag-k"]), lastSession(dropped, agents: ["ag-d"])])

        // when: the daemon lists only one of them
        app.applyLocalProjects([kept])

        // then: the other is closed and forgotten, the listed one stays where it was
        #expect(app.projects.map(\.projectRoot) == [kept])
        #expect(app.projectState(forRoot: dropped) == nil)
        #expect(!registry.isProvisional(dropped))
        #expect(registry.workspaces(forProject: dropped).isEmpty)
    }

    @Test func givenLayoutChangeWhileProvisionalShouldWriteItOnlyAfterTheDaemonConfirms() async throws {
        // given: last session drawn, then the selection moved
        let root = try makeProjectRoot()
        let layoutFile = (root as NSString).appendingPathComponent(".pu/workspaces.json")
        try FileManager.default.createDirectory(
            atPath: (root as NSString).appendingPathComponent(".pu"), withIntermediateDirectories: true)
        let snapshot = WorkspaceSnapshot(worktrees: [], rootAgents: ["ag-a1", "ag-a2"].map(suspendedAgent))
        let (app, registry) = makeApp(snapshot: snapshot, loads: LoadCounter())
        app.showLastSession([lastSession(root, agents: ["ag-a1", "ag-a2"])])
        registry.activeWorkspaceId = registry.workspaces(forProject: root).last?.id

        // then: held, not written, before the confirmation or on quit
        #expect(!registry.hasPendingSave(projectRoot: root))
        registry.saveAll()
        #expect(!FileManager.default.fileExists(atPath: layoutFile))

        // when: the daemon reports the project
        let project = try #require(app.projectState(forRoot: root))
        project.refresh()
        while project.isRefreshing { await Task.yield() }

        // then: the held save is scheduled, and written
        #expect(registry.hasPendingSave(projectRoot: root))
        registry.saveAll()
        #expect(FileManager.default.fileExists(atPath: layoutFile))
    }

    @Test func givenProvisionalProjectShouldNotCloseItsTabsPanesOrWorkspacesNorKillTheirAgents() throws {
        // given
        let root = try makeProjectRoot()
        let (app, registry) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        var killed: [String] = []
        registry.onCloseAgent = { _, agentId in killed.append(agentId) }
        app.showLastSession([lastSession(root, agents: ["ag-a1", "ag-a2", "ag-a3"])])
        let layout = registry.workspaces(forProject: root)
        let first = try #require(layout.first)
        let second = try #require(layout.dropFirst().first)
        let third = try #require(layout.last)
        let surface = try #require(first.surfaces.first?.surface.id)
        let leaf = try #require(second.panes.keys.first)

        // when: Cmd-W, closing a pane, closing a workspace
        registry.closeTab(workspaceId: first.id, surfaceId: surface)
        registry.closePane(workspaceId: second.id, leafId: leaf)
        registry.closeWorkspace(third.id)

        // then: nothing closed, nothing killed
        #expect(killed.isEmpty)
        #expect(registry.workspaces(forProject: root) == layout)
    }

    @Test func givenProvisionalProjectShouldNotBeDraggedToAnotherPlace() async throws {
        // given: two projects drawn from the last session, the second then confirmed
        let (first, second) = (try makeProjectRoot(), try makeProjectRoot())
        let (app, registry) = makeApp(snapshot: emptySnapshot, loads: LoadCounter())
        app.showLastSession([lastSession(first, agents: []), lastSession(second, agents: [])])
        let roots = SidebarTree.build(
            projects: app.projects, machines: [], workspacesByProject: registry.workspacesByProject)
        let drop = { (root: String, index: Int) in
            // A local project from a daemon without identity is its own project, keyed by root.
            SidebarTree.projectDrop(groupId: root, parent: nil, childIndex: index, roots: roots)
        }

        // then: neither moves while provisional
        #expect(drop(second, 0) == nil)
        #expect(drop(first, 2) == nil)

        // when: the daemon confirms the second one, it moves as before
        let confirmed = try #require(app.projectState(forRoot: second))
        confirmed.refresh()
        while confirmed.isRefreshing { await Task.yield() }
        #expect(drop(second, 0)?.before == first)
    }

    @Test func givenDaemonListsFirstShouldIgnoreTheLastSessionReadLater() throws {
        // given: the daemon answered before the disk read finished
        let root = try makeProjectRoot()
        let (app, _) = makeApp(snapshot: WorkspaceSnapshot(worktrees: [], rootAgents: []), loads: LoadCounter())
        app.applyLocalProjects([root])
        let opened = app.projects.map { ObjectIdentifier($0) }

        // when
        app.showLastSession([lastSession(root, agents: ["ag-a"])])

        // then: the daemon's rows are current; nothing provisional is shown over them
        #expect(app.projects.map { ObjectIdentifier($0) } == opened)
        #expect(app.projects.allSatisfy { !$0.isProvisional })
    }
}

/// PERF-LAUNCH-1: a row drawn before the daemon confirmed its project offers no daemon actions.
@MainActor
struct SidebarAwaitingDaemonMenuTests {
    @Test func givenRowAwaitingTheDaemonShouldDisableOnlyDaemonActions() {
        let entries: [SidebarMenuEntry] = [
            .action("Rename…", .renameWorkspace), .separator, .action("Kill Agent", .killWorkspace),
            .action("Remove Project…", .removeProject),
        ]
        #expect(
            SidebarMenus.awaitingDaemon(entries) == [
                // Renaming a workspace renames its agent through the daemon.
                .action("Rename…", .renameWorkspace, isEnabled: false), .separator,
                .action("Kill Agent", .killWorkspace, isEnabled: false),
                .action("Remove Project…", .removeProject, isEnabled: false),
            ])
    }
}
#endif
