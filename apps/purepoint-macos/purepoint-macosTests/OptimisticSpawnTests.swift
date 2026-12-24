#if os(macOS)
import Foundation
import Testing

@testable import PurePoint

// PERF-AG-1: a spawn or kill shows in the sidebar at once. The placeholder row is inserted on the
// main actor before anything awaits, and the agent later fills that same row, so the sidebar
// redraws it in place rather than rebuilding.

private struct StubWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }
    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

/// A daemon that records each request and answers only when the test says so, in order.
private final class GatedDaemon: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var lines: [Data] = []
    private var replies: [String?] = []
    private var waiters: [CheckedContinuation<String?, Never>] = []
    private var requestWaiters: [(count: Int, cont: CheckedContinuation<Void, Never>)] = []

    var requests: [[String: Any]] {
        lock.withLock { lines.compactMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] } }
    }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream { GatedStream(daemon: self) }

    /// Answer the oldest request still waiting with `line`; nil drops its connection.
    func answer(_ line: String?) {
        let waiter: CheckedContinuation<String?, Never>? = lock.withLock {
            guard !waiters.isEmpty else {
                replies.append(line)
                return nil
            }
            return waiters.removeFirst()
        }
        waiter?.resume(returning: line)
    }

    /// Returns once `count` requests have been sent.
    func received(_ count: Int) async {
        await withCheckedContinuation { cont in
            let met = lock.withLock {
                guard lines.count < count else { return true }
                requestWaiters.append((count, cont))
                return false
            }
            if met { cont.resume() }
        }
    }

    fileprivate func record(_ data: Data) {
        let ready: [CheckedContinuation<Void, Never>] = lock.withLock {
            lines.append(data.split(separator: 0x0A).first.map { Data($0) } ?? data)
            let ready = requestWaiters.filter { $0.count <= lines.count }.map(\.cont)
            requestWaiters.removeAll { $0.count <= lines.count }
            return ready
        }
        for cont in ready { cont.resume() }
    }

    fileprivate func reply() async -> String? {
        await withCheckedContinuation { cont in
            let ready: String?? = lock.withLock {
                guard !replies.isEmpty else {
                    waiters.append(cont)
                    return nil
                }
                return .some(replies.removeFirst())
            }
            if let ready { cont.resume(returning: ready) }
        }
    }
}

private final class GatedStream: DaemonByteStream, @unchecked Sendable {
    private let daemon: GatedDaemon
    init(daemon: GatedDaemon) { self.daemon = daemon }
    func send(_ data: Data) async throws { daemon.record(data) }
    func receive() async throws -> Data {
        guard let line = await daemon.reply() else { throw DaemonClientError.eof }
        return Data(line.utf8) + [0x0A]
    }
    func close() {}
}

/// Returns once the observed state `condition` reads is true. No clock: a state that never comes
/// hangs the test until its time limit fails it.
@MainActor private func until(_ condition: @escaping @MainActor @Sendable () -> Bool) async {
    for await met in Observations(condition) where met { return }
}

private func spawnResult(_ agentId: String) -> String {
    #"{"type":"spawn_result","agent_id":"\#(agentId)","status":"running"}"#
}

private func refusal(_ message: String) -> String {
    #"{"type":"error","code":"REFUSED","message":"\#(message)"}"#
}

private func agent(_ id: String, name: String? = nil, placement: SpawnPlacement? = nil) -> AgentModel {
    AgentModel(
        id: id, name: name ?? id, agentType: "claude", status: .running, prompt: "", startedAt: "",
        placement: placement)
}

/// One local project on a temporary root, wired to `daemon`.
@MainActor private struct Fixture {
    let root: URL
    let registry = WorkspaceRegistry()
    let app = AppState(service: StubWorkspaceService(), followsLocalDaemon: false)
    let daemon = GatedDaemon()
    let project: ProjectState

    init(_ name: String) {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("ag1-\(name)-\(UUID())")
        try? FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        let daemon = self.daemon
        let registry = self.registry
        let path = root.path
        project = DaemonEndpoint.$transportOverride.withValue({ _ in daemon }) {
            ProjectState(
                projectRoot: path, service: StubWorkspaceService(), registry: registry,
                endpoint: .local, host: LocalProjectHost.shared)
        }
        project.appState = app
        project.retryDelay = .zero
    }

    var workspaces: [Workspace] { registry.workspaces(forProject: project.projectId) }

