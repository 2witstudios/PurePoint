import Foundation
import Testing

@testable import PurePoint

// Opening a project at another computer (MESH-PROJ.4, contract C5): the wire, the menu, the
// sheet's model, and the clone joining its project as another checkout. Pure model: runs in
// both targets. The fixtures are the same on Windows.

private struct OpenAtTestWorkspaceService: WorkspaceService {
    func loadWorkspace(projectRoot: String) async throws -> WorkspaceSnapshot {
        WorkspaceSnapshot(worktrees: [], rootAgents: [])
    }

    func manifestPath(projectRoot: String) -> String { "/dev/null" }
}

private let suggestFixture = #"{"type":"suggest_clone_dir","remote_url":"git@github.com:me/notes.git"}"#
private let suggestedFixture = #"{"type":"suggested_clone_dir","path":"/Users/me/code/notes"}"#
private let cloneFixture =
    #"{"type":"clone_project","request_id":"r-1","remote_url":"git@github.com:me/notes.git","dest_dir":"/Users/me/code/notes"}"#
private let progressFixture = #"{"type":"clone_progress","request_id":"r-1","phase":"receiving","percent":42}"#
private let progressNoPercentFixture = #"{"type":"clone_progress","request_id":"r-1","phase":"connecting"}"#
private let resultFixture =
    #"{"type":"clone_project_result","request_id":"r-1","project_root":"/Users/me/code/notes","identity":{"project_id":"p-abcdefghijklmnop","remote_key":"github.com/me/notes","remote_url":"git@github.com:me/notes.git","default_branch":"main","current_branch":"main","head":"0123456789abcdef0123456789abcdef01234567"}}"#
private let cancelFixture = #"{"type":"cancel_clone","request_id":"r-1"}"#

private let projectId = "p-abcdefghijklmnop"
private let remoteURL = "git@github.com:me/notes.git"
private let notes = ProjectIdentity(
    projectId: projectId, remoteKey: "github.com/me/notes", remoteURL: remoteURL, defaultBranch: "main",
    currentBranch: "main", head: "0123456789abcdef0123456789abcdef01234567")

@MainActor
private func checkout(_ root: String, machine: UUID? = nil, identity: ProjectIdentity?) -> ProjectState {
    let project = ProjectState(
        projectRoot: root, service: OpenAtTestWorkspaceService(), registry: nil,
        endpoint: machine.map { DaemonEndpoint.machine($0) } ?? .local, host: UnavailableProjectHost())
    project.applyIdentity(identity)
    return project
}

@MainActor
private func machine(
    _ name: String, state: MachineConnectionState = .connected(.running), projects: [ProjectState] = [],
    protocol version: Int? = DaemonProtocol.projectPlacementProtocol
) -> MachineState {
    let machine = MachineState(
        machine: Machine(name: name, sshHost: name), appState: nil, registry: nil,
        snapshots: MachineCheckoutSnapshotStore(defaults: nil))
    machine.replaceProjectsForTesting(projects)
    machine.setStateForTesting(state)
    machine.setDaemonProtocolForTesting(version)
    return machine
}

private func json(_ text: String) throws -> NSDictionary {
    try #require(try JSONSerialization.jsonObject(with: Data(text.utf8)) as? NSDictionary)
}

private func json(_ data: Data) throws -> NSDictionary {
    try #require(try JSONSerialization.jsonObject(with: data) as? NSDictionary)
}

private func decode(_ text: String) throws -> DaemonResponse {
    try JSONDecoder().decode(DaemonResponse.self, from: Data(text.utf8))
}

private func titles(_ entries: [SidebarMenuEntry]) -> [String] {
    entries.compactMap { if case .action(let title, _, _, _) = $0 { title } else { nil } }
}

/// A clone stream the test feeds frame by frame.
private func controlledStream() -> (
    stream: AsyncThrowingStream<DaemonResponse, any Error>,
    continuation: AsyncThrowingStream<DaemonResponse, any Error>.Continuation
) {
    AsyncThrowingStream.makeStream(of: DaemonResponse.self, throwing: (any Error).self)
}

