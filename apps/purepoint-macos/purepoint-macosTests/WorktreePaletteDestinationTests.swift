import Foundation
import Testing

@testable import PurePoint

// What the palette's two worktree actions create. Worktree creates at the project level wherever
// the selection is, so creating several in a row never nests them. Only Child Worktree uses the
// worktree the palette captured when it opened as the parent.

private struct PaletteDestinationStubService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

/// Answers every request with one fixed reply, and keeps each request line it was asked.
private final class RecordingTransport: DaemonTransport, @unchecked Sendable {
    private let reply: String
    private let lock = NSLock()
    private var received: [Data] = []

    init(reply: String) {
        self.reply = reply
    }

    /// The request lines received so far, in order.
    var requests: [Data] { lock.withLock { received } }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        RecordingStream(reply: reply) { [weak self] data in self?.record(data) }
    }

    private func record(_ data: Data) {
        lock.withLock { received.append(data) }
    }
}

private final class RecordingStream: DaemonByteStream, @unchecked Sendable {
    private let reply: String
    private let record: @Sendable (Data) -> Void

    init(reply: String, record: @escaping @Sendable (Data) -> Void) {
        self.reply = reply
        self.record = record
    }

    func send(_ data: Data) async throws { record(data) }
    func receive() async throws -> Data { Data(reply.utf8) + [0x0A] }
    func close() {}
}

@MainActor
private func waitUntil(_ condition: () -> Bool) async {
    let deadline = ContinuousClock.now + .seconds(10)
    while !condition(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(5))
    }
}

private let root = "/tmp/pu-palette-destination"
private let createdReply = #"{"type":"create_worktree_result","worktree_id":"wt-new"}"#

@Suite(.serialized)
@MainActor
struct WorktreePaletteDestinationTests {

    @MainActor
    private func makeProject() -> (project: ProjectState, app: AppState, transport: RecordingTransport) {
        let transport = RecordingTransport(reply: createdReply)
        let provider: DaemonEndpoint.TransportProvider = { _ in transport }
        let service = PaletteDestinationStubService()
        let project = DaemonEndpoint.$transportOverride.withValue(provider) {
            ProjectState(
                projectRoot: root, service: service, registry: nil,
                endpoint: .machine(UUID()), host: UnavailableProjectHost())
        }
        let app = AppState(service: service, followsLocalDaemon: false)
        project.appState = app
        project.retryDelay = .zero
        return (project, app, transport)
    }

    /// The one request the daemon was asked, as JSON.
    private func request(_ transport: RecordingTransport) throws -> [String: Any] {
        let line = try #require(transport.requests.first)
        return try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
    }

    @Test func thePaletteSaysWhereEachActionCreates() {
        let (project, _, _) = makeProject()
        project.worktrees = [
            WorktreeModel(
                id: "wt-parent", name: "feature", path: "\(root)/worktrees/wt-parent",
                branch: "pu/feature", status: "active", agents: [])
        ]

        let selected = project.worktreePaletteDestination(selection: .worktree("wt-parent", projectId: root))
        #expect(selected.parentId == "wt-parent")
        #expect(selected.subtitle == "Create in pu-palette-destination")
        #expect(selected.childSubtitle == "Create under pu/feature")

        // At the project level there is nothing to create a child under.
        let projectLevel = project.worktreePaletteDestination(selection: .project(root))
        #expect(projectLevel.parentId == nil)
        #expect(projectLevel.subtitle == "Create in pu-palette-destination")
        #expect(projectLevel.childSubtitle == nil)
    }

    @Test func choosingWorktreeInsideAWorktreeCreatesItAtTheProjectLevel() async throws {
        let (project, app, transport) = makeProject()

        project.handlePaletteResult(
            .createWorktree(name: "slice", nested: false),
            selection: .worktree("wt-parent", projectId: root), parentWorktreeId: "wt-parent",
            definitions: app.definitionsState)

        await waitUntil { !transport.requests.isEmpty }
        let request = try request(transport)
        #expect(transport.requests.count == 1)
        #expect(request["type"] as? String == "create_worktree")
        #expect(request["project_root"] as? String == root)
        #expect(request["name"] as? String == "slice")
        #expect(request["parent_worktree_id"] == nil)
    }

    @Test func choosingChildWorktreeCreatesItUnderTheSelectedWorktree() async throws {
        let (project, app, transport) = makeProject()

        project.handlePaletteResult(
            .createWorktree(name: "slice", nested: true),
            selection: .worktree("wt-parent", projectId: root), parentWorktreeId: "wt-parent",
            definitions: app.definitionsState)

        await waitUntil { !transport.requests.isEmpty }
        let request = try request(transport)
        #expect(transport.requests.count == 1)
        #expect(request["type"] as? String == "nested_worktree")
        #expect(request["parent_worktree_id"] as? String == "wt-parent")
        let inner = try #require(request["request"] as? [String: Any])
        #expect(inner["type"] as? String == "create_worktree")
        #expect(inner["name"] as? String == "slice")
    }
}
