import Foundation
import Testing

@testable import PurePoint

// The manifest is rewritten many times a second while agents work, and each write asks the
// project to refresh. Refreshes coalesce: a load in flight is never cancelled for a newer one
// (that tore its daemon connection down and surfaced the teardown as an error), and exactly
// one more load follows it.

/// A workspace service whose loads each wait until the test lets them finish.
private final class GatedWorkspaceService: WorkspaceService, @unchecked Sendable {
    private let lock = NSLock()
    private var started = 0
    private var waiters: [CheckedContinuation<Void, Error>] = []

    /// Loads started so far.
    var loads: Int { lock.withLock { started } }
    /// Loads started and not yet let through.
    var waiting: Int { lock.withLock { waiters.count } }

    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Void, Error>) in
            lock.withLock {
                started += 1
                waiters.append(cont)
            }
        }
        return WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }

    /// Let every waiting load finish.
    func releaseAll(throwing error: Error? = nil) {
        let released = lock.withLock {
            let released = waiters
            waiters.removeAll()
            return released
        }
        for waiter in released {
            if let error {
                waiter.resume(throwing: error)
            } else {
                waiter.resume()
            }
        }
    }
}

@MainActor private func waitUntil(_ condition: () -> Bool) async {
    let deadline = ContinuousClock.now + .seconds(10)
    while !condition(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(5))
    }
}

/// Give a finished load's task the chance to start another one, if it wrongly would.
@MainActor private func settle() async {
    for _ in 0..<5 { await Task.yield() }
    try? await Task.sleep(for: .milliseconds(50))
}

@MainActor private func makeProject(service: GatedWorkspaceService, app: AppState) -> ProjectState {
    let project = ProjectState(
        projectRoot: "/tmp/pu-refresh", service: service, registry: nil, endpoint: .machine(UUID()),
        host: UnavailableProjectHost())
    project.appState = app
    return project
}

@Suite(.serialized)
@MainActor
struct ProjectRefreshTests {