/// Lets the main actor run until `condition` holds (bounded).
@MainActor
private func settle(_ condition: () -> Bool) async {
    for _ in 0..<200 where !condition() { await Task.yield() }
}

@Suite(.serialized)
@MainActor
struct OpenAtComputerTests {
    private func app(
        _ projects: [ProjectState], machines: [MachineState] = [], order: [String] = [], suite: String
    ) throws -> AppState {
        let defaults = try #require(UserDefaults(suiteName: suite))
        defaults.set(order, forKey: ProjectGroupOrderStore.storageKey)
        let app = AppState(
            service: OpenAtTestWorkspaceService(), startProject: { _ in }, followsLocalDaemon: false,
            projectGroupOrder: ProjectGroupOrderStore(defaults: defaults))
        for project in projects { project.appState = app }
        for machine in machines {
            for project in machine.projects { project.appState = app }
        }
        app.projects = projects
        app.machines = machines
        app.noteLocalDaemonProtocol(DaemonProtocol.projectPlacementProtocol)
        return app
    }

    private func model(machineId: UUID? = nil) -> OpenAtComputerModel {
        OpenAtComputerModel(
            projectName: "notes", groupId: projectId, remoteURL: remoteURL, machineId: machineId,
            computerName: "lab")
    }

    // MARK: - Wire (C5)

    @Test func givenTheC5FixturesShouldEncodeAndDecodeExactly() throws {
        #expect(try json(JSONEncoder().encode(DaemonRequest.suggestCloneDir(remoteUrl: remoteURL))) == json(suggestFixture))
        let request = DaemonRequest.cloneProject(requestId: "r-1", remoteUrl: remoteURL, destDir: "/Users/me/code/notes")
        #expect(try json(JSONEncoder().encode(request)) == json(cloneFixture))
        #expect(try json(JSONEncoder().encode(DaemonRequest.cancelClone(requestId: "r-1"))) == json(cancelFixture))

        guard case .suggestedCloneDir(let path) = try decode(suggestedFixture) else {
            Issue.record("suggested_clone_dir did not decode")
            return
        }
        #expect(path == "/Users/me/code/notes")
        guard case .cloneProgress("r-1", "receiving", .some(42)) = try decode(progressFixture) else {
            Issue.record("clone_progress did not decode")
            return
        }
        guard case .cloneProgress("r-1", "connecting", nil) = try decode(progressNoPercentFixture) else {
            Issue.record("clone_progress without a percent did not decode")
            return
        }
        guard case .cloneProjectResult("r-1", let root, let identity) = try decode(resultFixture) else {
            Issue.record("clone_project_result did not decode")
            return
        }
        #expect(root == "/Users/me/code/notes")
        #expect(identity == notes)
        // The model sends the fixture for its form.
        let form = model()
        form.destination = "  /Users/me/code/notes "
        #expect(try json(JSONEncoder().encode(form.cloneRequest(requestId: "r-1"))) == json(cloneFixture))
    }

    // MARK: - Menu

    @Test func givenAProjectWithARemoteShouldOfferOnlyConnectedComputersWithoutACheckout() throws {
        let suite = "pp-openat-menu-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let studio = machine("studio")
        let held = checkout("/srv/notes", machine: studio.machine.id, identity: notes)
        studio.replaceProjectsForTesting([held])
        let lab = machine("lab")
        let attic = machine("attic", state: .offline("Connection refused"))
        let stopped = machine("basement", state: .connected(.stopped))
        let app = try app([], machines: [studio, lab, attic, stopped], suite: suite)

        let nodes = SidebarTree.build(projects: [], machines: app.machines, workspacesByProject: [:])
        let group = try #require(nodes.first { $0.id == SidebarNode.projectGroupID(projectId) })
        let offered = titles(SidebarMenus.contextMenu(for: group)).filter { $0.hasPrefix("Open at") }
        #if os(macOS)
        // This Mac has no checkout and its daemon answers: Local first, then by name.
        #expect(offered == ["Open at \(app.localMachineName)\u{2026}", "Open at lab\u{2026}"])
        #else
        #expect(offered == ["Open at lab\u{2026}"])
        #endif

        // A computer with a checkout already is not offered.
        let entries = SidebarMenus.contextMenu(for: group)
        #expect(!titles(entries).contains("Open at studio\u{2026}"))
        #expect(entries.contains(.action("Open at lab\u{2026}", .openAt(machineId: lab.machine.id))))
    }