    var rows: [SidebarRowSnapshot] {
        SidebarTree.rowSnapshots(
            SidebarTree.build(projects: [project], machines: [], workspacesByProject: registry.workspacesByProject))
    }

    func row(_ workspace: Workspace) -> SidebarRenderState.WorkspaceRenderState {
        SidebarRenderState.workspace(workspace, in: project)
    }

    func tearDown() {
        registry.forgetProject(project.projectId)
        try? FileManager.default.removeItem(at: root)
    }
}

@Suite(.serialized)
@MainActor
struct OptimisticSpawnTests {

    @Test(.timeLimit(.minutes(1)))
    func givenASpawnClickThePlaceholderRowAndTabShowBeforeAnythingAwaits() async throws {
        let fixture = Fixture("placeholder")
        defer { fixture.tearDown() }

        let clicked = ContinuousClock.now
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        let shown = clicked.duration(to: .now)

        // No await has run: the row, its title and the selection are already there.
        let placeholder = try #require(fixture.workspaces.only)
        #expect(fixture.row(placeholder).title == "New Claude")
        #expect(fixture.row(placeholder).process == .starting)
        let tab = try #require(placeholder.surfaces.only?.surface)
        #expect(tab.content == .empty)
        #expect(fixture.project.placeholder(workspaceId: placeholder.id, surface: tab)?.title == "New Claude")
        #expect(fixture.app.pendingSelectWorkspaceId == placeholder.id)
        let ms = Double(shown.components.attoseconds) / 1e15 + Double(shown.components.seconds) * 1000
        print(String(format: "PERF AG-1 spawn click → placeholder row: %.2fms (budget 100ms)", ms))
        #expect(shown < .milliseconds(100))

        // The request names the placeholder's tab: the token the snapshot is matched by.
        await fixture.daemon.received(1)
        let placement = try #require(fixture.daemon.requests.first?["placement"] as? [String: Any])
        #expect(placement["workspace"] as? String == placeholder.id)
        #expect(placement["surface"] as? Int == tab.id)
        fixture.daemon.answer(refusal("done"))
        await until { fixture.workspaces.isEmpty }
    }

    @Test(.timeLimit(.minutes(1)))
    func givenTheReplyThenTheSnapshotTheAgentFillsThePlaceholderRowInPlace() async throws {
        let fixture = Fixture("reply-first")
        defer { fixture.tearDown() }
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        let placeholder = try #require(fixture.workspaces.only)
        let before = fixture.rows

        fixture.daemon.answer(spawnResult("ag-new"))
        await until { fixture.registry.workspaceId(forAgent: "ag-new") != nil }

        // Bound to the agent the snapshot has not listed yet: same row, still the placeholder.
        #expect(fixture.workspaces.map(\.id) == [placeholder.id])
        let bound = try #require(fixture.workspaces.only)
        #expect(bound.agentIds == ["ag-new"])
        #expect(fixture.row(bound).title == "New Claude")
        #expect(fixture.row(bound).process == .starting)

        let token = SpawnPlacement(workspace: placeholder.id, surface: 0)
        fixture.project.applyStatusEvent(
            rootAgents: [agent("ag-new", name: "Reviewer", placement: token)], worktrees: [])

        #expect(fixture.project.optimistic.isEmpty)
        let real = try #require(fixture.workspaces.only)
        #expect(real.id == placeholder.id)
        #expect(real.agentIds == ["ag-new"])
        #expect(fixture.row(real).title == "Reviewer")
        #expect(fixture.row(real).process == .running)
        // The row diff redraws the one row; nothing is added, removed or moved.
        let change = SidebarTree.change(from: before, to: fixture.rows)
        #expect(change != .structure)
        #expect(change != .unchanged)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenTheSnapshotListsTheAgentBeforeTheReplyItFillsThePlaceholderOnce() async throws {
        let fixture = Fixture("snapshot-first")
        defer { fixture.tearDown() }
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        let placeholder = try #require(fixture.workspaces.only)
        let token = SpawnPlacement(workspace: placeholder.id, surface: 0)

        fixture.project.applyStatusEvent(rootAgents: [agent("ag-new", placement: token)], worktrees: [])

        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.workspaces.map(\.id) == [placeholder.id])
        #expect(fixture.workspaces.only?.agentIds == ["ag-new"])

