import CoreGraphics
import Foundation
import Network
import Observation
import SwiftTerm
import Testing

@testable import PurePoint

// MARK: - In-memory fixture

/// One direction of an in-memory duplex stream.
private final class InMemoryPipe: @unchecked Sendable {
    private let lock = NSLock()
    private var chunks: [Data] = []
    private var finished = false
    private var waiter: CheckedContinuation<Data, Error>?

    func push(_ data: Data) {
        lock.lock()
        if let waiter {
            self.waiter = nil
            lock.unlock()
            waiter.resume(returning: data)
            return
        }
        chunks.append(data)
        lock.unlock()
    }

    func finish() {
        lock.lock()
        finished = true
        let waiter = self.waiter
        self.waiter = nil
        lock.unlock()
        waiter?.resume(throwing: DaemonClientError.eof)
    }

    func pull() async throws -> Data {
        try await withCheckedThrowingContinuation { cont in
            lock.lock()
            if !chunks.isEmpty {
                let chunk = chunks.removeFirst()
                lock.unlock()
                cont.resume(returning: chunk)
            } else if finished {
                lock.unlock()
                cont.resume(throwing: DaemonClientError.eof)
            } else {
                waiter = cont
                lock.unlock()
            }
        }
    }
}

/// One end of an in-memory duplex stream: what it sends, the other end receives.
final class InMemoryByteStream: DaemonByteStream {
    private let inbound: InMemoryPipe
    private let outbound: InMemoryPipe

    private init(inbound: InMemoryPipe, outbound: InMemoryPipe) {
        self.inbound = inbound
        self.outbound = outbound
    }

    static func pair() -> (InMemoryByteStream, InMemoryByteStream) {
        let a = InMemoryPipe()
        let b = InMemoryPipe()
        return (InMemoryByteStream(inbound: a, outbound: b), InMemoryByteStream(inbound: b, outbound: a))
    }

    func send(_ data: Data) async throws { outbound.push(data) }
    func receive() async throws -> Data { try await inbound.pull() }
    func close() {
        inbound.finish()
        outbound.finish()
    }
}

/// A transport whose every stream is served in-process by `serve`.
struct InMemoryTransport: DaemonTransport {
    let serve: @Sendable (InMemoryByteStream) async throws -> Void

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        let (client, server) = InMemoryByteStream.pair()
        Task { try? await serve(server) }
        return client
    }
}

/// Counts the streams a transport opened.
/// The one line a fake daemon read, shared with the test.
private final class LineBox: @unchecked Sendable {
    private let lock = NSLock()
    private var line: Data?
    func set(_ line: Data) { lock.withLock { self.line = line } }
    var value: Data? { lock.withLock { line } }
}

private final class OpenCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    func increment() -> Int { lock.withLock { count += 1; return count } }
    var value: Int { lock.withLock { count } }
}