    @Test func givenAProjectWithNoRemoteShouldOfferNoOpenAt() throws {
        let suite = "pp-openat-noremote-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let local = checkout("/Users/me/scratch", identity: ProjectIdentity(projectId: "l-qrstuvwxyzabcdef"))
        let legacy = checkout("/Users/me/old", identity: nil)
        let app = try app([local, legacy], machines: [machine("lab")], suite: suite)
        let nodes = SidebarTree.build(projects: app.projects, machines: app.machines, workspacesByProject: [:])
        for node in nodes {
            #expect(!titles(SidebarMenus.contextMenu(for: node)).contains { $0.hasPrefix("Open at") })
        }
    }

    @Test func givenDaemonProtocolsShouldOfferOnlyComputersAtTheProjectPlacementProtocol() throws {
        let suite = "pp-openat-protocol-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let studio = machine("studio")
        studio.replaceProjectsForTesting([checkout("/srv/notes", machine: studio.machine.id, identity: notes)])
        let old = machine("old", protocol: DaemonProtocol.projectPlacementProtocol - 1)
        let unknown = machine("unknown", protocol: nil)
        let current = machine("current", protocol: DaemonProtocol.projectPlacementProtocol)
        let app = try app([], machines: [studio, old, unknown, current], suite: suite)
        let group = try #require(app.projectGroup(id: projectId))
        let offered = { group.openAtLocations(among: app.openAtComputers).map(\.name) }
        #if os(macOS)
        #expect(offered() == [app.localMachineName, "current"])
        // Local follows its own daemon's protocol: an older or unknown one is not offered.
        app.noteLocalDaemonProtocol(DaemonProtocol.projectPlacementProtocol - 1)
        #expect(offered() == ["current"])
        app.noteLocalDaemonProtocol(nil)
        #expect(offered() == ["current"])
        #expect(!app.speaksProjectPlacement(nil))
        #else
        #expect(offered() == ["current"])
        #endif
        #expect(!app.speaksProjectPlacement(old.machine.id))
        #expect(!app.speaksProjectPlacement(unknown.machine.id))
        #expect(app.speaksProjectPlacement(current.machine.id))
        #expect(!DaemonProtocol.speaksProjectPlacement(nil))
    }

    @Test func givenAComputerBelowTheProjectPlacementProtocolShouldSendItNothing() async throws {
        let suite = "pp-openat-old-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let old = machine("old", protocol: DaemonProtocol.projectPlacementProtocol - 1)
        let app = try app([], machines: [old], suite: suite)
        let form = model(machineId: old.machine.id)
        form.destination = "/Users/me/code/notes"
        app.openAtComputer = form
        await app.confirmOpenAt(
            form,
            stream: { request in
                Issue.record("sent \(request)")
                return AsyncThrowingStream { $0.finish() }
            },
            refresh: { Issue.record("nothing was cloned") })
        #expect(form.errorMessage == "lab's daemon can't open projects yet. Update PurePoint there.")
        #expect(app.openAtComputer === form)
        #expect(!form.isCloning)
    }

    // MARK: - Model

    @Test func givenTheSuggestedFolderShouldPrefillItOnlyWhenEmptyAndIgnoreAFailure() async {
        let form = model()
        await form.loadSuggestion { request in
            guard case .suggestCloneDir(remoteURL) = request else { throw CancellationError() }
            return .suggestedCloneDir(path: "/Users/me/code/notes")
        }
        #expect(form.destination == "/Users/me/code/notes")

        let typed = model()
        typed.destination = "/elsewhere"
        await typed.loadSuggestion { _ in .suggestedCloneDir(path: "/Users/me/code/notes") }
        #expect(typed.destination == "/elsewhere")

        let older = model()
        await older.loadSuggestion { _ in .error(code: "PARSE_ERROR", message: "unknown variant `suggest_clone_dir`") }
        #expect(older.destination.isEmpty)
        #expect(older.errorMessage == nil)
        #expect(!older.canOpen)
        older.destination = "/Users/me/code/notes"
        #expect(older.canOpen)
    }