    @Test func rapidRefreshesCoalesceIntoTheCurrentLoadAndOneMore() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)

        project.refresh()
        project.refresh()
        project.refresh()

        await waitUntil { service.waiting == 1 }
        #expect(service.loads == 1)

        service.releaseAll()
        await waitUntil { service.loads == 2 && service.waiting == 1 }
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
        await settle()

        #expect(service.loads == 2)
        #expect(!project.isRefreshing)
        #expect(app.toast == nil)
    }

    @Test func aRefreshAfterTheLastLoadFinishedStartsAtOnce() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)

        project.refresh()
        await waitUntil { service.waiting == 1 }
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
        await settle()
        #expect(service.loads == 1)

        project.refresh()
        await waitUntil { service.loads == 2 }
        service.releaseAll()
        await waitUntil { !project.isRefreshing }

        #expect(service.loads == 2)
    }

    @Test func givenVersionOneProjectRefreshShowsMigrationUntilStatusSucceeds() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        #expect(project.worktreeMigrationMessage == nil)

        project.refresh()
        await waitUntil { service.waiting == 1 }
        service.releaseAll(throwing: DaemonWorkspaceError.manifestMigrationRequired("version 1"))
        await waitUntil { !project.isRefreshing }
        #expect(project.worktreeMigrationMessage == "version 1")
        let row = SidebarTree.projectRow(project)
        #expect(row.presentation(isExpanded: false).warning == "Worktree migration required")
        // Convert… heads the project's menu only while the migration is required.
        let menu = SidebarMenus.contextMenu(for: row)
        guard case .action("Convert\u{2026}", .convertProject(checkout: _), true, _)? = menu.first else {
            Issue.record("expected Convert… first in the project's menu")
            return
        }

        project.refresh()
        await waitUntil { service.waiting == 1 }
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
        #expect(project.hasLoadedWorktrees)
        #expect(project.worktreeMigrationMessage == nil)
        #expect(row.presentation(isExpanded: false).warning == nil)
        #expect(
            !SidebarMenus.contextMenu(for: row).contains {
                if case .action(_, .convertProject(checkout: _), _, _) = $0 { true } else { false }
            })
    }

    @Test func givenAMigrationPreviewShouldConfirmItsWorktreesAndBackup() {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        let worktree = WorktreeMigration.Worktree(worktreeId: "wt-1", branch: "pu/a")
        let preview = { (count: Int) in
            WorktreeMigration.Report(
                applied: false, alreadyMigrated: false, backup: "/p/.pu/manifest.v1.json.bak",
                worktrees: Array(repeating: worktree, count: count))
        }

        let two = SidebarConfirmation.convertProject(project, preview: preview(2))
        #expect(two.title == "Convert worktrees for \(project.projectName)?")
        #expect(
            two.message
                == "PurePoint will convert 2 worktrees on Machine to the current format. "
                + "The original manifest is kept as a backup at /p/.pu/manifest.v1.json.bak.")
        #expect(two.confirmTitle == "Convert" && two.cancels)
        let one = SidebarConfirmation.convertProject(project, preview: preview(1))
        #expect(one.message.contains("convert 1 worktree on"))
        #expect(
            SidebarConfirmation.convertProject(project, preview: preview(0)).message
                .hasPrefix("PurePoint will convert this project's manifest on Machine"))

        let notice = SidebarConfirmation.convertedProject(project)
        #expect(!notice.cancels && notice.message.contains("Relaunch PurePoint on Machine once"))
    }

    @Test func givenAWorktreeMigrationReplyShouldDecodeIt() throws {
        let json = #"""
            {"type":"worktree_migration","project_root":"/p","report":{"applied":true,"alreadyMigrated":false,
            "backup":"/p/.pu/manifest.v1.json.bak","worktrees":[{"worktreeId":"wt-1","branch":"pu/a","previousBase":"main",
            "parentWorktreeId":null,"disposition":"unmatched_base"}]},"recovery_needed":true}
            """#
        guard case .worktreeMigration(let reply) = try JSONDecoder().decode(DaemonResponse.self, from: Data(json.utf8))
        else {
            Issue.record("expected worktreeMigration")
            return
        }
        #expect(reply.projectRoot == "/p" && reply.recoveryNeeded && reply.report.applied)
        #expect(reply.report.worktrees == [WorktreeMigration.Worktree(worktreeId: "wt-1", branch: "pu/a")])
    }

    @Test func stoppingDropsTheQueuedRefresh() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)

        project.refresh()
        project.refresh()
        await waitUntil { service.waiting == 1 }

        project.stopWatching()
        service.releaseAll()
        await settle()

        // The cancelled load does not run the queued one.
        #expect(service.loads == 1)
        #expect(!project.isRefreshing)

        // Nor does it leave a stale flag that would swallow the next refresh.
        project.refresh()
        await waitUntil { service.loads == 2 }
        #expect(service.loads == 2)
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
    }
}

#if os(macOS)
// A manifest write used to ask for a status load every time, even though the status stream had
// already pushed the same state. While the stream is live a write loads nothing when a status
// event comes with it, and loads once when none does (another process wrote the file); with the
// stream down, it falls back to the load.
@Suite(.serialized)
@MainActor
struct ManifestWriteRefreshTests {

    @Test func givenNoLiveStatusStreamAManifestWriteLoadsStatus() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        #expect(!project.isStatusStreamLive)

        project.manifestDidChange()

        await waitUntil { service.waiting == 1 }
        #expect(service.loads == 1)
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
    }

    /// Dropping a saved workspace can't be undone, so only its machine's live inventory may.
    @Test(arguments: [true, false])
    func aBrowserInAMissingWorktreeIsDroppedOnlyOnALiveInventory(live: Bool) {
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in [] })
        let project = ProjectState(
            projectRoot: "/tmp/pu-gone", service: GatedWorkspaceService(), registry: registry, endpoint: .machine(UUID()),
            host: UnavailableProjectHost())
        project.reportsLiveInventory = { live }
        var saved = Workspace.adopting(agentId: "ag-a", container: .worktree("wt-1"))
        saved.setContent(.browser(tabId: "T-1", url: nil), forSurface: 0)
        registry.registerRemoteProject(project.projectId, restored: [saved], save: { _, _ in })

        project.applyStatusEvent(rootAgents: [], worktrees: [])

        #expect(registry.workspaces(forProject: project.projectId).isEmpty == live)
    }

    /// Loading, offline, reconnecting and adopting a layout must not drop anything; the next live
    /// status decides, and what it drops is saved once.
    @Test func aSavedBrowserIsDroppedOnlyByALiveStatus() {
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in [] })
        let project = ProjectState(
            projectRoot: "/tmp/pu-lifecycle", service: GatedWorkspaceService(), registry: registry,
            endpoint: .machine(UUID()), host: UnavailableProjectHost())
        var live = true
        project.reportsLiveInventory = { live }
        let id = project.projectId
        func left(_ agentId: String, _ worktree: String) -> Workspace {
            var saved = Workspace.adopting(agentId: agentId, container: .worktree(worktree))
            saved.setContent(.browser(tabId: "T-1", url: nil), forSurface: 0)
            return saved
        }
        func worktree(_ id: String) -> WorktreeModel {
            WorktreeModel(id: id, name: id, path: "/tmp/" + id, branch: "pu/" + id, status: "active", agents: [])
        }
        var shown: [String] { registry.workspaces(forProject: id).map(\.id) }
        var saves: [[String]] = []
        registry.registerRemoteProject(id, restored: [left("ag-old", "wt-old")]) { workspaces, _ in
            saves.append(workspaces.map(\.id))
        }

        // Loading: an agent tab is closed before any status.
        project.removeAndKillAgent("ag-x")
        #expect(shown == ["ws-ag-old"])

        // Online: a status that lists it, then the machine goes away and a stale status is applied.
        project.applyStatusEvent(rootAgents: [], worktrees: [worktree("wt-old")])
        live = false
        project.applyStatusEvent(rootAgents: [], worktrees: [])
        #expect(shown == ["ws-ag-old"])

        // Back online, before a new status: another Mac's layout names a worktree not seen here.
        live = true
        registry.adoptExternalLayout(id, workspaces: [left("ag-old", "wt-old"), left("ag-new", "wt-new")])
        project.removeAndKillAgent("ag-z")
        #expect(shown == ["ws-ag-old", "ws-ag-new"])
        registry.saveAll()
        #expect(saves.isEmpty)

        project.applyStatusEvent(rootAgents: [], worktrees: [worktree("wt-new")])
        registry.saveAll()
        project.applyStatusEvent(rootAgents: [], worktrees: [worktree("wt-new")])
        registry.saveAll()
        #expect(shown == ["ws-ag-new"])
        #expect(saves == [["ws-ag-new"]])
        registry.forgetProject(id)
    }

    #if os(macOS)
    @Test func aMachineReportsALiveInventoryOnlyOnlineLoadedAndReachedDirectly() {
        func known(online: Bool = true, loaded: Bool = true, ssh: Bool = false, state: String = "ok", route: String?) -> Bool {
            MachineState.reportsLiveInventory(
                online: online, loaded: loaded, overSSH: ssh,
                entry: MeshDeviceCatalog.Entry(memberId: "m-a", state: state, route: route, since: 1))
        }
        #expect(known(route: "direct"))
        #expect(known(ssh: true, route: nil))
        #expect(!known(online: false, route: "direct"))
        #expect(!known(loaded: false, route: "direct"))
        #expect(!known(online: false, ssh: true, route: nil))
        #expect(!known(state: "unreachable", route: "direct"))
        #expect(!known(route: "hub"))
        #expect(!known(route: nil))
        #expect(!MachineState.reportsLiveInventory(online: true, loaded: true, overSSH: false, entry: nil))
    }
    #endif

    @Test func givenALiveStatusStreamAManifestWriteSendsNoSecondStatusRequest() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        project.applyStatusEvent(rootAgents: [], worktrees: [])
        #expect(project.isStatusStreamLive)

        // The daemon's own write: its status event came just before the file watcher fired.
        project.manifestDidChange()
        project.manifestDidChange()
        try? await Task.sleep(for: ProjectState.externalWriteGrace + .milliseconds(150))
        await settle()

        #expect(service.loads == 0)
        #expect(!project.isRefreshing)
    }

    @Test func givenALiveStatusStreamAStatusEventSoonAfterTheWriteSendsNoStatusRequest() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        project.applyStatusEvent(rootAgents: [], worktrees: [])
        try? await Task.sleep(for: ProjectState.externalWriteGrace + .milliseconds(100))

        project.manifestDidChange()
        try? await Task.sleep(for: .milliseconds(50))
        project.applyStatusEvent(rootAgents: [], worktrees: [])
        try? await Task.sleep(for: ProjectState.externalWriteGrace + .milliseconds(150))
        await settle()

        #expect(service.loads == 0)
    }

    @Test func givenALiveStatusStreamAWriteNoStatusEventFollowsLoadsStatusOnce() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        project.applyStatusEvent(rootAgents: [], worktrees: [])
        try? await Task.sleep(for: ProjectState.externalWriteGrace + .milliseconds(100))

        // Another process writes the manifest, twice, and the daemon says nothing.
        project.manifestDidChange()
        project.manifestDidChange()

        await waitUntil { service.waiting == 1 }
        #expect(service.loads == 1)
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
        await settle()
        #expect(service.loads == 1)
    }

    @Test func givenTheStatusStreamStoppedAManifestWriteLoadsStatusAgain() async {
        let service = GatedWorkspaceService()
        let app = AppState(service: service, followsLocalDaemon: false)
        let project = makeProject(service: service, app: app)
        project.applyStatusEvent(rootAgents: [], worktrees: [])

        project.stopWatching()
        #expect(!project.isStatusStreamLive)
        project.manifestDidChange()

        await waitUntil { service.waiting == 1 }
        #expect(service.loads == 1)
        service.releaseAll()
        await waitUntil { !project.isRefreshing }
    }
}
#endif
