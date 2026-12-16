import Foundation
import Testing

@testable import PurePoint

// New worktree's location picker and fetch-first creation (MESH-PROJ.5, contract C6): the
// wire, the picker's options and default, the per-project last location, and a fetch failure
// that creates nothing until the person explicitly chooses "Use local <base>". Pure model:
// runs in both targets, so the iPad is held to the same picker. The fixtures are the same on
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
private func checkout(_ root: String, machine: UUID? = nil, identity: ProjectIdentity?) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: PickerTestWorkspaceService(), registry: nil,
        endpoint: machine.map { DaemonEndpoint.machine($0) } ?? .local, host: UnavailableProjectHost())
    project.applyIdentity(identity)
    return project
}

@MainActor
private func machine(
    _ name: String, state: MachineConnectionState = .connected(.running), projects: [ProjectState],
    protocol version: Int? = DaemonProtocol.projectPlacementProtocol, meshMemberId: String? = nil
) -> MachineState {
    let machine = MachineState(
        machine: Machine(name: name, sshHost: name, meshMemberId: meshMemberId), appState: nil, registry: nil,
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
    /// An app with `projects` as its Local checkouts and `machines`, whose last locations are
    /// kept in memory, never in the real defaults.
    private func app(
        _ projects: [ProjectState], machines: [MachineState] = [], lastLocations: LastLocationStore? = nil,
        localProtocol: Int? = DaemonProtocol.projectPlacementProtocol
    ) -> AppState {
        // The order is not under test; it gets its own emptied suite.
        let suite = "PurePoint.LocationPickerTests"
        let defaults = UserDefaults(suiteName: suite) ?? .standard
        defaults.removePersistentDomain(forName: suite)
        let app = AppState(
            service: PickerTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false,
            projectGroupOrder: ProjectGroupOrderStore(defaults: defaults),
            lastLocations: lastLocations ?? LastLocationStore(defaults: nil))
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

    @Test func givenADaemonBelowProtocol24ShouldCreateFromTheLocalBaseAndLabelThePicker() throws {
        // studio is on protocol 23: it would parse `fetch_base` and ignore it, so none is sent.
        let local = checkout("/Users/me/notes", identity: notes)
        let studio = machine(
            "studio", projects: [checkout("/srv/notes", machine: UUID(), identity: notes)],
            protocol: DaemonProtocol.projectPlacementProtocol - 1)
        let app = app([local], machines: [studio])
        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        #expect(model.options.map(\.baseIsLocal) == [false, true])
        #expect(model.options[1].label == "studio (base is local)")
        #expect(model.options[0].label == app.localMachineName)

        model.choose(try #require(studio.projects.first).projectId)
        var fetches: [WorktreeFetch] = []
        app.confirmNewWorktree(model) { _, _, fetch in fetches.append(fetch) }
        #expect(fetches.first?.fetchBase == false)
        #expect(fetches.first?.allowLocalBase == false)

        // An unknown protocol (not reported yet) is treated the same way; Local on 24 fetches.
        #expect(!app.fetchesBase(at: try #require(studio.projects.first)))
        #expect(app.fetchesBase(at: local))
        app.noteLocalDaemonProtocol(nil)
        #expect(!app.fetchesBase(at: local))
    }

    // MARK: - Options

    @Test func givenCheckoutsAtSeveralLocationsShouldOfferEachInLocationOrderWithUnreachableDisabled() throws {
        let (app, local, studio, attic) = threeLocations()
        let group = try #require(app.projectGroup(containing: local))
        let options = WorktreeLocationPicker.options(for: group, speaksProjectPlacement: app.speaksProjectPlacement)
        #expect(options.map(\.name) == [app.localMachineName, "attic", "studio"])
        #expect(options.map(\.locationId) == ["local", attic.machine.id.uuidString, studio.machine.id.uuidString])
        #expect(options.map(\.id) == options.map(\.checkoutId))
        #expect(options[0].isEnabled)
        #expect(!options[1].isEnabled)
        #expect(options[1].unavailableReason == "attic is offline: Connection refused")
        #expect(options[2].isEnabled)
        #expect(WorktreeLocationPicker.showsPicker(for: group))
    }

    @Test func givenASingleCheckoutShouldShowNoPickerAndCreateDirectly() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let app = app([local])
        let group = try #require(app.projectGroup(containing: local))
        #expect(!WorktreeLocationPicker.showsPicker(for: group))
        #expect(!app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        #expect(app.newWorktree == nil)
    }

    // MARK: - Default

    @Test func givenAStoredLocationShouldDefaultToItThenThePinnedCheckoutThenTheFirstReachable() throws {
        let (app, local, studio, attic) = threeLocations()
        let options = WorktreeLocationPicker.options(
            for: try #require(app.projectGroup(containing: local)), speaksProjectPlacement: app.speaksProjectPlacement)
        let studioCheckout = try #require(studio.projects.first)

        // The stored location wins while it has a reachable checkout.
        #expect(
            WorktreeLocationPicker.defaultOption(
                options, stored: studio.machine.id.uuidString, pinnedCheckout: local.projectId)?.name == "studio")
        // Stored at an offline location: the pinned checkout.
        #expect(
            WorktreeLocationPicker.defaultOption(
                options, stored: attic.machine.id.uuidString, pinnedCheckout: studioCheckout.projectId)?.name
                == "studio")
        // Stored at a location that is gone, and no pin: the first reachable.
        #expect(
            WorktreeLocationPicker.defaultOption(options, stored: UUID().uuidString, pinnedCheckout: nil)?.locationId
                == "local")
        // Nothing stored: the pinned checkout.
        #expect(
            WorktreeLocationPicker.defaultOption(options, stored: nil, pinnedCheckout: studioCheckout.projectId)?
                .name == "studio")
    }

    @Test func givenNewWorktreeFromAPinnedCheckoutShouldOpenThePickerOnIt() throws {
        let (app, _, studio, _) = threeLocations()
        let studioCheckout = try #require(studio.projects.first)
        #expect(app.beginNewWorktree(from: studioCheckout, kind: .worktree(name: "feature")))
        let model = try #require(app.newWorktree)
        #expect(model.showsPicker)
        #expect(model.selected?.name == "studio")
        #expect(model.projectId == notes.projectId)
    }

    @Test func givenTwoClonesOnOneComputerShouldOfferAndCreateInEach() throws {
        // Options are keyed by checkout: the second clone is selectable, and gets the request.
        let first = checkout("/Users/me/notes", identity: notes)
        let second = checkout("/Users/me/notes-2", identity: notes)
        let store = LastLocationStore(defaults: nil)
        let app = app([first, second], lastLocations: store)
        #expect(app.beginNewWorktree(from: first, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        #expect(model.options.map(\.checkoutId) == [first.projectId, second.projectId])
        #expect(model.options.map(\.label) == [
            "\(app.localMachineName) (/Users/me/notes)", "\(app.localMachineName) (/Users/me/notes-2)",
        ])
        #expect(model.selected?.checkoutId == first.projectId)

        model.choose(second.projectId)
        #expect(model.selected?.checkoutId == second.projectId)
        var sent: [String] = []
        app.confirmNewWorktree(model) { project, _, _ in sent.append(project.projectId) }
        #expect(sent == [second.projectId])
        // The stored default is still the location; from the second clone it starts there.
        #expect(store.location(projectId: notes.projectId!) == "local")
        #expect(app.beginNewWorktree(from: second, kind: .worktree(name: nil)))
        #expect(app.newWorktree?.selected?.checkoutId == second.projectId)
    }

    @Test func givenTheLocalDaemonStoppedShouldShowLocalDisabledWithDaemonStopped() throws {
        let (app, local, studio, _) = threeLocations()
        app.noteLocalDaemonConnection(false)
        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        let localOption = try #require(model.options.first { $0.locationId == "local" })
        #expect(!localOption.isEnabled)
        #expect(localOption.unavailableReason == "\(app.localMachineName): Daemon stopped")
        // The picker starts on a computer that can answer instead.
        #expect(model.selected?.checkoutId == studio.projects.first?.projectId)
    }

    // MARK: - Last location

    @Test func givenAChoiceShouldBeSavedPerProjectAndDefaultNextTime() throws {
        let store = LastLocationStore(defaults: nil)
        let local = checkout("/Users/me/notes", identity: notes)
        let otherLocal = checkout("/Users/me/other", identity: other)
        let studio = machine(
            "studio",
            projects: [
                checkout("/srv/notes", machine: UUID(), identity: notes),
                checkout("/srv/other", machine: UUID(), identity: other),
            ])
        let app = app([local, otherLocal], machines: [studio], lastLocations: store)

        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        model.choose(try #require(studio.projects.first).projectId)
        var sent: [(String, NewWorktreeKind, WorktreeFetch)] = []
        app.confirmNewWorktree(model) { sent.append(($0.projectId, $1, $2)) }

        #expect(store.location(projectId: notes.projectId!) == studio.machine.id.uuidString)
        #expect(store.location(projectId: other.projectId!) == nil)
        #expect(sent.first?.0 == studio.projects.first?.projectId)
        #expect(sent.first?.1 == .worktree(name: nil))
        #expect(sent.first?.2.fetchBase == true)
        #expect(sent.first?.2.allowLocalBase == false)

        // The next New worktree in `notes` starts at studio; `other` is untouched.
        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        #expect(app.newWorktree?.selected?.name == "studio")
        #expect(app.beginNewWorktree(from: otherLocal, kind: .worktree(name: nil)))
        #expect(app.newWorktree?.selected?.locationId == "local")
        #expect(LastLocationStore.key(projectId: "p-abcdefghijklmnop") == "lastLocation.p-abcdefghijklmnop")
    }

    // MARK: - Fetch failure

    @Test func givenAFetchFailureShouldCreateNothingAndOfferUseLocalOnlyWithALocalTip() throws {
        let (app, local, _, _) = threeLocations()
        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: "feature")))
        let model = try #require(app.newWorktree)
        var fetches: [WorktreeFetch] = []
        app.confirmNewWorktree(model) { _, _, fetch in fetches.append(fetch) }
        #expect(model.isCreating)

        let failure = WorktreeFetchFailure(
            projectRoot: "/Users/me/notes", base: "main", reason: "Could not resolve host: github.com",
            localTip: "0123456789abcdef0123456789abcdef01234567")
        try #require(fetches.first).onResult(.fetchFailed(failure))
        // Nothing created and nothing fell back: the sheet stays with the message.
        #expect(app.newWorktree === model)
        #expect(!model.isCreating)
        #expect(
            model.errorMessage
                == "Couldn't fetch main from the remote on \(app.localMachineName). Could not resolve host: github.com")
        #expect(model.useLocalTitle == "Use local main at 0123456")
        #expect(fetches.count == 1)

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

    @Test func givenAFetchFailureWithNoPickerShouldOpenTheSheetOnIt() throws {
        let local = checkout("/Users/me/notes", identity: notes)
        let app = app([local])
        let failure = WorktreeFetchFailure(
            projectRoot: "/Users/me/notes", base: "main", reason: "offline", localTip: nil)
        app.showWorktreeFetchFailure(failure, from: local, kind: .worktree(name: nil))
        let model = try #require(app.newWorktree)
        #expect(!model.showsPicker)
        #expect(model.selected?.checkoutId == local.projectId)
        #expect(model.errorMessage == "Couldn't fetch main from the remote on \(app.localMachineName). offline")
        #expect(model.useLocalTitle == nil)
        #expect(model.canCreate)
    }

    @Test func givenAnotherLocationAfterAFailureShouldClearTheMessage() throws {
        let (app, local, studio, _) = threeLocations()
        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        model.failed(
            WorktreeFetchFailure(projectRoot: "/Users/me/notes", base: "main", reason: "x", localTip: "abcdef01"),
            at: app.localMachineName)
        model.choose(try #require(studio.projects.first).projectId)
        #expect(model.errorMessage == nil)
        #expect(model.useLocalTitle == nil)
    }

    @Test func givenAProjectWithNoRemoteShouldCreateWithoutFetching() throws {
        let unpublished = ProjectIdentity(projectId: "p-qrstuvwxyzabcdef", currentBranch: "main")
        let local = checkout("/Users/me/notes", identity: unpublished)
        let studio = machine("studio", projects: [checkout("/srv/notes", machine: UUID(), identity: unpublished)])
        let app = app([local], machines: [studio])
        #expect(app.beginNewWorktree(from: local, kind: .agent(agent: "claude", prompt: "go", name: nil, command: nil)))
        let model = try #require(app.newWorktree)
        var fetches: [WorktreeFetch] = []
        app.confirmNewWorktree(model) { _, kind, fetch in
            #expect(kind == .agent(agent: "claude", prompt: "go", name: nil, command: nil))
            fetches.append(fetch)
        }
        #expect(fetches.first?.fetchBase == false)
    }

    // MARK: - ProjectLocations (MESH-PLACE)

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
            WorktreeLocationOption(locationId: name, name: name, checkoutId: name, unavailableReason: nil)
        }
        let key: (String) -> String? = { $0 == "local" ? "local" : $0 == "studio" ? nil : "m-\($0)" }
        let worktree = WorktreeLocationPicker.applying(report, to: options, forSpawn: false, reportKey: key)
        #expect(worktree.map(\.unavailableReason) == [nil, "Can't reach attic", nil, nil, nil])
        let agent = WorktreeLocationPicker.applying(report, to: options, forSpawn: true, reportKey: key)
        #expect(agent[2].unavailableReason == "This computer isn't allowed to start agents on lab")
        #expect(agent[3].isEnabled)
        #expect(agent[3].warning?.contains("a folder macOS protects") == true)
        #expect(agent.filter { $0.warning != nil }.map(\.name) == ["mac"])
        #expect(agent[4] == options[4])
    }

    @Test func givenTheSheetOpenShouldLayTheLocalDaemonsReportOverItsOptions() async throws {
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
        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        let selected = model.selectedId
        for _ in 0..<50 where model.options.allSatisfy(\.isEnabled) { await Task.yield() }
        #expect(asked == ["/Users/me/notes"])
        #expect(model.options.map(\.unavailableReason) == [nil, "Can't reach attic"])
        #expect(model.selectedId == selected)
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

        #expect(app.beginNewWorktree(from: local, kind: .worktree(name: nil)))
        let model = try #require(app.newWorktree)
        model.choose(studioCheckout.projectId)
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

    @Test func givenAnSSHComputerShouldPinNothing() throws {
        let (app, _, studio, _) = threeLocations()
        #expect(app.pinnedBaseCommit(at: try #require(studio.projects.first)) == nil)
    }
}