    @Test func givenProgressFramesShouldShowEachPhaseAndItsPercent() async throws {
        #expect(OpenAtComputerModel.phaseText("connecting") == "Connecting\u{2026}")
        #expect(OpenAtComputerModel.phaseText("receiving") == "Receiving objects\u{2026}")
        #expect(OpenAtComputerModel.phaseText("resolving") == "Resolving deltas\u{2026}")
        #expect(OpenAtComputerModel.phaseText("checkout") == "Checking out\u{2026}")

        let form = model()
        form.destination = "/Users/me/code/notes"
        let (stream, feed) = controlledStream()
        let clone = Task { await form.clone(requestId: "r-1") { _ in stream } }
        await settle { form.isCloning }
        #expect(form.isCloning)
        #expect(!form.canOpen)
        #expect(form.phaseText == "Connecting\u{2026}")

        feed.yield(try decode(progressFixture))
        await settle { form.percent == 42 }
        #expect(form.phaseText == "Receiving objects\u{2026}")
        #expect(form.fraction == 0.42)

        feed.yield(try decode(progressNoPercentFixture))
        await settle { form.phase == "connecting" }
        #expect(form.fraction == nil)

        // Another clone's frames are not this one's.
        feed.yield(.cloneProgress(requestId: "r-2", phase: "checkout", percent: 99))
        feed.yield(try decode(resultFixture))
        let result = await clone.value
        #expect(result?.root == "/Users/me/code/notes")
        #expect(result?.identity == notes)
        #expect(form.phase == "connecting")
        #expect(!form.isCloning)
    }

    @Test func givenEachDaemonErrorShouldSayWhyAndKeepTheSheetOpen() async throws {
        let suite = "pp-openat-errors-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let lab = machine("lab")
        let app = try app([], machines: [lab], suite: suite)
        let cases: [(code: String, message: String, expected: String)] = [
            ("AUTH_FAILED", "Permission denied (publickey).",
             "lab couldn't sign in to the remote. Check its git credentials. Permission denied (publickey)."),
            ("HOST_KEY", "Host key verification failed.",
             "lab doesn't trust the remote's host key yet. Host key verification failed."),
            ("DEST_EXISTS", "destination exists", "That folder already exists and isn't empty. Choose another folder."),
            ("NO_SPACE", "No space left on device", "lab is out of disk space. No space left on device"),
            ("NETWORK", "Could not resolve host",
             "lab couldn't reach the remote, or it isn't a git repository. Could not resolve host"),
            ("INVALID_REMOTE", "unsupported URL", "lab can't clone that remote URL. unsupported URL"),
            ("INVALID_ARGUMENT", "dest_dir must be absolute",
             "lab couldn't start the clone. Check the folder. dest_dir must be absolute"),
            ("PARSE_ERROR", "unknown variant `clone_project`, expected one of …",
             "lab's daemon can't open projects yet. Update PurePoint there."),
            ("INTERNAL", "something else", "something else"),
        ]
        for (code, message, expected) in cases {
            let form = model(machineId: lab.machine.id)
            form.destination = "/Users/me/code/notes"
            app.openAtComputer = form
            var refreshed = false
            await app.confirmOpenAt(
                form,
                stream: { _ in
                    AsyncThrowingStream { $0.yield(.error(code: code, message: message)); $0.finish() }
                },
                refresh: { refreshed = true })
            #expect(form.errorMessage == expected, "\(code)")
            #expect(app.openAtComputer === form, "\(code) keeps the sheet open")
            #expect(form.canOpen, "\(code) can be retried")
            #expect(!refreshed)
        }
    }

