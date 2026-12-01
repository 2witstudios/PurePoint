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
    private var waiters: [CheckedContinuation<Void, Never>] = []

    /// Loads started so far.
    var loads: Int { lock.withLock { started } }
    /// Loads started and not yet let through.
    var waiting: Int { lock.withLock { waiters.count } }

    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        await withCheckedContinuation { cont in
            lock.withLock {
                started += 1
                waiters.append(cont)
            }
        }
        return WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }

    /// Let every waiting load finish.
    func releaseAll() {
        let released = lock.withLock {
            let released = waiters
            waiters.removeAll()
            return released
        }
        for waiter in released { waiter.resume() }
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
