import Foundation
import Testing

@testable import PurePoint

// The palette's Location (MESH-FOUNDATION) and fetch-first creation (MESH-PROJ.5, contract C6):
// the wire, one location per computer (cloning first where the project isn't), its default,
// where the palette's answer goes, the per-project last location, and a fetch failure that
// creates nothing until the person explicitly chooses "Use local <base>". Pure model: runs in
// both targets, so the iPad is held to the same Location. The C6 fixtures are the same on
// Windows (`locationPicker.test.ts`).

private struct PickerTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private let createFixture =
    #"{"type":"create_worktree","project_root":"/Users/me/notes","name":"feature","base":"main","fetch_base":true}"#
private let retryFixture =
    #"{"type":"create_worktree","project_root":"/Users/me/notes","name":"feature","base":"main","allow_local_base":true}"#
private let spawnFixture =
    #"{"type":"spawn","project_root":"/Users/me/notes","prompt":"","agent":"claude","fetch_base":true}"#
private let failedFixture =
    #"{"type":"worktree_fetch_failed","project_root":"/Users/me/notes","base":"main","reason":"Could not resolve host: github.com","local_tip":"0123456789abcdef0123456789abcdef01234567"}"#
private let failedNoTipFixture =
    #"{"type":"worktree_fetch_failed","project_root":"/Users/me/notes","base":"main","reason":"Could not resolve host: github.com"}"#

private let notes = ProjectIdentity(
    projectId: "p-abcdefghijklmnop", remoteKey: "github.com/me/notes", remoteURL: "git@github.com:me/notes.git",
    defaultBranch: "main", currentBranch: "main", head: "0123456789abcdef0123456789abcdef01234567")
private let other = ProjectIdentity(
    projectId: "p-zyxwvutsrqponmlk", remoteKey: "github.com/me/other", remoteURL: "git@github.com:me/other.git",
    defaultBranch: "main", currentBranch: "main", head: "89abcdef0123456789abcdef0123456789abcdef")

@MainActor
private func checkout(
    _ root: String, machine: UUID? = nil, identity: ProjectIdentity?, transport: PickerRecordingTransport? = nil,
    registry: WorkspaceRegistry? = nil
) -> ProjectState {
    let make = {
        ProjectState(
            projectRoot: root, service: PickerTestWorkspaceService(), registry: registry,
            endpoint: machine.map { DaemonEndpoint.machine($0) } ?? .local, host: UnavailableProjectHost())
    }
    let project: ProjectState
    if let transport {
        let provider: DaemonEndpoint.TransportProvider = { _ in transport }
        project = DaemonEndpoint.$transportOverride.withValue(provider, operation: make)
        project.retryDelay = .zero
    } else {
        project = make()
    }
    project.applyIdentity(identity)
    return project
}

/// Answers every request with `create_worktree_result` and keeps each request's type, and the
/// workspace a spawn names.
private final class PickerRecordingTransport: DaemonTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var received: [String] = []
    private var placed: [String] = []
    /// The daemon's answer to every request; nil never answers.
    private let reply: String?

    init(reply: String? = #"{"type":"create_worktree_result","worktree_id":"wt-new"}"#) { self.reply = reply }

    var requests: [String] { lock.withLock { received } }
    var placedWorkspaces: [String] { lock.withLock { placed } }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        PickerRecordingStream(reply: reply) { [weak self] data in
            let request = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            let type = request?["type"] as? String
            let workspace = (request?["placement"] as? [String: Any])?["workspace"] as? String
            self?.lock.withLock {
                self?.received.append(type ?? "?")
                if let workspace { self?.placed.append(workspace) }
            }
        }
    }
}

private final class PickerRecordingStream: DaemonByteStream, @unchecked Sendable {
    private let reply: String?
    private let record: @Sendable (Data) -> Void

    init(reply: String?, record: @escaping @Sendable (Data) -> Void) {
        self.reply = reply
        self.record = record
    }

    func send(_ data: Data) async throws { record(data) }
    func receive() async throws -> Data {
        guard let reply else {
            try await Task.sleep(for: .seconds(60))
            throw CancellationError()
        }
        return Data(reply.utf8) + [0x0A]
    }
    func close() {}
}

@MainActor
private func waitUntil(_ condition: () -> Bool) async {
    let deadline = ContinuousClock.now + .seconds(10)
    while !condition(), ContinuousClock.now < deadline {
        try? await Task.sleep(for: .milliseconds(5))
    }
}

@MainActor
private func machine(
    _ name: String, state: MachineConnectionState = .connected(.running), projects: [ProjectState],
    protocol version: Int? = DaemonProtocol.projectPlacementProtocol, meshMemberId: String? = nil
) -> MachineState {
    let machine = MachineState(
        machine: Machine(name: name, meshMemberId: meshMemberId ?? "m-\(name)"), appState: nil, registry: nil,
        snapshots: MachineCheckoutSnapshotStore(defaults: nil))
    machine.replaceProjectsForTesting(projects)
    machine.setStateForTesting(state)
    machine.setDaemonProtocolForTesting(version)
    return machine
}

private func json(_ text: String) throws -> NSDictionary {
    try #require(try JSONSerialization.jsonObject(with: Data(text.utf8)) as? NSDictionary)
}

private func json(_ request: DaemonRequest) throws -> NSDictionary {
    try #require(try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as? NSDictionary)
}