        fixture.daemon.answer(spawnResult("ag-new"))
        await until { fixture.project.answeredRequests == 1 }
        #expect(fixture.workspaces.map(\.id) == [placeholder.id])
        #expect(fixture.workspaces.only?.agentIds == ["ag-new"])
    }

    @Test(.timeLimit(.minutes(1)))
    func givenARefusedSpawnThePlaceholderGoesAndTheDaemonsMessageShows() async throws {
        let fixture = Fixture("refused")
        defer { fixture.tearDown() }
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        #expect(fixture.workspaces.count == 1)

        fixture.daemon.answer(refusal("agent name already exists"))
        await until { fixture.workspaces.isEmpty }

        #expect(fixture.workspaces.isEmpty)
        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.app.toast?.text == "agent name already exists")
    }

    @Test(.timeLimit(.minutes(1)))
    func givenASlowSpawnThePlaceholderSaysStillStartingAndTheLateReplyStillFillsIt() async throws {
        let fixture = Fixture("slow")
        defer { fixture.tearDown() }
        fixture.project.spawnSlowAfter = .milliseconds(50)
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        let placeholder = try #require(fixture.workspaces.only)
        #expect(fixture.row(placeholder).process == .starting)

        await until { fixture.project.optimistic.spawns.first?.isSlow == true }

        // Past the threshold: still waiting, no error, same row.
        #expect(fixture.workspaces.map(\.id) == [placeholder.id])
        let waiting = try #require(fixture.workspaces.only)
        #expect(fixture.row(waiting).process == .stillStarting)
        #expect(fixture.app.toast == nil)

        fixture.daemon.answer(spawnResult("ag-new"))
        await until { fixture.registry.workspaceId(forAgent: "ag-new") != nil }

        #expect(fixture.registry.workspaceId(forAgent: "ag-new") == placeholder.id)
        #expect(fixture.workspaces.count == 1)
        #expect(fixture.app.pendingSelectWorkspaceId == placeholder.id)
        #expect(fixture.app.toast == nil)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenAReplyNoSnapshotConfirmsThePlaceholderGoesAtItsDeadlineWithoutAnError() async throws {
        let fixture = Fixture("unconfirmed")
        defer { fixture.tearDown() }
        fixture.project.spawnSettleTimeout = .milliseconds(50)
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)

        fixture.daemon.answer(spawnResult("ag-gone"))
        await until { fixture.workspaces.isEmpty }

        #expect(fixture.workspaces.isEmpty)
        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.app.toast == nil)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenTheConnectionDropsMidSpawnThePlaceholderGoesAndSaysSo() async throws {
        let fixture = Fixture("dropped")
        defer { fixture.tearDown() }
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)

        // Written, then dropped: the daemon may have run it, so it is not resent.
        fixture.daemon.answer(nil)
        await until { fixture.workspaces.isEmpty }

        #expect(fixture.workspaces.isEmpty)
        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.daemon.requests.count == 1)
        #expect(fixture.app.toast?.text == "The daemon did not confirm the spawn. Check the sidebar before trying again.")
    }

    @Test(.timeLimit(.minutes(1)))
    func givenTheAppRestartsMidSpawnTheSavedPlaceholderIsFilledByPlacementOrPruned() async throws {
        let fixture = Fixture("restart")
        defer { fixture.tearDown() }
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        let placeholder = try #require(fixture.workspaces.only)
        // The layout was written before the request went out.
        await fixture.daemon.received(1)
        let token = SpawnPlacement(workspace: placeholder.id, surface: 0)
        let root = fixture.project.projectId

        // Relaunched, and the spawn ran: the manifest records the agent's placement.
        let relaunched = WorkspaceRegistry()
        defer { relaunched.forgetProject(root) }
        relaunched.reconcile(projectRoot: root, rootAgents: [agent("ag-new", placement: token)], worktrees: [])
        #expect(relaunched.workspaces(forProject: root).map(\.id) == [placeholder.id])
        #expect(relaunched.workspaceId(forAgent: "ag-new") == placeholder.id)

        // Relaunched, and the spawn never ran: no reservation survives, so the empty row goes.
        let empty = WorkspaceRegistry()
        defer { empty.forgetProject(root) }
        empty.reconcile(projectRoot: root, rootAgents: [], worktrees: [])
        #expect(empty.workspaces(forProject: root).isEmpty)

        fixture.daemon.answer(refusal("done"))
    }

    @Test(.timeLimit(.minutes(1)))
    func givenThePlaceholderRowIsClosedBeforeTheReplyTheAgentIsKilled() async throws {
        let fixture = Fixture("closed")
        defer { fixture.tearDown() }
        fixture.project.createAgent(agent: "claude", prompt: "", selection: nil)
        let placeholder = try #require(fixture.workspaces.only)

        fixture.registry.closeWorkspace(placeholder.id)
        #expect(fixture.workspaces.isEmpty)
        fixture.daemon.answer(spawnResult("ag-new"))
        await fixture.daemon.received(2)

        let kill = try #require(fixture.daemon.requests.last)
        #expect(kill["type"] as? String == "kill")
        #expect(fixture.workspaces.isEmpty)
        #expect(fixture.project.optimistic.spawns.isEmpty)
        #expect(fixture.project.optimistic.kills == ["ag-new"])
        fixture.daemon.answer(#"{"type":"kill_result","killed":["ag-new"],"exit_codes":{}}"#)
    }

    @Test func givenAnAgentNamesItselfItsRowTabAndRosterFollow() throws {
        let fixture = Fixture("names-itself")
        defer { fixture.tearDown() }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1", name: "New Claude")], worktrees: [])
        let workspace = try #require(fixture.workspaces.only)
        // What the open tab and the chat pane observe.
        let slot = try #require(fixture.project.agentIndex.slot(for: "ag-1"))
        let before = fixture.rows

        fixture.project.applyStatusEvent(
            rootAgents: [agent("ag-1", name: "Login page redirect loop")], worktrees: [])

        #expect(fixture.row(workspace).title == "Login page redirect loop")
        #expect(slot.agent?.displayName == "Login page redirect loop")
        #expect(fixture.project.agentIndex.roster.names["ag-1"] == "Login page redirect loop")
        // The row redraws in place: same rows, so selection, scroll and expansion stay.
        guard case .rows(let changed) = SidebarTree.change(from: before, to: fixture.rows) else {
            Issue.record("Expected only the agent's row to change")
            return
        }
        #expect(changed.count == 1)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenATabSpawnTheTabShowsThePlaceholderUntilTheAgentArrives() async throws {
        let fixture = Fixture("tab")
        defer { fixture.tearDown() }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1", name: "First")], worktrees: [])
        let workspace = try #require(fixture.workspaces.only)
        let surfaceId = try #require(fixture.registry.newTab(workspaceId: workspace.id, leafId: workspace.focusedLeafId))
        let tab = try #require(fixture.registry.workspace(id: workspace.id)?.surface(id: surfaceId))

        fixture.project.spawnAgentForSurface(
            agent: "codex", prompt: "", workspaceId: workspace.id, surfaceId: surfaceId)

        #expect(fixture.project.placeholder(workspaceId: workspace.id, surface: tab)?.title == "New Codex")
        // The row holds a real agent, so it keeps its own title.
        #expect(fixture.row(try #require(fixture.workspaces.only)).title == "First")

        fixture.daemon.answer(spawnResult("ag-2"))
        await until { fixture.registry.workspaceId(forAgent: "ag-2") == workspace.id }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1", name: "First"), agent("ag-2")], worktrees: [])

        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.workspaces.map(\.id) == [workspace.id])
        #expect(fixture.workspaces.only?.agentIds == ["ag-1", "ag-2"])
    }
}