/// A daemon that answers one `health` request with a health report, split across chunks the
/// way a socket may deliver it, followed by bytes past the newline that must be ignored.
private let healthDaemon: @Sendable (InMemoryByteStream) async throws -> Void = { server in
    let reader = DaemonLineReader(stream: server)
    let request = try await reader.readLine()
    let object = try JSONSerialization.jsonObject(with: request) as? [String: Any]
    guard object?["type"] as? String == "health" else {
        try await server.send(Data(#"{"type":"error","code":"BAD","message":"unexpected"}"#.utf8) + [0x0A])
        return
    }
    try await server.send(Data(#"{"type":"health_report","pid":42,"#.utf8))
    try await server.send(Data(#""uptime_seconds":7,"protocol_version":1,"agent_count":2}"#.utf8) + [0x0A])
    try await server.send(Data("trailing".utf8))
}

/// Run a blocking call on a plain thread, as GitService and remote hosts do.
private func offMain<T: Sendable>(_ body: @escaping @Sendable () throws -> T) async throws -> T {
    try await withCheckedThrowingContinuation { cont in
        DispatchQueue.global().async { cont.resume(with: Result { try body() }) }
    }
}

private func expectHealth(_ response: DaemonResponse) {
    guard case .healthReport(let pid, let uptime, let version, let count) = response else {
        Issue.record("expected healthReport, got \(response)")
        return
    }
    #expect(pid == 42)
    #expect(uptime == 7)
    #expect(version == 1)
    #expect(count == 2)
}

// MARK: - Framing

struct DaemonTransportTests {

    @Test func givenNestedWorktreeCreationShouldEncodeBothScopesAndNeverRetryItAfterSending() throws {
        let root = "/tmp/integration-project"
        let request = DaemonRequest.nestedWorktree(
            projectRoot: root, parentWorktreeId: "wt-parent",
            request: .createWorktree(projectRoot: root, name: "slice"))
        let data = try JSONEncoder().encode(request)
        let outer = try #require(JSONSerialization.jsonObject(with: data) as? [String: Any])
        let inner = try #require(outer["request"] as? [String: Any])

        #expect(outer["type"] as? String == "nested_worktree")
        #expect(outer["project_root"] as? String == root)
        #expect(outer["parent_worktree_id"] as? String == "wt-parent")
        #expect(inner["type"] as? String == "create_worktree")
        #expect(inner["project_root"] as? String == root)
        #expect(inner["name"] as? String == "slice")
        #expect(!request.isIdempotent)
    }

    @MainActor @Test(.timeLimit(.minutes(1)))
    func spawningFromAnExplicitTabBindsTheRequestedSurface() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("spawn-tabs-\(UUID())")
        let registry = WorkspaceRegistry()
        defer {
            registry.forgetProject(root.path)
            try? FileManager.default.removeItem(at: root)
        }
        let terminal = AgentModel(
            id: "ag-terminal", name: "Terminal", agentType: "terminal", status: .running, prompt: "", startedAt: "")
        let worktree = WorktreeModel(
            id: "wt-1", name: "Worktree", path: root.appendingPathComponent("worktree").path, branch: "pu/worktree",
            status: "active", agents: [terminal])
        registry.reconcile(projectRoot: root.path, rootAgents: [], worktrees: [worktree])
        let id = try #require(registry.workspaceId(forAgent: terminal.id))
        registry.split(workspaceId: id, leafId: 0, axis: .horizontal)
        let split = try #require(registry.workspace(id: id))
        let original = try #require(split.focusedSurface)
        let transport = InMemoryTransport { server in
            let line = try await DaemonLineReader(stream: server).readLine()
            let request = try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
            let placement = try #require(request["placement"] as? [String: Any])
            #expect(request["type"] as? String == "spawn")
            #expect(request["root"] == nil)  // A worktree spawn omits the root flag on the wire.
            #expect(request["worktree"] as? String == worktree.id)
            #expect(placement["workspace"] as? String == id)
            #expect(placement["surface"] as? Int == split.nextSurfaceId)
            let reply = #"{"type":"spawn_result","agent_id":"ag-chat","status":"running"}"#
            try await server.send(Data(reply.utf8) + [0x0A])
        }
        let project = DaemonEndpoint.$transportOverride.withValue({ _ in transport }) {
            ProjectState(
                projectRoot: root.path, service: DaemonWorkspaceService(), registry: registry,
                endpoint: .local, host: LocalProjectHost.shared)
        }
        let surfaceId = try #require(registry.newTab(workspaceId: id, leafId: split.focusedLeafId))
        project.spawnAgentForSurface(agent: "claude", prompt: "", workspaceId: id, surfaceId: surfaceId)

        // The spawn reply binds the reserved tab asynchronously. Wait for that registry update.
        let placements = Observations { registry.workspaceId(forAgent: "ag-chat") }
        let placedWorkspace = await placements.compactMap { $0 }.first { _ in true }
        #expect(placedWorkspace == id)
        let workspace = try #require(registry.workspace(id: id))
        #expect(workspace.panes[split.focusedLeafId]?.tabs.map(\.content) == [.empty, .agent("ag-chat")])
        #expect(workspace.surface(id: original.id)?.content == .empty)
        #expect(workspace.panes[0]?.activeTab?.content == .agent(terminal.id))
        #expect(registry.workspaces(forProject: root.path).map(\.id) == [id])
    }

    /// A tab in the project root's workspace spawns a root agent: the
    /// request names the project, sets `root`, carries no worktree, and passes a custom command.
    @MainActor @Test(.timeLimit(.minutes(1)))
    func spawningFromARootTabSendsARootAgentWithItsCommand() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("spawn-root-\(UUID())")
        let registry = WorkspaceRegistry()
        defer {
            registry.forgetProject(root.path)
            try? FileManager.default.removeItem(at: root)
        }
        let terminal = AgentModel(
            id: "ag-terminal", name: "Terminal", agentType: "terminal", status: .running, prompt: "", startedAt: "")
        registry.reconcile(projectRoot: root.path, rootAgents: [terminal], worktrees: [])
        let id = try #require(registry.workspaceId(forAgent: terminal.id))
        registry.split(workspaceId: id, leafId: 0, axis: .vertical)
        let split = try #require(registry.workspace(id: id))
        let transport = InMemoryTransport { server in
            let line = try await DaemonLineReader(stream: server).readLine()
            let request = try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
            #expect(request["type"] as? String == "spawn")
            #expect(request["project_root"] as? String == root.path)
            #expect(request["root"] as? Bool == true)
            #expect(request["worktree"] == nil)
            #expect(request["agent"] as? String == "terminal")
            #expect(request["name"] == nil)
            #expect(request["command"] as? String == "my-custom-agent")
            let reply = #"{"type":"spawn_result","agent_id":"ag-custom","status":"running"}"#
            try await server.send(Data(reply.utf8) + [0x0A])
        }
        let project = DaemonEndpoint.$transportOverride.withValue({ _ in transport }) {
            ProjectState(
                projectRoot: root.path, service: DaemonWorkspaceService(), registry: registry,
                endpoint: .local, host: LocalProjectHost.shared)
        }
        let surfaceId = try #require(registry.newTab(workspaceId: id, leafId: split.focusedLeafId))
        project.spawnAgentForSurface(
            agent: "terminal", prompt: "hello", workspaceId: id, surfaceId: surfaceId,
            command: "my-custom-agent")

        let placements = Observations { registry.workspaceId(forAgent: "ag-custom") }
        let placedWorkspace = await placements.compactMap { $0 }.first { _ in true }
        #expect(placedWorkspace == id)
    }

    @MainActor @Test(.timeLimit(.minutes(1)))
    func newAgentFromSelectedWorktreeWorkspaceKeepsItsOriginalTabs() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("separate-launch-\(UUID())")
        let registry = WorkspaceRegistry()
        defer {
            registry.forgetProject(root.path)
            try? FileManager.default.removeItem(at: root)
        }
        let agent = AgentModel(
            id: "ag-existing", name: "Existing Codex", agentType: "codex", status: .running,
            prompt: "", startedAt: "")
        let worktree = WorktreeModel(
            id: "wt-1", name: "Worktree", path: root.appendingPathComponent("worktree").path,
            branch: "pu/worktree", status: "active", agents: [agent])
        registry.reconcile(projectRoot: root.path, rootAgents: [], worktrees: [worktree])
        let id = try #require(registry.workspaceId(forAgent: agent.id))
        let original = try #require(registry.workspace(id: id))
        let requests = AsyncStream<Data>.makeStream()
        let transport = InMemoryTransport { server in
            let line = try await DaemonLineReader(stream: server).readLine()
            requests.continuation.yield(line)
            requests.continuation.finish()
            try await server.send(Data(#"{"type":"spawn_result","agent_id":"ag-new","status":"running"}"#.utf8) + [0x0A])
        }
        let project = DaemonEndpoint.$transportOverride.withValue({ _ in transport }) {
            ProjectState(
                projectRoot: root.path, service: DaemonWorkspaceService(), registry: registry,
                endpoint: .local, host: LocalProjectHost.shared)
        }
        project.createAgent(agent: "codex", prompt: "", selection: .workspace(id))
        var iterator = requests.stream.makeAsyncIterator()
        let line = try #require(await iterator.next())
        let request = try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
        #expect(request["type"] as? String == "spawn")
        #expect(request["worktree"] as? String == worktree.id)
        // The new agent gets a placeholder row of its own (PERF-AG-1), never a tab of the selection.
        let placement = try #require(request["placement"] as? [String: Any])
        let placeholderId = try #require(placement["workspace"] as? String)
        #expect(placeholderId != id)
        let spawned = AgentModel(
            id: "ag-new", name: "New Codex", agentType: "codex", status: .running,
            prompt: "", startedAt: "")
        let updated = WorktreeModel(
            id: worktree.id, name: worktree.name, path: worktree.path,
            branch: worktree.branch, status: worktree.status, agents: [agent, spawned])
        registry.reconcile(projectRoot: root.path, rootAgents: [], worktrees: [updated])
        // The spawn reply binds the placeholder's tab asynchronously.
        let placements = Observations { registry.workspaceId(forAgent: spawned.id) }
        let spawnedWorkspace = await placements.compactMap { $0 }.first { _ in true }
        #expect(spawnedWorkspace == placeholderId)
        #expect(registry.workspace(id: id) == original)
    }

    @Test func sendRoundTripsRequestAndResponseOverTransport() async throws {
        let client = DaemonClient(transport: InMemoryTransport(serve: healthDaemon))
        expectHealth(try await client.send(.health))
    }

    @Test func sendBlockingRoundTripsOverBridgedTransport() async throws {
        let client = DaemonClient(transport: InMemoryTransport(serve: healthDaemon))
        expectHealth(try await offMain { try client.sendBlocking(.health, timeout: 5) })
    }

    @Test func sendBlockingTimesOutWhenDaemonNeverAnswers() async throws {
        let silent = InMemoryTransport { server in _ = try await server.receive() }
        let client = DaemonClient(transport: silent)
        await #expect(throws: DaemonClientError.requestTimeout) {
            try await offMain { try client.sendBlocking(.health, timeout: 1) }
        }
    }

    @Test func sendSurfacesEofWhenDaemonClosesStream() async throws {
        let closing = InMemoryTransport { server in
            _ = try await server.receive()
            server.close()
        }
        let client = DaemonClient(transport: closing)
        await #expect(throws: DaemonClientError.eof) { try await client.send(.health) }
    }

    @Test func cancellingSendThrowsCancellationWhateverClosingTheStreamFailedWith() async throws {
        let stream = HangingStream()
        let client = DaemonClient(transport: SingleStreamTransport(stream: stream))
        let task = Task { try await client.send(.health) }
        await waitUntil { stream.isReceiving }

        task.cancel()

        // The pending receive fails with the stream's own error when the cancel closes it;
        // the caller must see a cancellation, which every refresh ignores, not that error.
        await #expect(throws: CancellationError.self) { try await task.value }
    }

    @Test func sendTrackedReportsAConnectFailureAsNeverReachingTheDaemon() async throws {
        let client = DaemonClient(transport: FailingConnectTransport())
        do {
            _ = try await client.sendTracked(.health)
            Issue.record("expected a failure")
        } catch let failure as DaemonSendFailure {
            #expect(!failure.mayHaveReachedDaemon)
            #expect(failure.underlying as? DaemonClientError == .notRunning)
        }
    }

    @Test func sendTrackedReportsAFailureAfterWritingAsPossiblyReachingTheDaemon() async throws {
        let closing = InMemoryTransport { server in
            _ = try await server.receive()
            server.close()
        }
        let client = DaemonClient(transport: closing)
        do {
            _ = try await client.sendTracked(.health)
            Issue.record("expected a failure")
        } catch let failure as DaemonSendFailure {
            #expect(failure.mayHaveReachedDaemon)
            #expect(failure.underlying as? DaemonClientError == .eof)
        }
    }

    @Test func lineReaderSplitsAndJoinsChunks() async throws {
        let (client, server) = InMemoryByteStream.pair()
        let reader = DaemonLineReader(stream: client)
        try await server.send(Data("one\ntw".utf8))
        try await server.send(Data("o\nthree\n".utf8))
        server.close()
        #expect(String(decoding: try await reader.readLine(), as: UTF8.self) == "one")
        #expect(String(decoding: try await reader.readLine(), as: UTF8.self) == "two")
        #expect(String(decoding: try await reader.readLine(), as: UTF8.self) == "three")
        await #expect(throws: DaemonClientError.eof) { try await reader.readLine() }
    }

    // MARK: - Unix socket

    #if os(macOS)
    @Test func defaultTransportIsUnixSocketAtClientPath() {
        let client = DaemonClient(socketPath: "/tmp/pu-test.sock")
        #expect(client.transport as? UnixSocketTransport == UnixSocketTransport(socketPath: "/tmp/pu-test.sock"))
    }

    @Test func unixTransportMapsLocalCancellationToCancelled() {
        #expect(UnixSocketTransport.mapped(NWError.posix(.ECANCELED)) as? DaemonClientError == .cancelled)
    }

    @Test func unixTransportMapsAMissingOrRefusingSocketToNotRunning() {
        #expect(UnixSocketTransport.mapped(NWError.posix(.ECONNREFUSED)) as? DaemonClientError == .notRunning)
        #expect(UnixSocketTransport.mapped(NWError.posix(.ENOENT)) as? DaemonClientError == .notRunning)
    }

    @Test func unixTransportMapsADroppedConnectionToEof() {
        #expect(UnixSocketTransport.mapped(NWError.posix(.ECONNRESET)) as? DaemonClientError == .eof)
        #expect(UnixSocketTransport.mapped(NWError.posix(.EPIPE)) as? DaemonClientError == .eof)
        #expect(UnixSocketTransport.mapped(NWError.posix(.ENOTCONN)) as? DaemonClientError == .eof)
        #expect(UnixSocketTransport.mapped(NWError.posix(.ETIMEDOUT)) as? DaemonClientError == .eof)
    }

    @Test func unixTransportLeavesItsOwnErrorsAlone() {
        #expect(UnixSocketTransport.mapped(DaemonClientError.connectTimeout) as? DaemonClientError == .connectTimeout)
    }

    @Test func unixSendBlockingWithoutListenerIsNotRunning() async throws {
        let path = NSTemporaryDirectory() + "pu-missing-\(UUID().uuidString.prefix(8)).sock"
        let client = DaemonClient(socketPath: path)
        await #expect(throws: DaemonClientError.notRunning) {
            try await offMain { try client.sendBlocking(.health, timeout: 1) }
        }
    }
    #endif
}

// MARK: - Long-lived streams

/// A daemon that confirms one subscription with `reply`, then closes the stream.
private func confirmThenClose(_ reply: String, opens: OpenCounter) -> InMemoryTransport {
    InMemoryTransport { server in
        _ = opens.increment()
        _ = try await DaemonLineReader(stream: server).readLine()
        try await server.send(Data(reply.utf8) + [0x0A])
        server.close()
    }
}

/// Answers the n-th connection's first request with the n-th reply (the last one repeats).
private func answerInTurn(_ replies: [String], opens: OpenCounter) -> InMemoryTransport {
    InMemoryTransport { server in
        let n = opens.increment()
        _ = try await DaemonLineReader(stream: server).readLine()
        try await server.send(Data(replies[min(n, replies.count) - 1].utf8) + [0x0A])
        server.close()
    }
}

/// The app's view of an agent as a pane sees it, scripted call by call (the last one repeats).
@MainActor
private final class ScriptedPresence {
    private let script: [AgentAttachPresence]
    private(set) var calls = 0
    init(_ script: [AgentAttachPresence]) { self.script = script }
    func next() -> AgentAttachPresence {
        calls += 1
        return script[min(calls, script.count) - 1]
    }
}

/// An `output` line carrying `text`, hex-encoded as the daemon sends it.
private func outputLine(_ text: String) -> String {
    let hex = text.utf8.map { String(format: "%02x", $0) }.joined()
    return #"{"type":"output","agent_id":"ag-1","data":""# + hex + #""}"#
}

/// Each connection reads the attach request and sends its turn's lines (the last turn
/// repeats); `holdOpen` keeps a turn's stream open until the client closes it.
private func streamInTurn(_ turns: [(lines: [String], holdOpen: Bool)], opens: OpenCounter) -> InMemoryTransport {
    InMemoryTransport { server in
        let n = opens.increment()
        let turn = turns[min(n, turns.count) - 1]
        _ = try await DaemonLineReader(stream: server).readLine()
        for line in turn.lines {
            try await server.send(Data(line.utf8) + [0x0A])
        }
        if turn.holdOpen { _ = try? await server.receive() }
        server.close()
    }
}

/// Counts calls on the main actor.
@MainActor
private final class MainCounter {
    private(set) var value = 0
    func increment() { value += 1 }
}

@MainActor
private func firstRow(_ terminal: PlatformTerminalView) -> String {
    terminal.getTerminal().getLine(row: 0)?.translateToString(trimRight: true) ?? ""
}

/// Generous by default: CI runs these beside main-actor-heavy tests, and the condition, not
/// the timeout, decides each test.
private func waitUntil(timeout: Duration = .seconds(30), _ condition: () async -> Bool) async {
    let deadline = ContinuousClock.now + timeout
    while ContinuousClock.now < deadline, !(await condition()) {
        try? await Task.sleep(for: .milliseconds(20))
    }
}

struct DaemonStreamTransportTests {

    @Test func workspaceSubscriptionAnswersEveryEventOnItsConnection() async throws {
        let answers = LineBox()
        let client = DaemonClient(
            transport: InMemoryTransport { server in
                let reader = DaemonLineReader(stream: server)
                _ = try await reader.readLine()
                try await server.send(Data(#"{"type":"workspace_subscribed"}"#.utf8) + [0x0A])
                let event =
                    #"{"type":"workspace_event","project_root":"/p","request_id":"w7","caller":"ag-1","#
                    + #""command":{"action":"snapshot"}}"#
                try await server.send(Data(event.utf8) + [0x0A])
                answers.set(try await reader.readLine())
                server.close()
            })
        let registry = await WorkspaceRegistry(loadWorkspaces: { _ in [] })
        let subscription = DaemonWorkspaceSubscription(projectRoot: "/p", registry: registry, client: client)
        let task = Task { await subscription.start() }
        await waitUntil { answers.value != nil }
        await subscription.stop()
        task.cancel()

        let line = try #require(answers.value)
        let object = try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
        #expect(object["type"] as? String == "answer_workspace")
        #expect(object["project_root"] as? String == "/p")
        #expect(object["request_id"] as? String == "w7")
        let answer = try #require(object["answer"] as? [String: Any])
        // The project has no workspaces in this registry; the answer still comes back.
        #expect(answer["outcome"] as? String == "not_found")
    }

    /// A daemon from before simulators ends the workspace stream at a word it can't read.
    @Test(arguments: [(26, "page"), (27, "simulator")])
    func anAnswerShouldNameASimulatorTabOnlyToADaemonThatKnowsIt(version: Int, content: String) async throws {
        let answers = LineBox()
        let client = DaemonClient(
            transport: InMemoryTransport { server in
                let reader = DaemonLineReader(stream: server)
                let request = String(decoding: try await reader.readLine(), as: UTF8.self)
                if request.contains(#""health""#) {
                    let report =
                        #"{"type":"health_report","pid":1,"uptime_seconds":1,"protocol_version":\#(version),"agent_count":0}"#
                    try await server.send(Data(report.utf8) + [0x0A])
                    return
                }
                try await server.send(Data(#"{"type":"workspace_subscribed"}"#.utf8) + [0x0A])
                let event =
                    #"{"type":"workspace_event","project_root":"/p","request_id":"w8","caller":"ag-a","#
                    + #""command":{"action":"show_sim","sim_id":"S1"}}"#
                try await server.send(Data(event.utf8) + [0x0A])
                answers.set(try await reader.readLine())
                server.close()
            })
        let registry = await WorkspaceRegistry(loadWorkspaces: { _ in [] })
        await registry.reconcile(
            projectRoot: "/p", rootAgents: [], worktrees: [], pending: [LiveAgent(id: "ag-a", container: .projectRoot)])
        let subscription = DaemonWorkspaceSubscription(projectRoot: "/p", registry: registry, client: client)
        let task = Task { await subscription.start() }
        await waitUntil { answers.value != nil }
        await subscription.stop()
        task.cancel()

        let line = try #require(answers.value)
        let object = try #require(JSONSerialization.jsonObject(with: line) as? [String: Any])
        let answer = try #require(object["answer"] as? [String: Any])
        let panes = try #require((answer["snapshot"] as? [String: Any])?["panes"] as? [[String: Any]])
        let tab = try #require((panes.last?["tabs"] as? [[String: Any]])?.last)
        #expect(tab["content"] as? String == content)
        #expect(tab["title"] as? String == "Simulator")
        #expect((tab["sim_id"] != nil) == (version >= 27))
    }

    @Test func workspaceSubscriptionReconnectsOverTransportAfterStreamCloses() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: confirmThenClose(#"{"type":"workspace_subscribed"}"#, opens: opens))
        let registry = await WorkspaceRegistry(loadWorkspaces: { _ in [] })
        let subscription = DaemonWorkspaceSubscription(projectRoot: "/p", registry: registry, client: client)
        let task = Task { await subscription.start() }
        await waitUntil { opens.value >= 2 }
        await subscription.stop()
        task.cancel()
        #expect(opens.value >= 2)
    }

    @Test func statusSubscriptionReportsDaemonLostWhenEstablishedStreamCloses() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: confirmThenClose(#"{"type":"status_subscribed"}"#, opens: opens))
        let subscription = DaemonStatusSubscription(projectRoot: "/p", client: client)
        let lost = OpenCounter()
        await subscription.start(
            onEvent: { _, _ in }, onInterrupted: {}, onDaemonLost: { _ = lost.increment() })
        #expect(lost.value == 1)
        #expect(opens.value == 1)
    }

    /// An error reply ends the stream, not the subscription: a relay answers one while it can't
    /// reach the machine, and a daemon one when a status is too large to send.
    @Test(.timeLimit(.minutes(1)), arguments: [
        [#"{"type":"error","code":"PEER_UNREACHABLE","message":"no route"}"#],
        [#"{"type":"error","code":"BUSY","message":"too many connections"}"#],
        [#"{"type":"status_subscribed"}"#, #"{"type":"error","code":"REPLY_TOO_LARGE","message":"too large"}"#],
    ])
    func statusSubscriptionOpensAgainAfterAnErrorReply(refusal: [String]) async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: InMemoryTransport { server in
            // More refusals than the failures that mean a lost daemon.
            let lines = opens.increment() <= 6
                ? refusal : [#"{"type":"status_subscribed"}"#, #"{"type":"status_event","worktrees":[],"agents":[]}"#]
            let reader = DaemonLineReader(stream: server)
            _ = try await reader.readLine()
            for line in lines { try await server.send(Data(line.utf8) + [0x0A]) }
            // Open until the client closes it, as the daemon leaves it.
            _ = try await reader.readLine()
        })
        let subscription = DaemonStatusSubscription(projectRoot: "/p", client: client, firstBackoff: .milliseconds(1))
        let lost = OpenCounter(), events = OpenCounter()
        let task = Task {
            await subscription.start(
                onEvent: { _, _ in _ = events.increment() }, onInterrupted: {}, onDaemonLost: { _ = lost.increment() })
        }
        await waitUntil { events.value == 1 }
        await subscription.stop()
        await task.value
        #expect(events.value == 1)
        #expect(lost.value == 0)
        #expect(opens.value == 7)
    }

    @Test(.timeLimit(.minutes(1))) func statusSubscriptionStoppedWhileWaitingOpensNoMore() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(
            transport: confirmThenClose(#"{"type":"error","code":"NOPE","message":"no"}"#, opens: opens))
        let subscription = DaemonStatusSubscription(projectRoot: "/p", client: client, firstBackoff: .milliseconds(200))
        let task = Task { await subscription.start(onEvent: { _, _ in }, onInterrupted: {}, onDaemonLost: {}) }
        await waitUntil { opens.value == 1 }
        await subscription.stop()
        await task.value
        #expect(opens.value == 1)
    }

    /// Only the machine's supervisor reaches for a machine that is down.
    @Test(.timeLimit(.minutes(1))) func statusSubscriptionRefusedWhileItsMachineIsDownWaitsForIt() async throws {
        let opens = OpenCounter()
        let transport = confirmThenClose(#"{"type":"error","code":"PEER_UNREACHABLE","message":"no route"}"#, opens: opens)
        let client = DaemonEndpoint.$transportOverride.withValue({ _ in transport }) {
            DaemonEndpoint.machine(UUID()).makeClient()
        }
        // The client names its machine by its socket path.
        let machine = try #require(client.machineId)
        let subscription = DaemonStatusSubscription(projectRoot: "/p", client: client, firstBackoff: .milliseconds(1))
        let task = Task { await subscription.start(onEvent: { _, _ in }, onInterrupted: {}, onDaemonLost: {}) }
        await waitUntil { opens.value == 1 }
        try await Task.sleep(for: .milliseconds(300))
        #expect(opens.value == 1)
        MachineConnectivity.shared.setConnected(true, machineId: machine)
        await waitUntil { opens.value >= 2 }
        #expect(opens.value >= 2)
        await subscription.stop()
        task.cancel()
        MachineConnectivity.shared.setConnected(false, machineId: machine)
    }

    @MainActor @Test func attachSessionEndsWithoutReattachWhenDaemonClosesStream() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(
            transport: confirmThenClose(#"{"type":"attach_ready","buffered_bytes":0}"#, opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 200, height: 100))
        let session = DaemonAttachSession(agentId: "ag-1", terminalView: terminal, client: client)
        await session.start()
        #expect(await session.didStreamEnd)
        #expect(await session.isAgentGone == false)
        #expect(opens.value == 1)
    }

    @MainActor @Test func attachSessionStopsRetryingWhenAgentIsGone() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(
            transport: confirmThenClose(#"{"type":"error","code":"AGENT_NOT_FOUND","message":"gone"}"#, opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 200, height: 100))
        let session = DaemonAttachSession(agentId: "ag-1", terminalView: terminal, client: client)
        await session.start()
        #expect(await session.isAgentGone)
        #expect(opens.value == 1)
    }

    @MainActor @Test func attachSessionRetriesNotFoundWhileTheAgentIsStillStarting() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: answerInTurn([
            #"{"type":"error","code":"AGENT_NOT_FOUND","message":"not yet"}"#,
            #"{"type":"attach_ready","buffered_bytes":0}"#,
        ], opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 200, height: 100))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, client: client, presence: { .starting })
        await session.start()
        #expect(await session.isAgentGone == false)
        #expect(await session.didStreamEnd)
        #expect(opens.value == 2)
    }

    @MainActor @Test func attachSessionWaitsOutASuspensionWithoutAskingTheDaemon() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: answerInTurn([
            #"{"type":"error","code":"AGENT_NOT_FOUND","message":"suspended"}"#,
            #"{"type":"attach_ready","buffered_bytes":0}"#,
        ], opens: opens))
        let presence = ScriptedPresence([.suspended, .suspended, .starting])
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 200, height: 100))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, client: client, presence: { presence.next() })
        await session.start()
        #expect(await session.isAgentGone == false)
        #expect(await session.didStreamEnd)
        // The suspension is waited out locally; the daemon is only asked again once resumed.
        #expect(opens.value == 2)
        #expect(presence.calls >= 3)
    }

    @MainActor @Test func attachSessionStopsAtOnceWhenTheAppSaysTheAgentEnded() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(
            transport: confirmThenClose(#"{"type":"error","code":"AGENT_NOT_FOUND","message":"gone"}"#, opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 200, height: 100))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, client: client, presence: { .ended })
        await session.start()
        #expect(await session.isAgentGone)
        #expect(opens.value == 1)
    }
}

/// A stream that records whether it was closed and otherwise never delivers anything.
private final class SilentByteStream: DaemonByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var closed = false
    private var waiter: CheckedContinuation<Data, Error>?

    var isClosed: Bool { lock.withLock { closed } }

    func send(_ data: Data) async throws {}

    func receive() async throws -> Data {
        try await withCheckedThrowingContinuation { continuation in
            let done = lock.withLock {
                if closed { return true }
                waiter = continuation
                return false
            }
            if done { continuation.resume(throwing: DaemonClientError.eof) }
        }
    }

    func close() {
        let waiting = lock.withLock {
            closed = true
            defer { waiter = nil }
            return waiter
        }
        waiting?.resume(throwing: DaemonClientError.eof)
    }
}

/// A transport whose single connect waits until the test releases it.
private final class GatedTransport: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var gate: CheckedContinuation<Void, Never>?
    private var opened: [SilentByteStream] = []

    var streams: [SilentByteStream] { lock.withLock { opened } }
    var isWaiting: Bool { lock.withLock { gate != nil } }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        await withCheckedContinuation { continuation in lock.withLock { gate = continuation } }
        let stream = SilentByteStream()
        lock.withLock { opened.append(stream) }
        return stream
    }

    func release() {
        let waiting = lock.withLock {
            defer { gate = nil }
            return gate
        }
        waiting?.resume()
    }
}

struct DaemonAttachStopTests {
    @MainActor @Test func stoppingWhileConnectingClosesTheNewStream() async throws {
        let transport = GatedTransport()
        let client = DaemonClient(transport: transport)
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 200, height: 100))
        let session = DaemonAttachSession(agentId: "ag-1", terminalView: terminal, client: client)
        let running = Task { await session.start() }
        await waitUntil { transport.isWaiting }
        await session.stop()
        transport.release()
        await running.value
        let closed = transport.streams.map(\.isClosed)
        #expect(closed == [true])
    }
}

// MARK: - Endpoint resolution

/// Providers are injected through the task-local override, so neither other suites nor the
/// hosted app can observe them, and nothing here mutates the process-wide hook.
struct DaemonEndpointTransportTests {
    private let machineId = UUID(uuidString: "6F1C2B3A-1111-4222-8333-944455556666")!

    #if os(macOS)
    @Test func macOSEndpointsResolveToUnixSocketsAtTodaysPaths() {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let local = DaemonEndpoint.local
        #expect(local.transport as? UnixSocketTransport == UnixSocketTransport(socketPath: home + "/.pu/daemon.sock"))
        #expect(local.makeClient().transport as? UnixSocketTransport == UnixSocketTransport(socketPath: home + "/.pu/daemon.sock"))
        #expect(local.makeClient().socketPath == DaemonEndpoint.localSocketPath)

        let machinePath = home + "/.pu/mesh/machines/6f1c2b3a-1111-4222-8333-944455556666/daemon.sock"
        let machine = DaemonEndpoint.machine(machineId)
        #expect(machine.transport as? UnixSocketTransport == UnixSocketTransport(socketPath: machinePath))
        #expect(machine.makeClient().transport as? UnixSocketTransport == UnixSocketTransport(socketPath: machinePath))
    }
    #endif

    @Test func injectedProviderResolvesMachineEndpointsWithoutChangingCallSites() async throws {
        let seen = EndpointLog()
        let provider: DaemonEndpoint.TransportProvider = { endpoint in
            seen.append(endpoint)
            return InMemoryTransport(serve: healthDaemon)
        }
        let client = DaemonEndpoint.$transportOverride.withValue(provider) {
            DaemonEndpoint.machine(machineId).makeClient()
        }
        #expect(client.transport is InMemoryTransport)
        #expect(seen.endpoints == [DaemonEndpoint.machine(machineId)])
        expectHealth(try await client.send(.health))
        // Outside the scope the override is gone.
        #expect(!(DaemonEndpoint.machine(machineId).transport is InMemoryTransport))
    }

    #if os(iOS)
    @Test func iOSMachineEndpointsGoOverTheMesh() {
        #expect((DaemonEndpoint.machine(machineId).transport as? MeshMachineTransport)?.machineId == machineId)
        #expect(DaemonEndpoint.local.transport is UnreachableLocalTransport)
    }

    @Test func iOSClientNamingAMachineSocketReachesThatMachineOverTheMesh() {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "m-socket", kind: "computer", name: "socket", admin: false)])
        let id = MeshMachines.uuid(memberId: "m-socket")
        let client = DaemonClient(socketPath: MachinePaths.socketPath(machineId: id))
        #expect((client.transport as? MeshMachineTransport)?.machineId == id)
    }

    @Test func iOSClientNamingAnyOtherSocketNeverOpensAUnixSocket() async {
        UnreachableLocalTransport.trapsInDebug = false
        defer { UnreachableLocalTransport.trapsInDebug = true }
        let client = DaemonClient(socketPath: NSTemporaryDirectory() + "pu-missing.sock")
        #expect(client.transport is UnreachableLocalTransport)
        await #expect(throws: DaemonClientError.notRunning) { _ = try await client.send(.health) }
    }
    #endif
}

