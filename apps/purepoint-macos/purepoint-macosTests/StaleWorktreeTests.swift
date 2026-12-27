import Foundation
import Observation
import Testing

@testable import PurePoint

// A worktree removed on its own machine must leave this app's sidebar, whether or not the status
// stream said so, and removing one that is already gone is not an error.

/// A machine's daemon with one project. Its status stream sends the first status and then nothing,
/// as a stream that went quiet does.
private final class QuietDaemon: @unchecked Sendable {
    static let root = "/srv/app"
    private let lock = NSLock()
    private var worktrees = ["wt-1", "wt-2"]
    private var refusal: String?
    private var counts: [String: Int] = [:]
    private var answering = 0
    private var mostAnswering = 0

    /// Statuses answered at once, at most.
    var overlap: Int { lock.withLock { mostAnswering } }
    func count(_ type: String) -> Int { lock.withLock { counts[type] ?? 0 } }
    func remove(_ id: String) { lock.withLock { worktrees.removeAll { $0 == id } } }
    func refuseRemoval(_ code: String) { lock.withLock { refusal = code } }

    /// The stream leaves out each agent's prompt; a status report doesn't.
    private func status(_ type: String, prompt: Bool) -> String {
        let entries = lock.withLock { worktrees }.map { id in
            let agent = #"{"id":"ag-\#(id)","name":"a","agentType":"claude","status":"running","startedAt":"1""#
                + (prompt ? #","prompt":"do it"}"# : "}")
            return #"{"id":"\#(id)","name":"\#(id)","path":"/w/\#(id)","branch":"pu/\#(id)","status":"active","#
                + #""createdAt":"1","agents":{"ag-\#(id)":\#(agent)}}"#
        }
        return #"{"type":"\#(type)","agents":[],"worktrees":[\#(entries.joined(separator: ","))]}"#
    }

    private func replies(to type: String) async -> [String] {
        switch type {
        case "inventory":
            return [#"{"type":"inventory","complete":true,"projects":[{"project_root":"\#(Self.root)","name":"app","available":true}]}"#]
        case "status":
            lock.withLock { answering += 1; mostAnswering = max(mostAnswering, answering) }
            defer { lock.withLock { answering -= 1 } }
            try? await Task.sleep(for: .milliseconds(30))
            return [status("status_report", prompt: true)]
        case "subscribe_status":
            return [#"{"type":"status_subscribed"}"#, status("status_event", prompt: false)]
        case "subscribe_projects":
            return [#"{"type":"projects_subscribed"}"#]
        case "delete_worktree_local":
            let code = lock.withLock { refusal } ?? "REFUSED"
            return [#"{"type":"error","code":"\#(code)","message":"refused"}"#]
        default:
            return [#"{"type":"error","code":"UNSUPPORTED","message":"no"}"#]
        }
    }

    var transport: InMemoryTransport {
        InMemoryTransport { server in
            let reader = DaemonLineReader(stream: server)
            let request = try JSONSerialization.jsonObject(with: try await reader.readLine()) as? [String: Any]
            let type = request?["type"] as? String ?? ""
            for line in await self.replies(to: type) { try await server.send(Data(line.utf8) + [0x0A]) }
            self.lock.withLock { self.counts[type, default: 0] += 1 }
            _ = try await reader.readLine()  // until the client closes it
        }
    }
}

/// Until the test's own time limit cancels it. A shorter limit here let a test go on, on a busy
/// machine, before the daemon had shown its first status.
@MainActor private func waitUntil(_ condition: () -> Bool) async throws {
    while !condition() {
        try await Task.sleep(for: .milliseconds(5))
    }
}

@Suite(.serialized)
@MainActor
struct StaleWorktreeTests {
    /// A connected machine whose project has shown the daemon's two worktrees.
    private func connected(
        _ daemon: QuietDaemon, app: AppState? = nil, refreshInterval: Duration = .seconds(3600)
    ) async throws -> (MachineState, ProjectState) {
        let machine = DaemonEndpoint.$transportOverride.withValue({ _ in daemon.transport }) {
            let machine = MachineState(
                machine: Machine(name: "studio", meshMemberId: "m-\(UUID())"), appState: app, registry: nil,
                snapshots: MachineCheckoutSnapshotStore(defaults: nil), refreshInterval: refreshInterval)
            machine.applyForTesting(.connected(.running))
            return machine
        }
        try await waitUntil { machine.projects.first?.worktrees.count == 2 }
        return (machine, try #require(machine.projects.first))
    }

    @Test(.timeLimit(.minutes(1))) func aWorktreeTheStreamNeverDroppedGoesWithTheNextRefresh() async throws {
        let daemon = QuietDaemon()
        let (machine, project) = try await connected(daemon, refreshInterval: .milliseconds(100))

        daemon.remove("wt-1")
        try await waitUntil { project.worktrees.map(\.id) == ["wt-2"] }

        #expect(project.worktrees.map(\.id) == ["wt-2"])
        machine.disconnect()
        #expect(daemon.overlap == 1)
        #expect(daemon.count("subscribe_status") == 1)
    }

    @Test(.timeLimit(.minutes(1))) func anUnchangedStatusPublishesNothing() async throws {
        let daemon = QuietDaemon()
        let (machine, project) = try await connected(daemon)
        nonisolated(unsafe) var published = false
        withObservationTracking {
            _ = (project.worktrees, project.rootAgents, project.hasLoadedWorktrees, project.worktreeMigrationMessage)
        } onChange: {
            published = true
        }

        await project.pollStatus()

        #expect(daemon.count("status") == 1)
        #expect(!published)
        machine.disconnect()
    }

    @Test(.timeLimit(.minutes(1))) func aProjectNotWatchedIsNotAsked() async throws {
        let daemon = QuietDaemon()
        let (machine, project) = try await connected(daemon)
        machine.disconnect()
        #expect(project.isUnavailable)

        await project.pollStatus()

        #expect(daemon.count("status") == 0)
    }

    @Test(.timeLimit(.minutes(1))) func removingAWorktreeAlreadyGoneDropsItWithNoError() async throws {
        let daemon = QuietDaemon()
        let app = AppState(followsLocalDaemon: false)
        let (machine, project) = try await connected(daemon, app: app)
        daemon.remove("wt-1")
        daemon.refuseRemoval("WORKTREE_NOT_FOUND")

        project.deleteWorktree("wt-1", localOnly: true)
        try await waitUntil { daemon.count("status") == 1 && !project.isRefreshing }

        #expect(project.worktrees.map(\.id) == ["wt-2"])
        #expect(daemon.count("status") == 1)
        #expect(app.toast == nil)
        machine.disconnect()
    }

    @Test(.timeLimit(.minutes(1))) func anyOtherRefusedRemovalIsShown() async throws {
        let daemon = QuietDaemon()
        let app = AppState(followsLocalDaemon: false)
        let (machine, project) = try await connected(daemon, app: app)
        daemon.refuseRemoval("WORKTREE_BUSY")

        project.deleteWorktree("wt-1", localOnly: true)
        try await waitUntil { project.answeredRequests == 1 }

        #expect(project.worktrees.map(\.id) == ["wt-1", "wt-2"])
        #expect(app.toast != nil)
        machine.disconnect()
    }
}