@Suite(.serialized)
@MainActor
struct OptimisticKillTests {

    @Test(.timeLimit(.minutes(1)))
    func givenAKillTheRowGoesAtOnceAndComesBackWhenTheDaemonRefuses() async throws {
        let fixture = Fixture("kill-refused")
        defer { fixture.tearDown() }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1")], worktrees: [])
        #expect(fixture.registry.workspaceId(forAgent: "ag-1") != nil)

        fixture.project.killAgent("ag-1")

        #expect(fixture.registry.workspaceId(forAgent: "ag-1") == nil)
        #expect(fixture.project.agent(byId: "ag-1") == nil)

        fixture.daemon.answer(refusal("agent is protected"))
        await until { fixture.project.agent(byId: "ag-1") != nil }

        #expect(fixture.registry.workspaceId(forAgent: "ag-1") != nil)
        #expect(fixture.app.toast?.text == "agent is protected")
    }

    @Test(.timeLimit(.minutes(1)))
    func givenAKillTheConnectionDropsTwiceTheRowComesBackWithoutAnError() async throws {
        let fixture = Fixture("kill-transport")
        defer { fixture.tearDown() }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1")], worktrees: [])

        fixture.project.killAgent("ag-1")
        #expect(fixture.project.agent(byId: "ag-1") == nil)
        // A kill is safe to resend, so it is retried once before it counts as failed.
        fixture.daemon.answer(nil)
        fixture.daemon.answer(nil)
        await until { fixture.project.agent(byId: "ag-1") != nil }

        #expect(fixture.registry.workspaceId(forAgent: "ag-1") != nil)
        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.daemon.requests.count == 2)
        #expect(fixture.app.toast == nil)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenAKillAnsweredWithSomethingElseTheRowComesBack() async throws {
        let fixture = Fixture("kill-odd-reply")
        defer { fixture.tearDown() }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1")], worktrees: [])