/// Endpoints a provider was asked for, asserted after the fact rather than inside it.
private final class EndpointLog: @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [DaemonEndpoint] = []
    func append(_ endpoint: DaemonEndpoint) { lock.withLock { recorded.append(endpoint) } }
    var endpoints: [DaemonEndpoint] { lock.withLock { recorded } }
}

// MARK: - Cancellation fixtures

/// What `HangingStream` fails with once closed: deliberately not a cancellation, the way a
/// closed `NWConnection` fails with a POSIX error.
private struct StreamClosedLocally: Error {}

/// A stream that takes any request and never answers: a receive waits until the stream is
/// closed, then fails with `StreamClosedLocally`.
private final class HangingStream: DaemonByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var closed = false
    private var receiving = false
    private var waiter: CheckedContinuation<Data, Error>?

    var isReceiving: Bool { lock.withLock { receiving } }

    func send(_ data: Data) async throws {}

    func receive() async throws -> Data {
        try await withCheckedThrowingContinuation { cont in
            let closedAlready = lock.withLock {
                if !closed {
                    waiter = cont
                    receiving = true
                }
                return closed
            }
            if closedAlready { cont.resume(throwing: StreamClosedLocally()) }
        }
    }

    func close() {
        let waiter = lock.withLock {
            closed = true
            let waiter = self.waiter
            self.waiter = nil
            return waiter
        }
        waiter?.resume(throwing: StreamClosedLocally())
    }
}