private func decode(_ text: String) throws -> DaemonResponse {
    try JSONDecoder().decode(DaemonResponse.self, from: Data(text.utf8))
}

@Suite(.serialized)
@MainActor
struct LocationPickerTests {
    /// An app with `projects` as its Local checkouts and `machines`, whose daemon takes every
    /// change to the hub-side project settings (MESH-PROJ.6).
    private func app(
        _ projects: [ProjectState], machines: [MachineState] = [],
        localProtocol: Int? = DaemonProtocol.projectPlacementProtocol
    ) -> AppState {
        let app = AppState(service: PickerTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false)
        app.meshAdminSendForTesting = { _ in Data(#"{"type":"ok"}"#.utf8) }
        for project in projects { project.appState = app }
        for machine in machines {
            for project in machine.projects { project.appState = app }
        }
        app.projects = projects
        app.machines = machines
        app.noteLocalDaemonProtocol(localProtocol)
        // Never the real local daemon; a test that wants a report sets its own.
        app.projectLocationsForTesting = { _ in nil }
        return app
    }

    /// `notes` at Local, at studio and at attic, the last offline.
    private func threeLocations() -> (app: AppState, local: ProjectState, studio: MachineState, attic: MachineState) {
        let local = checkout("/Users/me/notes", identity: notes)
        let studio = machine("studio", projects: [checkout("/srv/notes", machine: UUID(), identity: notes)])
        let attic = machine(
            "attic", state: .offline("Connection refused"),
            projects: [checkout("/home/me/notes", machine: UUID(), identity: notes)])
        return (app([local], machines: [studio, attic]), local, studio, attic)
    }

    // MARK: - Wire (C6)

    @Test func givenTheC6FixturesShouldEncodeAndDecodeExactly() throws {
        let create = DaemonRequest.createWorktree(
            projectRoot: "/Users/me/notes", name: "feature", base: "main", fetchBase: true)
        #expect(try json(create) == json(createFixture))
        let retry = DaemonRequest.createWorktree(
            projectRoot: "/Users/me/notes", name: "feature", base: "main", allowLocalBase: true)
        #expect(try json(retry) == json(retryFixture))
        let spawn = DaemonRequest.spawn(projectRoot: "/Users/me/notes", prompt: "", fetchBase: true)
        #expect(try json(spawn) == json(spawnFixture))

        guard case .worktreeFetchFailed(let failure) = try decode(failedFixture) else {
            Issue.record("worktree_fetch_failed did not decode")
            return
        }
        #expect(
            failure
                == WorktreeFetchFailure(
                    projectRoot: "/Users/me/notes", base: "main", reason: "Could not resolve host: github.com",
                    localTip: "0123456789abcdef0123456789abcdef01234567"))
        guard case .worktreeFetchFailed(let noTip) = try decode(failedNoTipFixture) else {
            Issue.record("worktree_fetch_failed without local_tip did not decode")
            return
        }
        #expect(noTip.localTip == nil)
    }

    @Test func givenTheFlagsOffShouldLeaveThemOutForAnOlderDaemon() throws {
        let plain = try json(DaemonRequest.createWorktree(projectRoot: "/r", name: "w"))
        #expect(plain["fetch_base"] == nil)
        #expect(plain["allow_local_base"] == nil)
        let spawn = try json(DaemonRequest.spawn(projectRoot: "/r", prompt: "p"))
        #expect(spawn["fetch_base"] == nil)
        #expect(spawn["allow_local_base"] == nil)
    }

    @Test func givenAProjectShouldFetchItsBaseOnlyWithARemoteOnAProtocol24Daemon() {
        #expect(WorktreeLocationPicker.fetchesBase(notes, speaksProjectPlacement: true))
        #expect(!WorktreeLocationPicker.fetchesBase(notes, speaksProjectPlacement: false))
        #expect(
            !WorktreeLocationPicker.fetchesBase(
                ProjectIdentity(projectId: "l-qrstuvwxyzabcdef"), speaksProjectPlacement: true))
        #expect(!WorktreeLocationPicker.fetchesBase(nil, speaksProjectPlacement: true))
    }

    @Test func givenADaemonBelowProtocol24ShouldCreateFromTheLocalBase() throws {
        // studio is on protocol 23: it would parse `fetch_base` and ignore it, so none is sent.
        let local = checkout("/Users/me/notes", identity: notes)
        let studio = machine(
            "studio", projects: [checkout("/srv/notes", machine: UUID(), identity: notes)],
            protocol: DaemonProtocol.projectPlacementProtocol - 1)
        let app = app([local], machines: [studio])
        #expect(!app.fetchesBase(at: try #require(studio.projects.first)))
        // An unknown protocol (not reported yet) is treated the same way; Local on 24 fetches.
        #expect(app.fetchesBase(at: local))
        app.noteLocalDaemonProtocol(nil)
        #expect(!app.fetchesBase(at: local))
    }

    // MARK: - Locations

    @Test func givenCheckoutsOnSeveralComputersShouldOfferEachOnceInOrderWithUnreachableDisabled() throws {
        let (app, local, studio, attic) = threeLocations()
        let group = try #require(app.projectGroup(containing: local))
        let options = WorktreeLocationPicker.spawnLocations(for: group, computers: app.openAtComputers)
        #expect(options.map(\.name) == [app.localMachineName, "attic", "studio"])
        #expect(options.map(\.id) == ["local", attic.machine.id.uuidString, studio.machine.id.uuidString])
        #expect(options.map(\.checkoutId) == [local.projectId, attic.projects.first?.projectId, studio.projects.first?.projectId])
        #expect(options.map(\.isEnabled) == [true, false, true])
        #expect(options[1].unavailableReason == "attic is offline: Connection refused")
        #expect(options[1].title == "attic — attic is offline: Connection refused")
    }

