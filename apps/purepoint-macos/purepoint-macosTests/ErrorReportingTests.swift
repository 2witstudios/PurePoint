import Foundation
import Testing

@testable import PurePoint

// What the user is shown when something fails: almost always nothing. Background failures are
// logged; only the daemon refusing an action the user asked for shows a toast, which fades.

private struct ErrorReportingStubService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

/// A toast's wait that ends only when the test says so.
private final class ManualSleeper: @unchecked Sendable {
    private let lock = NSLock()
    private var waiters: [CheckedContinuation<Void, Error>?] = []

    var count: Int { lock.withLock { waiters.count } }

    func sleep(_ duration: Duration) async throws {
        try await withCheckedThrowingContinuation { cont in
            lock.withLock { waiters.append(cont) }
        }
    }

    /// End the `index`th wait, counting from the first.
    func wake(_ index: Int) {
        let waiter = lock.withLock {
            let waiter = waiters[index]
            waiters[index] = nil
            return waiter
        }
        waiter?.resume()
    }
}

@MainActor private func waitUntil(_ condition: () -> Bool) async {
    let deadline = ContinuousClock.now + .seconds(10)
    while !condition(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(5))
    }
}

@MainActor private func makeAppState(sleeper: ManualSleeper = ManualSleeper()) -> AppState {
    AppState(
        service: ErrorReportingStubService(), followsLocalDaemon: false,
        toastSleep: { try await sleeper.sleep($0) })
}

// MARK: - Toast

@Suite(.serialized)
@MainActor
struct ErrorReportingTests {

    @Test func backgroundFailuresAreNeverShown() {
        let app = makeAppState()

        app.reportBackground(DaemonClientError.eof, context: "refreshing /p")
        app.reportBackground(CancellationError(), context: "refreshing /p")
        app.reportBackground("worktree wt-1 not found", context: "resuming agent")

        #expect(app.toast == nil)
    }

    @Test func showErrorShowsTheMessage() {
        let app = makeAppState()

        app.showError("worktree name already exists")

        #expect(app.toast?.text == "worktree name already exists")
    }

    @Test func toastFadesAfterItsWait() async {
        let sleeper = ManualSleeper()
        let app = makeAppState(sleeper: sleeper)

        app.showError("worktree name already exists")
        await waitUntil { sleeper.count == 1 }
        sleeper.wake(0)
        await waitUntil { app.toast == nil }

        #expect(app.toast == nil)
    }

    @Test func theSameMessageAgainRestartsTheWaitInsteadOfStacking() async {
        let sleeper = ManualSleeper()
        let app = makeAppState(sleeper: sleeper)

        app.showError("worktree name already exists")
        let first = app.toast
        await waitUntil { sleeper.count == 1 }
        app.showError("worktree name already exists")
        await waitUntil { sleeper.count == 2 }

        // One toast, the same one: the view keeps it in place rather than replaying it.
        #expect(app.toast == first)

        // The first wait ending no longer takes it down; the restarted one does.
        sleeper.wake(0)
        await Task.yield()
        try? await Task.sleep(for: .milliseconds(50))
        #expect(app.toast == first)

        sleeper.wake(1)
        await waitUntil { app.toast == nil }
        #expect(app.toast == nil)
    }

    @Test func aNewMessageReplacesTheToast() {
        let app = makeAppState()

        app.showError("worktree name already exists")
        app.showError("agent name already exists")

        #expect(app.toast?.text == "agent name already exists")
    }

    @Test func clickingTheToastDismissesIt() {
        let app = makeAppState()
        app.showError("worktree name already exists")

        app.dismissToast()

        #expect(app.toast == nil)
    }

    @Test func onlyRefusalsAndFileErrorsAreUserFacing() {
        #expect(AppState.isUserFacing(MachineOpenProjectError(message: "project is not registered")))
        #expect(AppState.isUserFacing(CocoaError(.fileWriteNoPermission)))
        #expect(!AppState.isUserFacing(DaemonClientError.eof))
        #expect(!AppState.isUserFacing(DaemonClientError.notRunning))
        #expect(!AppState.isUserFacing(CancellationError()))
    }
}