/// A transport that hands out one given stream.
private struct SingleStreamTransport: DaemonTransport {
    let stream: HangingStream

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream { stream }
}

/// A transport whose daemon is not running.
private struct FailingConnectTransport: DaemonTransport {
    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        throw DaemonClientError.notRunning
    }
}

// MARK: - Request decoding off the main actor (PERF-LAUNCH-1, L9)

/// Records whether `DaemonClient` opened its stream on the main thread, and answers a health
/// request. Its `openStream` runs on whatever executor `send` runs on.
private final class ThreadRecordingTransport: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var opened: [Bool] = []

    var openedOnMainThread: [Bool] { lock.withLock { opened } }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        let onMain = pthread_main_np() != 0
        lock.withLock { opened.append(onMain) }
        let (client, server) = InMemoryByteStream.pair()
        Task {
            _ = try? await server.receive()
            let reply = #"{"type":"health_report","pid":1,"uptime_seconds":0,"protocol_version":1,"agent_count":0}"#
            try? await server.send(Data((reply + "\n").utf8))
        }
        return client
    }
}

struct DaemonClientExecutorTests {
    @MainActor
    @Test func givenMainActorCallerShouldEncodeAndDecodeTheRequestOffTheMainThread() async throws {
        // given
        let transport = ThreadRecordingTransport()
        let client = DaemonClient(socketPath: "/tmp/unused.sock", transport: transport)

        // when
        let response = try await client.send(.health)

        // then
        guard case .healthReport(let pid, _, _, _) = response else {
            Issue.record("expected healthReport, got \(response)")
            return
        }
        #expect(pid == 1)
        #expect(transport.openedOnMainThread == [false])
    }
}