    @Test func givenAComputerWithoutTheProjectShouldOfferToCloneItThere() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let lab = machine("lab", projects: [])
        let old = machine("old", projects: [], protocol: DaemonProtocol.projectPlacementProtocol - 1)
        let app = app([local], machines: [lab, old])
        let group = try #require(app.projectGroup(containing: local))
        let options = WorktreeLocationPicker.spawnLocations(for: group, computers: app.openAtComputers)
        // `old` can't clone (protocol 23), so it isn't offered.
        #expect(options.map(\.name) == [app.localMachineName, "lab"])
        #expect(options[1].clonesFirst)
        #expect(options[1].machineId == lab.machine.id)
        #expect(options[1].title == "lab (clones first)")

        // A project with no remote has nothing to clone.
        let unpublished = checkout("/Users/me/scratch", identity: ProjectIdentity(projectId: "l-qrstuvwxyzabcdef"))
        let alone = self.app([unpublished], machines: [lab])
        let scratch = try #require(alone.projectGroup(containing: unpublished))
        #expect(WorktreeLocationPicker.spawnLocations(for: scratch, computers: alone.openAtComputers).count == 1)
    }

    @Test func givenTwoClonesOnOneComputerShouldOfferTheOneThePaletteOpenedFrom() throws {
        let first = checkout("/Users/me/notes", identity: notes)
        let second = checkout("/Users/me/notes-2", identity: notes)
        let app = app([first, second])
        let group = try #require(app.projectGroup(containing: first))
        #expect(WorktreeLocationPicker.spawnLocations(for: group, computers: []).map(\.checkoutId) == [first.projectId])
        #expect(
            WorktreeLocationPicker.spawnLocations(for: group, computers: [], preferring: second.projectId)
                .map(\.checkoutId) == [second.projectId])
        #expect(app.spawnLocationChoice(for: second)?.selected?.checkoutId == second.projectId)
    }

    // MARK: - Roles (ROLE-13)

    /// The person approves on this computer, whose approvals go along with what it starts elsewhere.
    @Test func givenAnAgentOnAnotherComputerShouldOfferItsRolesAndApproveThemHere() async throws {
        let listed = { (digest: String, approved: Bool) in
            #"{"type":"role_list","roles":[{"name":"reviewer","place":"project","approved":\#(approved),"digest":"\#(digest)","content":"x","role":{"description":"","permissions":[]}}]}"#
        }
        let here = PickerRecordingTransport(reply: listed("same", true))
        let there = PickerRecordingTransport(reply: listed("same", false))
        let local = checkout("/Users/me/notes", identity: notes, transport: here)
        let remote = checkout("/srv/notes", machine: UUID(), identity: notes, transport: there)
        let studio = machine("studio", projects: [remote])

        let source = app([local], machines: [studio]).roles(from: remote, at: nil)
        let role = try #require(await source.list()?.first)
        #expect(role.approved)
        let approve = try #require(source.approve)
        #expect(await approve(role) == nil)
        #expect(here.requests.last == "role_approve")

        // Not what this computer has, which can't speak for it.
        let changed = RoleInfo(name: "reviewer", approved: false, digest: "other", content: "y")
        #expect(await approve(changed)?.contains("pu role approve reviewer") == true)
        #expect(here.requests.count { $0 == "role_approve" } == 1)
        #expect(there.requests == ["role_list"])

        // With no checkout here there is nothing to approve it by.
        #expect(app([], machines: [studio]).roles(from: remote, at: nil).approve == nil)
    }

    // MARK: - Default

    @Test func givenThePaletteFromACheckoutShouldStartOnItsComputerThenTheStoredThenTheFirst() throws {
        let (app, local, studio, attic) = threeLocations()
        let options = WorktreeLocationPicker.spawnLocations(
            for: try #require(app.projectGroup(containing: local)), computers: app.openAtComputers)
        let studioCheckout = try #require(studio.projects.first)
        let studioId = studio.machine.id.uuidString

        #expect(WorktreeLocationPicker.defaultLocation(options, from: studioCheckout.projectId, stored: "local") == studioId)
        #expect(WorktreeLocationPicker.defaultLocation(options, from: nil, stored: studioId) == studioId)
        // Stored at an offline computer, and opened from none: the first that can be used.
        #expect(
            WorktreeLocationPicker.defaultLocation(options, from: nil, stored: attic.machine.id.uuidString) == "local")
        #expect(app.spawnLocationChoice(for: studioCheckout)?.selected?.name == "studio")
        #expect(app.spawnLocationChoice(for: local)?.selected?.id == "local")
    }

    @Test func givenTheLocalDaemonStoppedShouldStayOnLocalWithItsReasonAndStartNowhere() throws {
        let (app, local, _, _) = threeLocations()
        app.noteLocalDaemonConnection(false)
        let choice = try #require(app.spawnLocationChoice(for: local))
        let localOption = try #require(choice.options.first { $0.id == "local" })
        #expect(!localOption.isEnabled)
        #expect(localOption.unavailableReason == "\(app.localMachineName): Daemon stopped")
        #expect(choice.selectedId == "local")
        #expect(choice.selected == nil)
        #expect(choice.blockedReason == localOption.unavailableReason)
    }

    @Test func givenTheCloneItOpenedFromCannotBeUsedShouldNotOfferAnotherCloneThere() throws {
        let studioId = UUID()
        let up = checkout("/srv/a", machine: studioId, identity: notes)
        let loading = checkout("/srv/b", machine: studioId, identity: notes)
        let location = CheckoutLocation.local(name: "studio")
        var down = location
        down.health = .offline("down")
        for checkouts in [
            [ProjectCheckout(project: up, location: location), ProjectCheckout(project: loading, location: down)],
            [ProjectCheckout(project: loading, location: down), ProjectCheckout(project: up, location: location)],
        ] {
            let group = ProjectGroup(id: "p", name: "notes", remoteKey: nil, checkouts: checkouts)
            let offered = WorktreeLocationPicker.spawnLocations(for: group, computers: [], preferring: loading.projectId)
            #expect(offered.map(\.checkoutId) == [loading.projectId])
        }
    }

    // MARK: - The machine an agent starts on (MESH-ISSUE.115)

    private static let started = #"{"type":"spawn_result","worktree_id":null,"agent_id":"ag-new","status":"running"}"#

    /// What filling a tab in studio's workspace came to.
    private struct FilledTab {
        let app: AppState
        let registry: WorkspaceRegistry
        let studio: ProjectState
        /// The requests each computer got, and the workspace studio's spawn named.
        let local: PickerRecordingTransport
        let remote: PickerRecordingTransport
        let workspaceId: String
        let tab: Int

        @MainActor var workspace: Workspace? { registry.workspace(id: workspaceId) }
    }

    /// Fills a new tab in studio's workspace, while this computer's checkout is the active project,
    /// with an agent on the computer `choose` leaves chosen. The tab is beside studio's agent, or
    /// `alone` in a pane of its own.
    private func newTabOnStudio(
        localWorkspace: String = "ws-l", studioWorkspace: String = "ws-s", alone: Bool = false,
        localReply: String? = nil, choose: (SpawnLocationChoice) -> Void = { _ in }
    ) async throws -> FilledTab {
        let registry = WorkspaceRegistry(loadWorkspaces: { _ in [] })
        let localTransport = PickerRecordingTransport(reply: localReply)
        let studioTransport = PickerRecordingTransport(reply: nil)
        let local = checkout("/Users/me/notes", identity: notes, transport: localTransport, registry: registry)
        let remote = checkout(
            "/srv/notes", machine: UUID(), identity: notes, transport: studioTransport, registry: registry)
        let app = app([local], machines: [machine("studio", projects: [remote])])
        app.registry = registry
        app.activeProjectRoot = local.projectId
        for (project, agent, id) in [(local, "ag-l", localWorkspace), (remote, "ag-s", studioWorkspace)] {
            registry.registerRemoteProject(
                project.projectId, restored: [.adopting(agentId: agent, container: .projectRoot, id: id)]
            ) { _, _ in }
        }

        let shown = try #require(registry.workspaces(forProject: remote.projectId).first)
        let tab = try #require(registry.newTab(workspaceId: shown.id, leafId: 0))
        if alone { registry.breakTab(workspaceId: shown.id, surfaceId: tab, axis: .horizontal) }
        let claude = try #require(AgentVariant.allVariants.first { $0.id == "claude" })
        let choice = try #require(app.spawnLocationChoice(for: remote, fillsTab: true))
        // The tab's own computer, unless the person changes it.
        #expect(choice.selected?.checkoutId == remote.projectId)
        choose(choice)
        PaneCellView.fillSurface(
            .spawnBuiltIn(variant: claude, prompt: "x"), workspaceId: shown.id, surfaceId: tab,
            at: choice, appState: app, registry: registry)
        await waitUntil { !(localTransport.requests + studioTransport.requests).isEmpty }
        return FilledTab(
            app: app, registry: registry, studio: remote, local: localTransport, remote: studioTransport,
            workspaceId: shown.id, tab: tab)
    }

    @Test func givenANewTabShouldStartItsAgentOnItsWorkspacesMachine() async throws {
        let filled = try await newTabOnStudio()
        #expect(filled.local.requests.isEmpty)
        #expect(filled.remote.requests == ["spawn"])
        #expect(filled.remote.placedWorkspaces == ["ws-s"])
        // The agent is for this tab.
        #expect(filled.registry.isReserved(workspaceId: filled.workspaceId, surfaceId: filled.tab))
    }

    @Test func givenBothMachinesHoldOneWorkspaceIdShouldStillStartOnTheTabsMachine() async throws {
        let filled = try await newTabOnStudio(localWorkspace: "ws-x", studioWorkspace: "ws-x")
        #expect(filled.local.requests.isEmpty)
        #expect(filled.remote.requests == ["spawn"])
        // Its daemon knows the workspace by the saved ID.
        #expect(filled.remote.placedWorkspaces == ["ws-x"])
    }

    @Test func givenAnotherMachineChosenInANewTabShouldOpenTheAgentInItsOwnWorkspaceThereAndCloseTheTab() async throws {
        let filled = try await newTabOnStudio(
            localReply: Self.started
        ) { $0.select("local") }
        #expect(filled.local.requests == ["spawn"])
        #expect(filled.remote.requests.isEmpty)
        let placed = try #require(filled.local.placedWorkspaces.first)
        #expect(placed != "ws-l" && placed != "ws-s")
        // The app goes to it, and the tab it was asked for in closes once it has opened.
        #expect(filled.app.pendingSelectWorkspaceId == placed)
        await waitUntil { filled.workspace?.surface(id: filled.tab) == nil }
        #expect(filled.workspace?.surface(id: filled.tab) == nil)
        #expect(filled.workspace?.agentIds == ["ag-s"])
    }

    @Test func givenTheTabIsAloneInItsPaneShouldKeepItWhenTheAgentOpensElsewhere() async throws {
        let filled = try await newTabOnStudio(
            alone: true, localReply: Self.started
        ) { $0.select("local") }
        let local = try #require(filled.app.projects.first)
        await waitUntil { filled.registry.workspaceId(forAgent: "ag-new") != nil }
        #expect(filled.registry.workspaceId(forAgent: "ag-new").flatMap(filled.registry.projectRoot) == local.projectId)
        #expect(filled.workspace?.surface(id: filled.tab)?.content == .empty)
    }

    @Test func givenTheAgentFailsToStartElsewhereShouldKeepTheTab() async throws {
        let filled = try await newTabOnStudio(
            localReply: #"{"type":"error","code":"SPAWN_FAILED","message":"no"}"#
        ) { $0.select("local") }
        await waitUntil { filled.app.toast != nil }
        #expect(filled.app.toast?.text.contains("no") == true)
        #expect(filled.workspace?.surface(id: filled.tab)?.content == .empty)
    }

    @Test func givenAFilledOrWaitingTabShouldNotCloseItAsALeftover() async throws {
        let filled = try await newTabOnStudio()
        // Its own agent is on the way.
        filled.registry.closeLeftoverTab(workspaceId: filled.workspaceId, surfaceId: filled.tab)
        #expect(filled.workspace?.surface(id: filled.tab) != nil)
        let file = try #require(
            filled.registry.newTab(workspaceId: filled.workspaceId, leafId: 0, content: .file(path: "/srv/notes/a")))
        filled.registry.closeLeftoverTab(workspaceId: filled.workspaceId, surfaceId: file)
        #expect(filled.workspace?.surface(id: file) != nil)
    }

    @Test func givenTheLocationShouldSayWhereEachItemGoes() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let remote = checkout("/srv/notes", machine: UUID(), identity: notes)
        let studio = machine("studio", projects: [remote])
        let lab = machine("lab", projects: [])
        let app = app([local], machines: [studio, lab])
        let here = app.localMachineName
        let agent = CommandPaletteItem.builtIn(try #require(AgentVariant.allVariants.first { $0.id == "claude" }))

        let tab = try #require(app.spawnLocationChoice(for: remote, fillsTab: true))
        #expect(tab.note(for: agent) == nil)
        #expect(tab.note(for: .files) == nil)
        tab.select("local")
        #expect(tab.note(for: agent) == "Opens in its own workspace on \(here), not in this tab.")
        #expect(tab.note(for: .files) == "Files stays on studio.")
        tab.select(lab.machine.id.uuidString)
        #expect(tab.note(for: agent) == "Clones the project on lab, then starts there.")

        let palette = try #require(app.spawnLocationChoice(for: remote))
        palette.select("local")
        #expect(palette.note(for: agent) == "Starts on \(here).")
        var updates = 0
        palette.onChange = { updates += 1 }
        palette.update(palette.options.map { option in
            var option = option
            option.unavailableReason = "\(option.name) is offline"
            return option
        })
        #expect(updates == 1)
        #expect(palette.note(for: agent) == "\(here) is offline. Choose another location, or try again later.")
        // The chosen computer's reason is in the note, the others' in the menu.
        #expect(palette.options.map { palette.title(of: $0) } == [here, "lab (clones first) — lab is offline", "studio — studio is offline"])
    }

    @Test func givenTheProjectRowShouldStartOnThisComputerEvenWhileItCannotBeUsed() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let remote = checkout("/srv/notes", machine: UUID(), identity: notes)
        let app = app([local], machines: [machine("studio", projects: [remote])])
        app.noteLocalDaemonConnection(false)
        let group = try #require(app.projectGroup(containing: local))
        #expect(group.primary === remote)
        #expect(group.spawnDefault === local)
        // A project that isn't on this computer starts where it is.
        let elsewhere = self.app([], machines: [machine("studio", projects: [remote])])
        #expect(elsewhere.projectGroup(containing: remote)?.spawnDefault === remote)
    }

    @Test func givenTheChosenMachineStopsAnsweringWhileThePaletteIsOpenShouldStartNothing() async throws {
        let localTransport = PickerRecordingTransport()
        let studioTransport = PickerRecordingTransport()
        let local = checkout("/Users/me/notes", identity: notes, transport: localTransport)
        let remote = checkout("/srv/notes", machine: UUID(), identity: notes, transport: studioTransport)
        let studio = machine("studio", projects: [remote])
        let app = app([local], machines: [studio])
        let choice = try #require(app.spawnLocationChoice(for: remote))
        #expect(choice.selected?.name == "studio")

        choice.update(choice.options.map { option in
            var option = option
            if option.name == "studio" { option.unavailableReason = "studio didn't answer in time" }
            return option
        })
        #expect(choice.selectedId == studio.machine.id.uuidString)
        #expect(choice.blockedReason == "studio didn't answer in time")
        start(app, from: remote, at: choice)

        #expect(app.toast?.text == "Nothing was started: studio didn't answer in time")
        // Choosing this computer is the only way to start there.
        choice.select("local")
        start(app, from: remote, at: choice)
        await waitUntil { !localTransport.requests.isEmpty }
        #expect(localTransport.requests == ["create_worktree"])
        #expect(studioTransport.requests.isEmpty)
    }

    @Test func givenAMachineStillConnectingWhenThePaletteOpensShouldStayOnIt() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let remote = checkout("/srv/notes", machine: UUID(), identity: notes)
        let studio = machine("studio", state: .connecting, projects: [remote])
        let app = app([local], machines: [studio])
        let choice = try #require(app.spawnLocationChoice(for: remote))
        #expect(choice.selectedId == studio.machine.id.uuidString)
        #expect(choice.blockedReason != nil)
        start(app, from: remote, at: choice)
        #expect(app.toast?.text.hasPrefix("Nothing was started") == true)
    }

    private func start(_ app: AppState, from checkout: ProjectState, at choice: SpawnLocationChoice) {
        app.handlePaletteResult(
            .createWorktree(name: "feature", nested: false), from: checkout, at: choice, selection: nil,
            parentWorktreeId: nil, definitions: app.definitionsState)
    }

    @Test func givenControlTabShouldStepThroughTheComputersThatCanBeUsedAndWrap() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let a = machine("a", projects: [checkout("/srv/notes", machine: UUID(), identity: notes)])
        let b = machine("b", state: .offline("down"), projects: [checkout("/srv/notes", machine: UUID(), identity: notes)])
        let c = machine("c", projects: [])
        let app = app([local], machines: [a, b, c])
        let choice = try #require(app.spawnLocationChoice(for: local))
        #expect(choice.options.map(\.name) == [app.localMachineName, "a", "b", "c"])
        choice.cycle(by: 1)
        #expect(choice.selected?.name == "a")
        choice.cycle(by: 1)
        #expect(choice.selected?.name == "c")
        choice.cycle(by: 1)
        #expect(choice.selected?.id == "local")
        choice.cycle(by: -1)
        #expect(choice.selected?.name == "c")
        choice.select(b.machine.id.uuidString)
        #expect(choice.selected?.name == "c")
    }

    // MARK: - Where the palette's answer goes

    @Test func givenAnotherComputerShouldCreateOnItsCheckoutAndRememberIt() async throws {
        let localTransport = PickerRecordingTransport()
        let studioTransport = PickerRecordingTransport()
        let local = checkout("/Users/me/notes", identity: notes, transport: localTransport)
        let studio = machine(
            "studio", projects: [checkout("/srv/notes", machine: UUID(), identity: notes, transport: studioTransport)])
        let app = app([local], machines: [studio])
        let choice = try #require(app.spawnLocationChoice(for: local))
        choice.select(studio.machine.id.uuidString)

        app.handlePaletteResult(
            .createWorktree(name: "feature", nested: false), from: local, at: choice,
            selection: .worktree("wt-1", projectId: local.projectId), parentWorktreeId: "wt-1",
            definitions: app.definitionsState)

        await waitUntil { !studioTransport.requests.isEmpty }
        #expect(studioTransport.requests == ["create_worktree"])
        #expect(localTransport.requests.isEmpty)
        // It is stored as its member ID, which every client of the mesh reads.
        #expect(app.projectSettings.lastLocations[notes.projectId!] == studio.machine.meshMemberId)
    }

    @Test func givenAChildWorktreeShouldStayWithItsParentWhateverTheLocation() async throws {
        let localTransport = PickerRecordingTransport()
        let studioTransport = PickerRecordingTransport()
        let local = checkout("/Users/me/notes", identity: notes, transport: localTransport)
        let studio = machine(
            "studio", projects: [checkout("/srv/notes", machine: UUID(), identity: notes, transport: studioTransport)])
        let app = app([local], machines: [studio])
        let choice = try #require(app.spawnLocationChoice(for: local))
        choice.select(studio.machine.id.uuidString)

        app.handlePaletteResult(
            .createWorktree(name: "child", nested: true), from: local, at: choice,
            selection: .worktree("wt-1", projectId: local.projectId), parentWorktreeId: "wt-1",
            definitions: app.definitionsState)

        await waitUntil { !localTransport.requests.isEmpty }
        #expect(localTransport.requests == ["nested_worktree"])
        #expect(studioTransport.requests.isEmpty)
        #expect(app.projectSettings.lastLocations[notes.projectId!] == nil)
    }

    @Test func givenAComputerWithoutTheProjectShouldCloneItThereThenStart() async throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let labTransport = PickerRecordingTransport()
        let lab = machine("lab", projects: [])
        let app = app([local], machines: [lab])
        let choice = try #require(app.spawnLocationChoice(for: local))
        choice.select(lab.machine.id.uuidString)
        #expect(choice.selected?.clonesFirst == true)

        // Routing to a computer without a checkout opens the clone, which starts at once into the
        // suggested folder; the new checkout then gets the palette's answer.
        let group = try #require(app.projectGroup(containing: local))
        var started: [ProjectState] = []
        app.beginOpenAt(
            group, machineId: lab.machine.id, startsAtOnce: true,
            suggest: { _ in .suggestedCloneDir(path: "/home/me/notes") },
            stream: { request in
                AsyncThrowingStream { continuation in
                    if case .cloneProject(let id, _, _) = request {
                        continuation.yield(.cloneProjectResult(requestId: id, projectRoot: "/home/me/notes", identity: notes))
                    }
                    continuation.finish()
                }
            },
            refresh: {
                lab.replaceProjectsForTesting([
                    checkout("/home/me/notes", machine: lab.machine.id, identity: notes, transport: labTransport)
                ])
            },
            then: { started.append($0) })
        let model = try #require(app.openAtComputer)
        #expect(model.computerName == "lab")
        await waitUntil { !started.isEmpty }
        #expect(started.map(\.projectRoot) == ["/home/me/notes"])
        #expect(app.openAtComputer == nil)
    }

    // MARK: - Fetch failure    // MARK: - Fetch failure

    @Test func givenAFetchFailureShouldOpenTheSheetAndCreateNothingUntilAnExplicitChoice() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let app = app([local])
        let failure = WorktreeFetchFailure(
            projectRoot: "/Users/me/notes", base: "main", reason: "Could not resolve host: github.com",
            localTip: "0123456789abcdef0123456789abcdef01234567")
        app.showWorktreeFetchFailure(failure, from: local, kind: .worktree(name: "feature"))
        let model = try #require(app.newWorktree)
        #expect(model.selected.checkoutId == local.projectId)
        #expect(model.title == "New Worktree in notes on \(app.localMachineName)")
        #expect(
            model.errorMessage
                == "Couldn't fetch main from the remote on \(app.localMachineName). Could not resolve host: github.com")
        #expect(model.useLocalTitle == "Use local main at 0123456")
        #expect(model.canCreate)

        // Retry fetches again.
        var fetches: [WorktreeFetch] = []
        app.confirmNewWorktree(model) { _, _, fetch in fetches.append(fetch) }
        #expect(model.isCreating)
        #expect(fetches.first?.fetchBase == true)
        try #require(fetches.first).onResult(.fetchFailed(failure))
        #expect(app.newWorktree === model)
        #expect(!model.isCreating)

        // Only the explicit choice sends allow_local_base, and it sends no fetch (C6 Rev 2.1).
        app.confirmNewWorktree(model, allowLocalBase: true) { _, _, fetch in fetches.append(fetch) }
        #expect(fetches.count == 2)
        #expect(fetches[1].allowLocalBase)
        #expect(!fetches[1].fetchBase)
        fetches[1].onResult(.created)
        #expect(app.newWorktree == nil)

        // No local tip: Retry only.
        let noTip = WorktreeFetchFailure(
            projectRoot: "/Users/me/notes", base: "main", reason: "Could not resolve host: github.com", localTip: nil)
        #expect(noTip.useLocalTitle == nil)
    }

    // MARK: - ProjectLocations (MESH-PLACE)    // MARK: - ProjectLocations (MESH-PLACE)

    private static let locationsFixture = """
        {"type":"project_locations","project_root":"/Users/me/notes","project_id":"p-abcdefghijklmnop",\
        "default_location":"local","locations":[\
        {"key":"local","name":"local","state":"self","checkout":"/Users/me/notes","can_spawn":true,"tcc_protected":false},\
        {"key":"m-attic","name":"attic","state":"unreachable","can_spawn":true},\
        {"key":"m-lab","name":"lab","state":"ok","checkout":"/srv/notes","can_spawn":false,"tcc_protected":false},\
        {"key":"m-mac","name":"mac","state":"ok","checkout":"/Users/me/Desktop/notes","can_spawn":true,"tcc_protected":true}]}
        """

    private func locationsReport() throws -> ProjectLocationsReport {
        guard case .projectLocations(let report) = try decode(Self.locationsFixture) else {
            throw CocoaError(.coderReadCorrupt)
        }
        return report
    }

    @Test func givenProjectLocationsShouldEncodeTheRequestAndDecodeTheReport() throws {
        #expect(
            try json(DaemonRequest.projectLocations(projectRoot: "/Users/me/notes"))
                == json(#"{"type":"project_locations","project_root":"/Users/me/notes"}"#))
        let report = try locationsReport()
        #expect(report.locations.map(\.key) == ["local", "m-attic", "m-lab", "m-mac"])
        #expect(report.locations.map(\.canSpawn) == [true, true, false, true])
        #expect(report.locations.map(\.tccProtected) == [false, false, false, true])
    }

    @Test func givenAReportShouldDisableByStateAndSpawnGrantAndWarnOnAProtectedFolder() throws {
        let report = try locationsReport()
        let options = ["local", "attic", "lab", "mac", "studio"].map { name in
            SpawnLocation(id: name, machineId: nil, name: name, checkoutId: name)
        }
        let key: (String) -> String? = { $0 == "local" ? "local" : $0 == "studio" ? nil : "m-\($0)" }
        let worktree = WorktreeLocationPicker.applying(report, to: options, forSpawn: false, reportKey: key)
        #expect(worktree.map(\.unavailableReason) == [nil, "Can't reach attic", nil, nil, nil])
        let agent = WorktreeLocationPicker.applying(report, to: options, forSpawn: true, reportKey: key)
        #expect(agent[2].unavailableReason == "This machine isn't allowed to start agents on lab")
        #expect(agent[3].isEnabled)
        #expect(agent[3].warning?.contains("a folder macOS protects") == true)
        #expect(agent.filter { $0.warning != nil }.map(\.name) == ["mac"])
        #expect(agent[4] == options[4])
    }

    @Test func givenThePaletteOpenShouldLayTheLocalDaemonsReportOverItsLocations() async throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let attic = machine(
            "attic", projects: [checkout("/home/me/notes", machine: UUID(), identity: notes)], meshMemberId: "m-attic")
        let app = app([local], machines: [attic])
        var asked: [String] = []
        let report = try locationsReport()
        app.projectLocationsForTesting = { root in
            asked.append(root)
            return report
        }
        let choice = try #require(app.spawnLocationChoice(for: local))
        let selected = choice.selectedId
        for _ in 0..<50 where choice.options.allSatisfy(\.isEnabled) { await Task.yield() }
        #expect(asked == ["/Users/me/notes"])
        #expect(choice.options.map(\.unavailableReason) == [nil, "Can't reach attic"])
        #expect(choice.selectedId == selected)
    }

    @Test func givenARefusedLaunchShouldSayEachCodeReadablyAndKeepAnyOtherMessage() {
        let say = { (code: String) in
            WorktreeLocationPicker.launchErrorMessage(code: code, message: "raw", computer: "studio")
        }
        #expect(say("SOURCE_UNAVAILABLE").hasPrefix("studio couldn't get the starting commit"))
        #expect(say("PROJECT_NOT_REGISTERED").hasPrefix("studio doesn't have this project open"))
        #expect(say("OP_IN_PROGRESS").contains("still working"))
        #expect(say("OP_UNKNOWN").contains("may or may not"))
        #expect(say("OP_CONFLICT").contains("different request"))
        #expect(say("INTERNAL") == "raw")
    }

    // MARK: - Pinned base (MESH-BRIDGE R2)

    #if os(iOS)
    /// Only a computer pins: a device's worktree starts where the machine's own would.
    @Test func givenAMeshMachineAnIPadShouldPinNothing() throws {
        let head = "2222222222222222222222222222222222222222"
        let studio = machine(
            "studio",
            projects: [
                checkout(
                    "/srv/notes", machine: UUID(),
                    identity: ProjectIdentity(
                        projectId: "p-abcdefghijklmnop", remoteKey: "github.com/me/notes",
                        remoteURL: "git@github.com:me/notes.git", defaultBranch: "main", currentBranch: "main", head: head))
            ], meshMemberId: "m-studio")
        let app = app([], machines: [studio])
        #expect(app.pinnedBaseCommit(at: try #require(studio.projects.first)) == nil)
    }
    #else
    @Test func givenAMeshComputerShouldPinItsNewWorktreeToThisComputersHeadWithNoC6Flags() async throws {
        let localHead = "1111111111111111111111111111111111111111"
        let local = checkout(
            "/Users/me/notes",
            identity: ProjectIdentity(
                projectId: "p-abcdefghijklmnop", remoteKey: "github.com/me/notes",
                remoteURL: "git@github.com:me/notes.git", defaultBranch: "main", currentBranch: "main",
                head: localHead))
        let studio = machine(
            "studio", projects: [checkout("/srv/notes", machine: UUID(), identity: notes)], meshMemberId: "m-studio")
        let app = app([local], machines: [studio])
        let studioCheckout = try #require(studio.projects.first)
        #expect(app.pinnedBaseCommit(at: studioCheckout) == localHead)
        #expect(app.pinnedBaseCommit(at: local) == nil)

        app.showWorktreeFetchFailure(
            WorktreeFetchFailure(projectRoot: "/srv/notes", base: "main", reason: "x", localTip: nil),
            from: studioCheckout, kind: .worktree(name: nil))
        let model = try #require(app.newWorktree)
        var fetches: [WorktreeFetch] = []
        app.confirmNewWorktree(model) { _, _, fetch in fetches.append(fetch) }
        #expect(fetches.first?.baseCommit == localHead)
        // The local checkout has no upstream known to hold it: it goes to the hub's mirror first.
        var published: [NSDictionary] = []
        app.mirrorPublishForTesting = { request in published.append((try? json(request)) ?? [:]) }
        await app.publishPinnedBase(at: studioCheckout)
        #expect(published == [(try json(#"{"type":"mirror_publish","project_root":"/Users/me/notes","commit":"1111111111111111111111111111111111111111"}"#))])
        local.applyIdentity(ProjectIdentity(
            projectId: "p-abcdefghijklmnop", remoteKey: "github.com/me/notes",
            remoteURL: "git@github.com:me/notes.git", defaultBranch: "main", currentBranch: "main",
            head: localHead, upstream: UpstreamStatus(upstreamRef: "origin/main", ahead: 0, behind: 0)))
        await app.publishPinnedBase(at: studioCheckout)
        #expect(published.count == 1)
        #expect(!WorktreeLocationPicker.isFullCommit("abc123"))
        #expect(!WorktreeLocationPicker.isFullCommit(String(repeating: "A", count: 40)))
        #expect(fetches.first?.fetchBase == false)
        #expect(fetches.first?.allowLocalBase == false)

        let create = try json(DaemonRequest.createWorktree(projectRoot: "/srv/notes", name: nil, baseCommit: localHead))
        #expect(create == (try json(#"{"type":"create_worktree","project_root":"/srv/notes","base_commit":"1111111111111111111111111111111111111111"}"#)))
        let swarm = try json(DaemonRequest.runSwarm(projectRoot: "/srv/notes", swarmName: "s", vars: [:], baseCommit: localHead))
        #expect(swarm["base_commit"] as? String == localHead)
    }
    #endif
}