// MARK: - User actions

/// How one connection a `ScriptedTransport` opens behaves.
private enum ScriptedAttempt: Sendable {
    /// The connect fails, before any of the request is written.
    case connectFails
    /// The request is written, then the connection drops before an answer.
    case dropsAfterWrite
    /// The daemon answers with this line.
    case answers(String)
}

/// A transport that plays its script, one entry per connection, and counts them.
private final class ScriptedTransport: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var script: [ScriptedAttempt]
    private var openCount = 0

    init(_ script: [ScriptedAttempt]) {
        self.script = script
    }

    var opens: Int { lock.withLock { openCount } }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        let attempt: ScriptedAttempt = lock.withLock {
            openCount += 1
            return script.isEmpty ? .connectFails : script.removeFirst()
        }
        switch attempt {
        case .connectFails: throw DaemonClientError.notRunning
        case .dropsAfterWrite: return ScriptedStream(reply: nil)
        case .answers(let line): return ScriptedStream(reply: line)
        }
    }
}

/// A connection that takes the request and then answers with `reply`, or drops without one.
private final class ScriptedStream: DaemonByteStream, @unchecked Sendable {
    private let reply: String?

    init(reply: String?) {
        self.reply = reply
    }

    func send(_ data: Data) async throws {}

    func receive() async throws -> Data {
        guard let reply else { throw DaemonClientError.eof }
        return Data(reply.utf8) + [0x0A]
    }

    func close() {}
}

private let healthReply = #"{"type":"health_report","pid":42,"uptime_seconds":7,"protocol_version":1,"agent_count":2}"#
private let refusal = #"{"type":"error","code":"WORKTREE_EXISTS","message":"worktree name already exists"}"#

/// Records which of a request's outcomes ran.
@MainActor private final class Outcome {
    var failed = 0
    var succeeded = 0
}

@MainActor private func makeProject(transport: ScriptedTransport, app: AppState) -> ProjectState {
    let provider: DaemonEndpoint.TransportProvider = { _ in transport }
    let project = DaemonEndpoint.$transportOverride.withValue(provider) {
        ProjectState(
            projectRoot: "/tmp/pu-error-reporting", service: ErrorReportingStubService(), registry: nil,
            endpoint: .machine(UUID()), host: UnavailableProjectHost())
    }
    project.appState = app
    project.retryDelay = .zero
    return project
}

@MainActor private func send(_ request: DaemonRequest, to project: ProjectState) async -> Outcome {
    let outcome = Outcome()
    await project.sendDaemonRequest(request, onFailure: { outcome.failed += 1 }) { _ in
        outcome.succeeded += 1
    }.value
    return outcome
}

@Suite(.serialized)
@MainActor
struct UserActionErrorTests {

    @Test func anActionTheTransportFailsTwiceIsLoggedAndPutsTheUIBack() async {
        let app = makeAppState()
        let transport = ScriptedTransport([.connectFails, .connectFails])
        let project = makeProject(transport: transport, app: app)

        let outcome = await send(.kill(projectRoot: "/tmp/pu-error-reporting", target: .agent("ag-1")), to: project)

        #expect(outcome.failed == 1)
        #expect(outcome.succeeded == 0)
        #expect(app.toast == nil)
        #expect(transport.opens == 2)
    }

    @Test func anActionThatFailsOnceThenGoesThroughSucceeds() async {
        let app = makeAppState()
        let transport = ScriptedTransport([.connectFails, .answers(healthReply)])
        let project = makeProject(transport: transport, app: app)

        let outcome = await send(.kill(projectRoot: "/tmp/pu-error-reporting", target: .agent("ag-1")), to: project)

        #expect(outcome.succeeded == 1)
        #expect(outcome.failed == 0)
        #expect(app.toast == nil)
    }

    @Test func aCreationTheDaemonNeverSawIsRetried() async {
        let app = makeAppState()
        let transport = ScriptedTransport([.connectFails, .answers(healthReply)])
        let project = makeProject(transport: transport, app: app)

        let outcome = await send(.createWorktree(projectRoot: "/tmp/pu-error-reporting", name: "feature"), to: project)

        #expect(outcome.succeeded == 1)
        #expect(transport.opens == 2)
    }