// MARK: - Feeding the terminal (PERF-NAV-6)

struct DaemonAttachFeedTests {
    private static let ready = #"{"type":"attach_ready","buffered_bytes":0}"#

    @MainActor @Test func givenABurstOfOutputShouldFeedItInOrderInFewerDrawsThanChunks() async throws {
        let opens = OpenCounter()
        let letters = "abcdefghijklmnopqrst".map(String.init)
        let client = DaemonClient(transport: streamInTurn(
            [(lines: [Self.ready] + letters.map(outputLine), holdOpen: false)], opens: opens))
        let draws = MainCounter()
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, onOutput: { draws.increment() }, client: client)

        await session.start()
        await waitUntil { await MainActor.run { firstRow(terminal) } == letters.joined() }

        #expect(firstRow(terminal) == letters.joined())
        // Chunks that arrive within a frame are drawn together.
        #expect(draws.value >= 1)
        #expect(draws.value < letters.count)
    }

    @MainActor @Test func givenAHiddenTerminalShouldBufferOutputUntilShown() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: streamInTurn(
            [(lines: [Self.ready, outputLine("hid"), outputLine("den")], holdOpen: false)], opens: opens))
        let notes = MainCounter()
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, onOutput: { notes.increment() }, client: client,
            visible: false)

        await session.start()
        try await Task.sleep(for: .milliseconds(100))
        #expect(firstRow(terminal).isEmpty)
        // The app hears about hidden output once for the burst, not once per chunk.
        #expect(notes.value == 1)

        await session.setVisible(true)
        await waitUntil { await MainActor.run { firstRow(terminal) } == "hidden" }
        #expect(firstRow(terminal) == "hidden")
    }

    @MainActor @Test func givenMoreHiddenOutputThanFitsShouldRedrawFromAReplayWhenShown() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: streamInTurn([
            (lines: [Self.ready, outputLine("0123456789abc")], holdOpen: true),
            (lines: [Self.ready, outputLine("replay")], holdOpen: false),
        ], opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, client: client, visible: false, feedCapacity: 8)

        let attach = Task { await session.start() }
        await waitUntil { opens.value == 1 }
        try await Task.sleep(for: .milliseconds(100))
        #expect(firstRow(terminal).isEmpty)

        await session.setVisible(true)
        await attach.value
        await waitUntil { await MainActor.run { firstRow(terminal) } == "replay" }

        #expect(opens.value == 2)
        #expect(firstRow(terminal) == "replay")
        #expect(await session.didStreamEnd)
    }

    @MainActor @Test func givenAFullReplayThenLiveOutputWhileHiddenShouldKeepItAllAndMarkTheTab() async throws {
        // A prewarm or background tab of a long-running agent: the daemon replays its whole
        // buffer, then live output follows. None of it may overflow into a second replay.
        let cap = TerminalFeedBuffer.daemonReplayCap
        let chunk = String(repeating: "a", count: cap / 4)
        let opens = OpenCounter()
        let client = DaemonClient(transport: streamInTurn([
            (lines: [#"{"type":"attach_ready","buffered_bytes":\#(cap)}"#] + Array(repeating: outputLine(chunk), count: 4)
                + [outputLine("\u{1b}[2J\u{1b}[Hlive")], holdOpen: true)
        ], opens: opens))
        let notes = MainCounter()
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, onOutput: { notes.increment() }, client: client, visible: false)

        let attach = Task { await session.start() }
        await waitUntil { notes.value > 0 }
        #expect(notes.value == 1)
        #expect(firstRow(terminal).isEmpty)

        await session.setVisible(true)
        // Drawing 4 MB takes a while in a Debug test host.
        await waitUntil(timeout: .seconds(60)) { await MainActor.run { firstRow(terminal) } == "live" }
        #expect(firstRow(terminal) == "live")
        #expect(opens.value == 1)
        await session.stop()
        await attach.value
    }

    @MainActor @Test func givenHiddenOutputOverflowingAfterTheAgentEndedShouldReattachAndDrawItsFinalOutputWhenShown() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: streamInTurn([
            (lines: [Self.ready, outputLine("0123456789abc")], holdOpen: false),
            (lines: [Self.ready, outputLine("final")], holdOpen: false),
        ], opens: opens))
        let notes = MainCounter()
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, onOutput: { notes.increment() }, client: client,
            visible: false, feedCapacity: 8)

        // The agent ends while its tab is hidden: the attach loop is over.
        await session.start()
        #expect(await session.didStreamEnd)
        // Overflowed output still marks the tab.
        await waitUntil { notes.value > 0 }
        #expect(notes.value == 1)

        await session.setVisible(true)
        await waitUntil { await MainActor.run { firstRow(terminal) } == "final" }
        #expect(firstRow(terminal) == "final")
        #expect(opens.value == 2)
    }

    @MainActor @Test func givenAPtySizeShouldDrawTheBytesBeforeItFirstEvenWhenHidden() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: streamInTurn([
            (lines: [
                Self.ready, outputLine("before"), #"{"type":"pty_size","cols":80,"rows":10}"#,
                outputLine("\u{1b}[2J\u{1b}[Hafter"),
            ], holdOpen: true)
        ], opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(agentId: "ag-1", terminalView: terminal, client: client, visible: false)

        let attach = Task { await session.start() }
        // The size applies to what follows it, so what preceded it is drawn under the old size.
        await waitUntil { await MainActor.run { firstRow(terminal) } == "before" }
        try await Task.sleep(for: .milliseconds(100))
        #expect(firstRow(terminal) == "before")

        await session.setVisible(true)
        await waitUntil { await MainActor.run { firstRow(terminal) } == "after" }
        #expect(firstRow(terminal) == "after")
        await session.stop()
        await attach.value
    }

    @MainActor @Test func givenAResyncShouldResetTheTerminalInOrderWithQueuedBytes() async throws {
        let opens = OpenCounter()
        let client = DaemonClient(transport: streamInTurn([
            (lines: [Self.ready, outputLine("old"), #"{"type":"resync"}"#, outputLine("new")], holdOpen: true)
        ], opens: opens))
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(agentId: "ag-1", terminalView: terminal, client: client, visible: false)

        let attach = Task { await session.start() }
        try await Task.sleep(for: .milliseconds(200))
        await session.setVisible(true)
        // The reset lands between the two: "old" is cleared, not drawn after "new".
        await waitUntil { await MainActor.run { firstRow(terminal) } == "new" }
        #expect(firstRow(terminal) == "new")
        await session.stop()
        await attach.value
    }

    @MainActor @Test func givenAHiddenTerminalShouldNotResizeThePtyUntilShown() async throws {
        let requests = RequestLog()
        let client = DaemonClient(transport: InMemoryTransport { server in
            let reader = DaemonLineReader(stream: server)
            _ = try await reader.readLine()
            try await server.send(Data(Self.ready.utf8) + [0x0A])
            while let line = try? await reader.readLine() { requests.append(String(decoding: line, as: UTF8.self)) }
        })
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(agentId: "ag-1", terminalView: terminal, client: client, visible: false)

        let attach = Task { await session.start() }
        try await Task.sleep(for: .milliseconds(100))
        await session.sendResize(cols: 90, rows: 30)
        await session.claimSize()
        try await Task.sleep(for: .milliseconds(100))
        #expect(requests.lines.isEmpty)

        await session.setVisible(true)
        await waitUntil { !requests.lines.isEmpty }
        #expect(requests.lines.count == 1)
        #expect(requests.lines.first?.contains(#""cols":90"#) == true)
        await session.stop()
        await attach.value
    }
}

// MARK: - A show during the reconnect backoff (PERF-NAV-6 review, S3)

/// An attach stream that answers with given lines, then either fails the way a dropped
/// connection does or stays open for lines pushed later.
private final class ScriptedAttachStream: DaemonByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var queued: [Data]
    private let fails: Bool
    private var closed = false
    private var waiter: CheckedContinuation<Data, Error>?

    init(_ lines: [String], fails: Bool) {
        queued = lines.map { Data($0.utf8) + [0x0A] }
        self.fails = fails
    }

    func send(_ data: Data) async throws {}

    func push(_ line: String) {
        let data = Data(line.utf8) + [0x0A]
        let waiter = lock.withLock { () -> CheckedContinuation<Data, Error>? in
            guard let waiter = self.waiter else {
                queued.append(data)
                return nil
            }
            self.waiter = nil
            return waiter
        }
        waiter?.resume(returning: data)
    }

    func receive() async throws -> Data {
        try await withCheckedThrowingContinuation { cont in
            enum Next { case data(Data), fail, eof, wait }
            let next: Next = lock.withLock {
                if closed { return .eof }
                if !queued.isEmpty { return .data(queued.removeFirst()) }
                if fails { return .fail }
                waiter = cont
                return .wait
            }
            switch next {
            case .data(let data): cont.resume(returning: data)
            case .fail: cont.resume(throwing: StreamClosedLocally())
            case .eof: cont.resume(throwing: DaemonClientError.eof)
            case .wait: break
            }
        }
    }

    func close() {
        let waiter = lock.withLock { () -> CheckedContinuation<Data, Error>? in
            closed = true
            defer { self.waiter = nil }
            return self.waiter
        }
        waiter?.resume(throwing: DaemonClientError.eof)
    }
}