    @Test func givenCancelShouldSendCancelCloneAndStayCancellingUntilTheCloneSaysCancelled() async throws {
        let suite = "pp-openat-cancel-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let lab = machine("lab")
        let app = try app([], machines: [lab], suite: suite)
        let form = model(machineId: lab.machine.id)
        form.destination = "/Users/me/code/notes"
        app.openAtComputer = form
        let (stream, feed) = controlledStream()
        let clone = Task { await app.confirmOpenAt(form, stream: { _ in stream }, refresh: {}) }
        await settle { form.isCloning }
        let requestId = try #require(form.requestId)

        var sent: DaemonRequest?
        await app.cancelOpenAt(form) { request in
            sent = request
            return .ok
        }
        guard case .cancelClone(let cancelled)? = sent else {
            Issue.record("sent \(String(describing: sent))")
            return
        }
        #expect(cancelled == requestId)
        // The cancel's ok only means it was sent (C5 Rev 2.1): the sheet stays, cancelling.
        #expect(form.isCancelling)
        #expect(form.isCloning)
        #expect(app.openAtComputer === form)
        // The clone's own CANCELLED closes the sheet, with no error.
        feed.yield(.error(code: "CANCELLED", message: "clone cancelled"))
        feed.finish()
        await clone.value
        #expect(form.wasCancelled)
        #expect(form.errorMessage == nil)
        #expect(app.openAtComputer == nil)

        // With nothing in flight, Cancel just closes.
        let idle = model(machineId: lab.machine.id)
        app.openAtComputer = idle
        await app.cancelOpenAt(idle) { _ in
            Issue.record("nothing to cancel")
            return .ok
        }
        #expect(app.openAtComputer == nil)
    }

    @Test func givenACancelSentAfterTheCloneFinishedShouldApplyItsResultAsASuccess() async throws {
        let suite = "pp-openat-cancel-late-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let studio = machine("studio")
        studio.replaceProjectsForTesting([checkout("/srv/notes", machine: studio.machine.id, identity: notes)])
        let lab = machine("lab")
        let app = try app([], machines: [studio, lab], order: [projectId], suite: suite)
        let form = model(machineId: lab.machine.id)
        form.destination = "/Users/me/code/notes"
        app.openAtComputer = form
        let (stream, feed) = controlledStream()
        let cloned = checkout("/Users/me/code/notes", machine: lab.machine.id, identity: nil)
        let clone = Task {
            await app.confirmOpenAt(
                form, stream: { _ in stream },
                refresh: {
                    cloned.appState = app
                    lab.replaceProjectsForTesting([cloned])
                })
        }
        await settle { form.isCloning }
        let requestId = try #require(form.requestId)
        await app.cancelOpenAt(form) { _ in .ok }
        #expect(form.isCancelling)

        // The clone had already finished: the daemon keeps its result, which joins the project.
        guard case .cloneProjectResult(_, let root, let identity) = try decode(resultFixture) else {
            Issue.record("fixture")
            return
        }
        feed.yield(.cloneProjectResult(requestId: requestId, projectRoot: root, identity: identity))
        feed.finish()
        await clone.value
        #expect(!form.wasCancelled)
        #expect(form.errorMessage == nil)
        #expect(app.openAtComputer == nil)
        #expect(cloned.identity == notes)
        let joined = try #require(app.projectGroup(id: projectId))
        #expect(joined.checkouts.count == 2)
        #expect(app.activeSidebarSelection == .projectGroup(projectId, checkout: cloned.projectId))
    }

    // MARK: - Joining the project