    @Test func aCreationThatFailedAfterBeingWrittenIsNotRetried() async {
        let app = makeAppState()
        let transport = ScriptedTransport([.dropsAfterWrite, .answers(healthReply)])
        let project = makeProject(transport: transport, app: app)

        let outcome = await send(.createWorktree(projectRoot: "/tmp/pu-error-reporting", name: "feature"), to: project)

        // The daemon may have created it; a second request could create a second one.
        #expect(transport.opens == 1)
        #expect(outcome.failed == 1)
        #expect(outcome.succeeded == 0)
        #expect(app.toast == nil)
    }

    @Test func anIdempotentActionThatFailedAfterBeingWrittenIsRetried() async {
        let app = makeAppState()
        let transport = ScriptedTransport([.dropsAfterWrite, .answers(healthReply)])
        let project = makeProject(transport: transport, app: app)

        let outcome = await send(
            .rename(projectRoot: "/tmp/pu-error-reporting", agentId: "ag-1", name: "reviewer"), to: project)

        #expect(transport.opens == 2)
        #expect(outcome.succeeded == 1)
    }

    @Test func killingOneNamedAgentIsIdempotent() {
        #expect(DaemonRequest.kill(projectRoot: "/tmp/pu-error-reporting", target: .agent("ag-1")).isIdempotent)
    }

    @Test func broadKillsAreNotIdempotent() {
        // The daemon resolves these against the manifest on each call: a resend could kill
        // agents spawned between the two attempts.
        #expect(!DaemonRequest.kill(projectRoot: "/tmp/pu-error-reporting", target: .all).isIdempotent)
        #expect(!DaemonRequest.kill(projectRoot: "/tmp/pu-error-reporting", target: .worktree("wt-1")).isIdempotent)
    }

    @Test func aKillAllThatFailedAfterBeingWrittenIsNotResent() async {
        let transport = ScriptedTransport([.dropsAfterWrite, .answers(healthReply)])
        let client = DaemonClient(transport: transport)

        await #expect(throws: DaemonClientError.eof) {
            _ = try await ProjectState.sendRetryingOnce(
                .kill(projectRoot: "/tmp/pu-error-reporting", target: .all), client: client, retryDelay: .zero)
        }
        #expect(transport.opens == 1)
    }

    /// The other machine may have done it: not sent again, not even one a repeat couldn't do twice.
    @Test func aChangeWhoseAnswerWasLostIsNotResent() async throws {
        let lost = #"{"type":"error","code":"ANSWER_LOST","message":"lost"}"#
        let transport = ScriptedTransport([.answers(lost), .answers(healthReply)])
        let reply = try await ProjectState.sendRetryingOnce(
            .kill(projectRoot: "/tmp/pu-error-reporting", target: .agent("ag-1")),
            client: DaemonClient(transport: transport), retryDelay: .zero)
        guard case .error("ANSWER_LOST", _, _) = reply else { Issue.record("\(reply)"); return }
        #expect(transport.opens == 1)
    }

    @Test func aKillAllWhoseConnectFailedIsRetried() async throws {
        let transport = ScriptedTransport([.connectFails, .answers(healthReply)])
        let client = DaemonClient(transport: transport)

        _ = try await ProjectState.sendRetryingOnce(
            .kill(projectRoot: "/tmp/pu-error-reporting", target: .all), client: client, retryDelay: .zero)

        #expect(transport.opens == 2)
    }

    @Test func theDaemonRefusingAnActionShowsItsMessage() async {
        let app = makeAppState()
        let transport = ScriptedTransport([.answers(refusal)])
        let project = makeProject(transport: transport, app: app)

        let outcome = await send(.createWorktree(projectRoot: "/tmp/pu-error-reporting", name: "feature"), to: project)

        #expect(app.toast?.text == "worktree name already exists")
        #expect(outcome.failed == 1)
        // A refusal is an answer, not a transport failure: it is not sent again.
        #expect(transport.opens == 1)
    }
}