/// Hands out scripted streams in turn; the n-th open waits for `release(n)` when gated.
private final class ScriptedAttachTransport: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private let streams: [ScriptedAttachStream]
    private let gated: Set<Int>
    private var released: Set<Int> = []
    let opens = OpenCounter()

    init(_ streams: [ScriptedAttachStream], gated: Set<Int> = []) {
        self.streams = streams
        self.gated = gated
    }

    func release(_ open: Int) { lock.withLock { _ = released.insert(open) } }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        let n = opens.increment()
        while gated.contains(n), !lock.withLock({ released.contains(n) }) {
            try await Task.sleep(for: .milliseconds(5))
        }
        return streams[min(n, streams.count) - 1]
    }
}

struct DaemonAttachBackoffTests {
    private static let ready = #"{"type":"attach_ready","buffered_bytes":0}"#

    @MainActor @Test func givenAShowDuringTheReconnectBackoffShouldStillReplayLaterOverflows() async throws {
        let second = ScriptedAttachStream([Self.ready, outputLine("second")], fails: false)
        let transport = ScriptedAttachTransport([
            // Attaches, overflows the hidden buffer, then the connection drops.
            ScriptedAttachStream([Self.ready, outputLine("0123456789abc")], fails: true),
            second,
            ScriptedAttachStream([Self.ready, outputLine("third")], fails: false),
        ], gated: [2])
        let terminal = PlatformTerminalView(frame: .init(x: 0, y: 0, width: 800, height: 200))
        let session = DaemonAttachSession(
            agentId: "ag-1", terminalView: terminal, client: DaemonClient(transport: transport),
            visible: false, feedCapacity: 8)
        let attach = Task { await session.start() }

        // The pane is shown while the session is reconnecting.
        await waitUntil { transport.opens.value == 2 }
        await session.setVisible(true)
        transport.release(2)
        await waitUntil { await MainActor.run { firstRow(terminal) } == "second" }
        #expect(firstRow(terminal) == "second")

        // Hidden again, it overflows again: showing it must ask for a fresh replay.
        await session.setVisible(false)
        second.push(outputLine("0123456789abc"))
        try await Task.sleep(for: .milliseconds(100))
        await session.setVisible(true)
        await waitUntil { await MainActor.run { firstRow(terminal) } == "third" }

        #expect(firstRow(terminal) == "third")
        #expect(transport.opens.value == 3)
        await session.stop()
        await attach.value
    }
}