        fixture.project.killAgent("ag-1")
        fixture.daemon.answer(#"{"type":"health_report","pid":42,"uptime_seconds":7,"protocol_version":1,"agent_count":2}"#)
        await until { fixture.project.agent(byId: "ag-1") != nil }

        #expect(fixture.project.optimistic.isEmpty)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenACancelledKillRequestItCountsAsFailed() async throws {
        let fixture = Fixture("kill-cancelled")
        defer { fixture.tearDown() }
        let failures = FailureCount()

        let task = fixture.project.sendDaemonRequest(
            .kill(projectRoot: fixture.project.projectRoot, target: .agent("ag-1")), onFailure: { failures.count += 1 }
        ) { _ in }
        task.cancel()
        await task.value

        #expect(failures.count == 1)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenAConfirmedKillTheSnapshotStillListsPastItsDeadlineTheRowComesBack() async throws {
        let fixture = Fixture("kill-unwritten")
        defer { fixture.tearDown() }
        fixture.project.killSettleTimeout = .milliseconds(50)
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1")], worktrees: [])

        fixture.project.killAgent("ag-1")
        fixture.daemon.answer(#"{"type":"kill_result","killed":["ag-1"],"exit_codes":{}}"#)
        // The daemon could not write the manifest: every snapshot still lists the agent.
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1")], worktrees: [])
        await until { fixture.project.agent(byId: "ag-1") != nil }

        #expect(fixture.registry.workspaceId(forAgent: "ag-1") != nil)
        #expect(fixture.project.optimistic.isEmpty)
    }

    @Test(.timeLimit(.minutes(1)))
    func givenAConfirmedKillTheRowStaysGoneUntilTheSnapshotDropsTheAgent() async throws {
        let fixture = Fixture("kill-confirmed")
        defer { fixture.tearDown() }
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1"), agent("ag-2")], worktrees: [])

        fixture.project.killAgent("ag-1")
        fixture.daemon.answer(#"{"type":"kill_result","killed":["ag-1"],"exit_codes":{}}"#)
        await until { fixture.project.answeredRequests == 1 }

        // A snapshot taken before the kill landed still lists the agent.
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1"), agent("ag-2")], worktrees: [])
        #expect(fixture.project.agent(byId: "ag-1") == nil)
        #expect(fixture.registry.workspaceId(forAgent: "ag-1") == nil)

        fixture.project.applyStatusEvent(rootAgents: [agent("ag-2")], worktrees: [])
        #expect(fixture.project.optimistic.isEmpty)
        #expect(fixture.project.allAgents.map(\.id) == ["ag-2"])
    }

    @Test(.timeLimit(.minutes(1)))
    func givenKillAllTheAgentsTheDaemonSkippedComeBack() async throws {
        let fixture = Fixture("kill-all")
        defer { fixture.tearDown() }
        let trees = [
            WorktreeModel(
                id: "wt-1", name: "wt-1", path: "/tmp/wt-1", branch: "pu/wt-1", status: "active",
                agents: [agent("ag-2")])
        ]
        fixture.project.applyStatusEvent(rootAgents: [agent("ag-1")], worktrees: trees)

        fixture.project.killAllAgents()
        #expect(fixture.project.allAgents.isEmpty)

        fixture.daemon.answer(#"{"type":"kill_result","killed":["ag-2"],"exit_codes":{},"skipped":["ag-1"]}"#)
        await until { fixture.project.agent(byId: "ag-1") != nil }

        #expect(fixture.project.allAgents.map(\.id) == ["ag-1"])
        #expect(fixture.project.optimistic.kills == ["ag-2"])
    }
}

@MainActor private final class FailureCount {
    var count = 0
}

private extension Array {
    /// The sole element, nil when there is not exactly one.
    var only: Element? { count == 1 ? first : nil }
}
#endif