    @Test func givenACloneShouldJoinItsProjectAsAnotherCheckoutPinnedAndInPlace() async throws {
        let suite = "pp-openat-join-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let studio = machine("studio")
        let held = checkout("/srv/notes", machine: studio.machine.id, identity: notes)
        studio.replaceProjectsForTesting([held])
        let lab = machine("lab")
        let other = checkout("/Users/me/other", identity: ProjectIdentity(projectId: "p-other", remoteKey: "h/other"))
        let app = try app([other], machines: [studio, lab], order: [projectId, "p-other"], suite: suite)
        let group = try #require(app.projectGroup(id: projectId))

        app.beginOpenAt(group, machineId: lab.machine.id) { _ in .suggestedCloneDir(path: "/Users/me/code/notes") }
        let form = try #require(app.openAtComputer)
        #expect(form.title == "Open notes at lab")
        #expect(form.remoteURL == remoteURL)
        await settle { !form.destination.isEmpty }
        #expect(form.destination == "/Users/me/code/notes")

        // The daemon registered the clone; reading the computer's projects shows it, without
        // its identity until the clone's result gives it.
        let cloned = checkout("/Users/me/code/notes", machine: lab.machine.id, identity: nil)
        var sent: DaemonRequest?
        await app.confirmOpenAt(
            form,
            stream: { request in
                sent = request
                // The client's fresh request ID, which the daemon's frames echo.
                guard case .cloneProject(let id, _, _) = request else { return AsyncThrowingStream { $0.finish() } }
                let result = try? decode(resultFixture)
                return AsyncThrowingStream { feed in
                    feed.yield(.cloneProgress(requestId: id, phase: "receiving", percent: 42))
                    if case .cloneProjectResult(_, let root, let identity)? = result {
                        feed.yield(.cloneProjectResult(requestId: id, projectRoot: root, identity: identity))
                    }
                    feed.finish()
                }
            },
            refresh: {
                cloned.appState = app
                lab.replaceProjectsForTesting([cloned])
            })

        guard case .cloneProject(_, remoteURL, "/Users/me/code/notes")? = sent else {
            Issue.record("sent \(String(describing: sent))")
            return
        }
        #expect(app.openAtComputer == nil)
        #expect(cloned.identity == notes)
        let joined = try #require(app.projectGroup(id: projectId))
        #expect(joined.checkouts.map(\.project.projectId).contains(cloned.projectId))
        #expect(joined.checkouts.count == 2)
        // The project row is selected, pinned to the new checkout.
        let selection = SidebarSelection.projectGroup(projectId, checkout: cloned.projectId)
        #expect(app.activeSidebarSelection == selection)
        #expect(app.pendingSelectProjectGroup == selection)
        // The project keeps its place and its own row state.
        #expect(app.projectGroupOrder.order == [projectId, "p-other"])
        #expect(app.projectGroupRenames.isEmpty)
        // Lab now holds a checkout, so it is no longer offered.
        #expect(joined.openAtLocations(among: app.openAtComputers).allSatisfy { $0.machineId != lab.machine.id })
    }

    @Test func givenAFailedCloneShouldLeaveTheProjectsAsTheyWere() async throws {
        let suite = "pp-openat-fail-\(UUID().uuidString)"
        defer { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let studio = machine("studio")
        let held = checkout("/srv/notes", machine: studio.machine.id, identity: notes)
        studio.replaceProjectsForTesting([held])
        let lab = machine("lab")
        let app = try app([], machines: [studio, lab], order: [projectId], suite: suite)
        let before = app.projectGroups.map { ($0.id, $0.checkouts.count) }
        let group = try #require(app.projectGroup(id: projectId))
        app.beginOpenAt(group, machineId: lab.machine.id) { _ in .error(code: "NETWORK", message: "offline") }
        let form = try #require(app.openAtComputer)
        form.destination = "/Users/me/code/notes"

        await app.confirmOpenAt(
            form,
            stream: { _ in
                AsyncThrowingStream { $0.yield(.error(code: "AUTH_FAILED", message: "denied")); $0.finish() }
            },
            refresh: { Issue.record("a failed clone reads nothing") })

        #expect(app.openAtComputer === form)
        #expect(lab.projects.isEmpty)
        #expect(app.projectGroups.map { ($0.id, $0.checkouts.count) }.elementsEqual(before) { $0 == $1 })
        #expect(app.projectGroupOrder.order == [projectId])
        #expect(app.activeSidebarSelection == .nav(.dashboard))
    }
}