/// Requests a fake daemon received, asserted after the fact.
private final class RequestLog: @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [String] = []
    func append(_ line: String) { lock.withLock { recorded.append(line) } }
    var lines: [String] { lock.withLock { recorded } }
}

#if os(macOS)
// MARK: - Prewarm cap (PERF-NAV-2)

@MainActor
struct TerminalViewCachePrewarmTests {
    private func cache() -> TerminalViewCache {
        let cache = TerminalViewCache()
        cache.agentLookup = { id in
            AgentModel(id: id, name: id, agentType: "claude", status: .running, prompt: "", startedAt: "")
        }
        cache.agentIsUnreachable = { _ in false }
        // A daemon that accepts the attach and never answers.
        cache.clientForAgent = { _ in
            DaemonClient(transport: InMemoryTransport { server in _ = try? await server.receive() })
        }
        return cache
    }

    @Test func givenAPrewarmBeyondTheCapShouldTearDownTheLeastRecentlyPrewarmed() throws {
        let cache = cache()
        cache.prewarm(agentIds: ["ag-1", "ag-2", "ag-3", "ag-4"])
        let oldest = try #require(cache.existingView(for: "ag-1"))

        cache.prewarm(agentIds: ["ag-5"])

        #expect(!cache.hasView(for: "ag-1"))
        #expect(oldest.isTornDown)
        for id in ["ag-2", "ag-3", "ag-4", "ag-5"] { #expect(cache.hasView(for: id)) }
    }

    @Test func givenMoreAgentsThanTheCapAtOnceShouldBuildOnlyTheCap() {
        let cache = cache()
        cache.prewarm(agentIds: ["ag-1", "ag-2", "ag-3", "ag-4", "ag-5", "ag-6"])

        for id in ["ag-1", "ag-2", "ag-3", "ag-4"] { #expect(cache.hasView(for: id)) }
        #expect(!cache.hasView(for: "ag-5"))
        #expect(!cache.hasView(for: "ag-6"))
    }
}
#endif

// MARK: - Attach before the PTY exists

// What a pane does when the daemon answers its attach with AGENT_NOT_FOUND (PERF-NAV-ATTACH).
// At launch a pane attaches before its agent's PTY exists — the agent is suspended, being
// resumed or still spawning — so "not found" is only final when the app agrees the agent is gone.

private func notFoundAgent(status: AgentStatus = .running, suspended: Bool = false) -> AgentModel {
    AgentModel(id: "ag-1", name: "ag-1", agentType: "claude", status: status, prompt: "", startedAt: "", suspended: suspended)
}

struct AttachNotFoundPolicyTests {

    // MARK: - Presence

    @Test func givenTheAppsViewOfTheAgentShouldNameItsPresence() {
        #expect(AgentAttachPresence(notFoundAgent()) == .starting)
        #expect(AgentAttachPresence(notFoundAgent(suspended: true)) == .suspended)
        #expect(AgentAttachPresence(notFoundAgent(status: .broken)) == .ended)
        #expect(AgentAttachPresence(nil) == .unknown)
        #expect(AgentAttachPresence.starting.isAlive)
        #expect(AgentAttachPresence.suspended.isAlive)
        #expect(!AgentAttachPresence.ended.isAlive)
        #expect(!AgentAttachPresence.unknown.isAlive)
    }

    // MARK: - Retry and stop

    @Test func givenAnAgentStillStartingShouldKeepRetryingQuicklyThenBackOff() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.fastAttempts {
            #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.fastDelay))
        }
        #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.slowDelay))
    }

    @Test func givenAnAgentThatNeverGetsATerminalShouldEventuallyStop() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.maxStartingAttempts {
            #expect(policy.record(.starting) != .gone)
        }
        #expect(policy.record(.starting) == .gone)
    }

    @Test func givenASuspendedAgentShouldWaitForItsResumeWithoutGivingUp() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<(AttachNotFoundPolicy.maxStartingAttempts * 2) {
            #expect(policy.record(.suspended) == .waitWhileSuspended)
        }
        // Once resumed, the agent gets the full starting budget again.
        #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.fastDelay))
    }

    @Test func givenAnAgentThatEndedShouldStopAtOnce() {
        var policy = AttachNotFoundPolicy()
        #expect(policy.record(.ended) == .gone)
    }

    @Test func givenAnAgentTheAppDoesNotKnowShouldAllowAShortGraceThenStop() {
        // The app may not have read the agent's project yet; a removed agent never comes back.
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.unknownGraceAttempts {
            #expect(policy.record(.unknown) == .retry(after: AttachNotFoundPolicy.slowDelay))
        }
        #expect(policy.record(.unknown) == .gone)
    }

    @Test func givenAnAttachThatSucceededShouldStartCountingAgain() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.maxStartingAttempts { _ = policy.record(.starting) }
        policy.reset()
        #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.fastDelay))
    }

    // MARK: - Reattach from the pane

    @Test func givenAPaneMarkedGoneShouldReattachOnlyOnceItsAgentIsAliveAgain() {
        func reattach(gone: Bool, ended: Bool = false, _ presence: AgentAttachPresence) -> Bool {
            AttachNotFoundPolicy.shouldReattach(
                isAttachDone: true, isAgentGone: gone, didStreamEnd: ended, presence: presence)
        }
        #expect(reattach(gone: true, .starting))
        #expect(reattach(gone: true, .suspended))
        #expect(!reattach(gone: true, .ended))
        #expect(!reattach(gone: true, .unknown))
        // A dropped connection reattaches as before; a finished stream only for a live agent.
        #expect(reattach(gone: false, .unknown))
        #expect(!reattach(gone: false, ended: true, .ended))
        #expect(reattach(gone: false, ended: true, .starting))
        #expect(!AttachNotFoundPolicy.shouldReattach(
            isAttachDone: false, isAgentGone: true, didStreamEnd: false, presence: .starting))
    }
}
