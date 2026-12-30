#if os(iOS)
import CryptoKit
import Foundation
import SwiftUI
import XCTest
@testable import PurePoint

private typealias F = MeshEnrollmentFixtures

// The iPad on its mesh (V3): the one session it keeps, the sidebar's machines over it, push from
// each of them, and a chat on one.

@MainActor
private func until(_ what: String, _ condition: () -> Bool) async throws {
    struct TimedOut: Error {}
    let deadline = ContinuousClock.now + .seconds(5)
    while !condition() {
        guard ContinuousClock.now < deadline else {
            XCTFail("Waited for \(what)")
            throw TimedOut()
        }
        try await Task.sleep(for: .milliseconds(5))
    }
}

/// Long enough for anything already under way to have been sent.
private func settle() async throws { try await Task.sleep(for: .milliseconds(80)) }

@MainActor
class TabletMeshTestCase: XCTestCase {
    let fleet = MeshFleet()

    func defaults() throws -> UserDefaults {
        let suite = "test.tablet.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        return defaults
    }

    /// An iPad's mesh whose waits between rounds pass at once.
    func mesh(
        sessions: MeshMachineSessions, defaults: UserDefaults? = nil, joined: Bool = true,
        keys: (any SigningKeyStore)? = nil
    ) throws -> TabletMesh {
        let store = MeshFleet.Store(joined ? MeshFleet.membership() : nil)
        let model = MeshMembershipModel(
            store: store, enrollStore: store,
            keychain: MeshDeviceKeychain(enclaveTag: "test.tablet.enclave", tlsTag: "test.tablet.tls", certificateLabel: "test.tablet.device"),
            clock: MeshFleet.StoppedClock())
        let mesh = TabletMesh(
            membership: model, sessions: sessions, signingKeys: keys ?? TestSigningKeys(), defaults: try defaults ?? self.defaults())
        mesh.connection.dial = { [fleet] in try await fleet.session(to: $0.id) }
        mesh.connection.sleep = { _ in try await Task.sleep(for: .milliseconds(10)) }
        addTeardownBlock { @MainActor in mesh.connection.close() }
        return mesh
    }
}

// MARK: - The session

@MainActor
final class TabletMeshTests: TabletMeshTestCase {
    func testGivenMachinesToTryTheNextShouldBeEachOnceThenTheFirstWorthRetrying() {
        var rotation = MeshRotation()
        let order = ["a", "b", "c"]
        func next(_ id: String, _ retries: Bool) -> String? { rotation.next(after: id, retries: retries, among: order).map { "\($0.id) \($0.now)" } }
        XCTAssertEqual(next("a", false), "b true")
        XCTAssertEqual(next("b", true), "c true")
        XCTAssertEqual(next("c", true), "b false", "a said trying again won't help")
        XCTAssertEqual(next("b", true), "c true", "a new round, without a")
        var stuck = MeshRotation()
        XCTAssertNil(stuck.next(after: "a", retries: false, among: ["a"]))
    }

    func testGivenAMachineUsedBeforeItShouldBeOpenedFirst() async throws {
        let defaults = try defaults(), sessions = MeshMachineSessions()
        let first = try mesh(sessions: sessions, defaults: defaults)
        first.start()
        try await until("the first session") { first.connection.isOpen }
        XCTAssertEqual(fleet.dials, [MeshFleet.studio], "the inviting machine leads at first")
        first.reach(MeshFleet.laptop)
        try await until("the laptop's") { first.connection.isOpen && first.connection.computer?.id == MeshFleet.laptop }

        let next = try mesh(sessions: MeshMachineSessions(), defaults: defaults)
        next.start()
        try await until("the next launch's session") { next.connection.isOpen }
        XCTAssertEqual(fleet.dials.last, MeshFleet.laptop)
    }

    func testOnlyTheSessionsOwnMachineShouldBeReachedDirectly() async throws {
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        let studio = MeshMachineTransport(machineId: MeshMachines.uuid(memberId: MeshFleet.studio), sessions: sessions)
        let laptop = MeshMachineTransport(machineId: MeshMachines.uuid(memberId: MeshFleet.laptop), sessions: sessions)
        XCTAssertFalse(laptop.isRelayed, "nothing is in between without a session")
        mesh.start()
        try await until("the studio's session") { mesh.connection.isOpen && mesh.connection.computer?.id == MeshFleet.studio }
        XCTAssertFalse(studio.isRelayed)
        XCTAssertTrue(laptop.isRelayed)
    }

    func testGivenAMachineThatCannotBeReachedTheNextShouldBeOpenedAtOnce() async throws {
        fleet.refuse(MeshFleet.studio, .refused(code: "PEER_IDENTITY", message: ""))
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        XCTAssertEqual(fleet.dials, [MeshFleet.studio, MeshFleet.laptop])
        guard case .open = sessions.state else { return XCTFail("\(sessions.state)") }
        XCTAssertTrue(mesh.statusText.hasPrefix("Connected through laptop"), mesh.statusText)
    }

    func testGivenNoMachineToReachItShouldSayWhyAndKeepTrying() async throws {
        for member in [MeshFleet.studio, MeshFleet.laptop] { fleet.refuse(member, .refused(code: "PEER_BUSY", message: "")) }
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a second round") { fleet.dials.count >= 4 }
        XCTAssertEqual(mesh.statusText, "That machine is busy.")
        guard case .failed("That machine is busy.") = sessions.state else { return XCTFail("\(sessions.state)") }
        fleet.refuse(MeshFleet.studio, nil)
        try await until("a session") { mesh.connection.isOpen }
    }

    /// Every machine would say the same, so none is asked in turn.
    func testGivenThisIPadWasRemovedNoOtherMachineShouldBeTried() async throws {
        fleet.refuse(MeshFleet.studio, .refused(code: "REVOKED", message: ""))
        let mesh = try mesh(sessions: MeshMachineSessions())
        mesh.start()
        try await until("the refusal") { mesh.connection.isRefused }
        mesh.setForeground(false)
        mesh.setForeground(true)
        mesh.retry()
        try await settle()
        XCTAssertEqual(fleet.dials, [MeshFleet.studio])
        mesh.retry(byPerson: true)
        try await until("the person's own try") { fleet.dials.count == 2 }
    }

    func testGivenTheSessionDropsTheNextMachineShouldTakeOver() async throws {
        let mesh = try mesh(sessions: MeshMachineSessions())
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        fleet.refuse(MeshFleet.studio, .closed)
        fleet.hangUp()
        try await until("the laptop's session") { mesh.connection.isOpen && mesh.connection.computer?.id == MeshFleet.laptop }
    }

    func testGivenTheBackgroundTheSessionShouldEndAndTheForegroundShouldReopenIt() async throws {
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        mesh.setForeground(false)
        guard case .none = sessions.state else { return XCTFail("\(sessions.state)") }
        mesh.setForeground(true)
        try await until("it again") { mesh.connection.isOpen }
        XCTAssertEqual(fleet.dials, [MeshFleet.studio, MeshFleet.studio])
    }

    func testGivenTheOpenMachineLeavesTheMeshAnotherShouldBeOpened() async throws {
        let mesh = try mesh(sessions: MeshMachineSessions())
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        // The studio is the mesh's admin, which no policy of its own admin set can remove.
        mesh.reach(MeshFleet.laptop)
        try await until("the laptop's session") { mesh.connection.isOpen && mesh.connection.computer?.id == MeshFleet.laptop }
        XCTAssertNil(mesh.membership.adoptPolicy(try MeshFleet.policy(version: 8, revoked: [MeshFleet.laptop])))
        try await until("the studio's session") { mesh.connection.isOpen && mesh.connection.computer?.id == MeshFleet.studio }
        XCTAssertEqual(fleet.dials, [MeshFleet.studio, MeshFleet.laptop, MeshFleet.studio])
    }

    func testGivenNoMeshNothingShouldDialAndLeavingShouldEndTheSession() async throws {
        let outside = try mesh(sessions: MeshMachineSessions(), joined: false)
        outside.start()
        try await settle()
        XCTAssertEqual(fleet.dials, [])
        let keys = TestSigningKeys([TestSigningKeys.key()])
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions, keys: keys)
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        mesh.membership.leave()
        XCTAssertEqual(try keys.all().count, 0, "the keys it was given, and no others")
        try await until("its end") { if case .none = sessions.state { true } else { false } }
        XCTAssertNil(mesh.connection.computer)
    }
}

// MARK: - A machine's row

@MainActor
final class MeshMachineConnectionTests: TabletMeshTestCase {
    private nonisolated final class States: @unchecked Sendable {
        private let lock = NSLock()
        private var all: [MachineConnectionState] = []
        var last: MachineConnectionState? { lock.withLock { all.last } }
        @Sendable func add(_ state: MachineConnectionState) { lock.withLock { all.append(state) } }
    }

    private func machine(_ member: String) -> Machine {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: member, kind: "computer", name: member, admin: false)])
        return MeshMachines.machine(for: MeshDeviceCatalog.RosterMember(id: member, kind: "computer", name: member, admin: false))
    }

    func testGivenASessionTheRowsShouldFollowItAndEachMachine() async throws {
        fleet.turnOff(MeshFleet.laptop)
        let sessions = MeshMachineSessions(), studio = States(), laptop = States()
        let rows = [
            MeshMachineConnection(machine: machine(MeshFleet.studio), sessions: sessions, onState: studio.add),
            MeshMachineConnection(machine: machine(MeshFleet.laptop), sessions: sessions, onState: laptop.add),
        ]
        for row in rows { await row.connect() }
        try await until("connecting") { studio.last == .connecting && laptop.last == .connecting }
        sessions.set(.open(try await fleet.session(to: MeshFleet.studio)))
        try await until("the session's own machine") { studio.last == .connected(.running) }
        try await until("the one that's off") { if case .offline = laptop.last { true } else { false } }
        sessions.set(.failed("No route"))
        try await until("no session") { studio.last == .offline("No route", title: MeshMachineConnection.noSession) }
        for row in rows { await row.disconnect() }
        XCTAssertEqual(studio.last, .disconnected)
    }

    func testGivenAMachineThatRefusesSettingsShouldSayWhyInAMacsWords() {
        let studio = machine(MeshFleet.studio)
        func offline(_ code: String, whose: String? = nil) -> MachineConnectionState {
            var track = MeshProbe.Track()
            let verdict = MeshProbe.advance(
                &track, .refused(code: code, detail: whose.map { .init(whose: $0) }), computerName: studio.name)
            return .offline(verdict.message ?? "", title: verdict.title, code: verdict.code)
        }
        let labels = [
            "PEER_UNREACHABLE": "Can't reach", "not_granted": "Not allowed", "REVOKED": "Removed",
            "PEER_IDENTITY": "Wrong identity", "PEER_VERSION": "Needs an update", "CERT_EXPIRED": "Certificate expired",
            "NOT_IN_ROSTER": "Getting ready", "PEER_BUSY": "Problem",
        ]
        for (code, label) in labels {
            XCTAssertEqual(MachinesPage.status(studio, offline(code)).label, label, code)
            XCTAssertNotNil(MachinesPage.help(studio, offline(code)), code)
        }
        XCTAssertEqual(MachinesPage.help(studio, offline("PEER_VERSION"))?.steps, [MachinesPage.Words.needsUpdate])
        // The refusal says whose certificate it is; its code alone doesn't.
        XCTAssertEqual(
            MachinesPage.help(studio, offline("CERT_EXPIRED", whose: "self"))?.text,
            "This machine's mesh certificate has expired.")
    }

    func testGivenVersionsThatDontWorkTogetherSettingsShouldSayWhichSideToUpdate() {
        let studio = machine(MeshFleet.studio)
        let older = MachineConnectionState.connected(.incompatible(16))
        XCTAssertEqual(MachinesPage.status(studio, older).label, "Needs an update")
        XCTAssertEqual(MachinesPage.help(studio, older)?.title, "\(studio.name) runs an older PurePoint.")
        XCTAssertEqual(MachinesPage.help(studio, older)?.steps, [MachinesPage.Words.needsUpdate])
        let newer = MachineConnectionState.connected(.incompatible(DaemonProtocol.version + 1))
        XCTAssertEqual(MachinesPage.status(studio, newer).label, "Update this iPad")
        XCTAssertEqual(MachinesPage.help(studio, newer)?.steps, ["Update PurePoint on this iPad."])
    }

    func testGivenACodeTheAppDoesntKnowSettingsShouldNotCallTheMachineAsleep() {
        let studio = machine(MeshFleet.studio)
        for (code, label) in ["PARSE_ERROR": "Needs an update", "SOMETHING_NEW": "Problem"] {
            var track = MeshProbe.Track(), last: MeshProbe.Verdict?
            for _ in 0..<MeshProbe.strikesBeforeOffline {
                last = MeshProbe.advance(&track, .refused(code: code, detail: nil), computerName: studio.name)
            }
            XCTAssertEqual(last?.kind, .offline, code)
            let state = MachineConnectionState.offline(last?.message ?? "", title: last?.title, code: last?.code)
            XCTAssertEqual(MachinesPage.status(studio, state).label, label, code)
            XCTAssertEqual(MachinesPage.help(studio, state)?.text.contains("did not answer"), false, code)
        }
    }

    func testGivenNoAnswerSettingsShouldTellTheMachineFromTheIPadsOwnConnection() {
        let studio = machine(MeshFleet.studio)
        let silent = MachineConnectionState.offline("\(studio.name) did not answer through the mesh.")
        XCTAssertEqual(MachinesPage.status(studio, silent).label, "Can't reach")
        XCTAssertEqual(MachinesPage.help(studio, silent)?.steps.count, 2)
        let noSession = MachineConnectionState.offline("No route", title: MeshMachineConnection.noSession)
        XCTAssertEqual(MachinesPage.status(studio, noSession).label, MeshMachineConnection.noSession)
        XCTAssertEqual(
            MachinesPage.help(studio, noSession), .init(title: MeshMachineConnection.noSession + ".", text: "No route"))
        XCTAssertNil(MachinesPage.help(studio, .connected(.running)))
    }

    func testGivenNoSessionAMeshMachineShouldCountAsNotRunning() async throws {
        let id = machine(MeshFleet.laptop).id
        do {
            _ = try await MeshMachineTransport(machineId: id, sessions: MeshMachineSessions()).openStream(cancellable: true)
            XCTFail("there is no session")
        } catch DaemonClientError.notRunning {}
    }

    func testGivenDeviceGrantsTheyShouldBeTheOperationsTheyStandFor() {
        func grants(_ terminals: DeviceGrants.Access, manage: Bool = false, push: Bool = false) -> MeshGrants.Effective {
            MeshGrants.effective(DeviceGrants(terminals: terminals, machineTerminals: terminals, workspaceManagement: manage, machineHome: false, push: push))
        }
        XCTAssertEqual(grants(.off), MeshGrants.Effective(all: false, ops: []))
        XCTAssertTrue(grants(.control, manage: true, push: true).allowsOnComputer("push_register"))
        XCTAssertTrue(grants(.view, manage: true).allowsOnComputer("create_worktree"))
        XCTAssertFalse(grants(.control).allowsOnComputer("create_worktree"))
        XCTAssertLessThan(grants(.view).ops.count, grants(.control).ops.count)
    }
}

// MARK: - The app over the mesh

/// These go through the app's own sessions, as every client of a mesh machine does.
@MainActor
final class TabletMeshAppTests: TabletMeshTestCase {
    /// The app on a mesh, once its machines are up.
    private func app() async throws -> AppState {
        let app = try started(joined: true)
        try await until("the mesh's machines") { app.machines.count == 2 }
        return app
    }

    private func started(joined: Bool) throws -> AppState {
        let sessions = MeshMachineSessions.shared
        let app = AppState(startProject: { _ in }, followsLocalDaemon: false)
        app.deviceMesh = try mesh(sessions: sessions, joined: joined)
        addTeardownBlock { @MainActor in
            app.deviceMesh.onRoster = {}
            app.deviceMesh.connection.close()
            for machine in app.machines { machine.disconnect(forgetting: true) }
            AppActivity.shared.onSuspend = {}
            sessions.set(.none)
        }
        app.startMeshFollowing()
        return app
    }

    private func machine(_ member: String, in app: AppState) throws -> MachineState {
        try XCTUnwrap(app.machines.first { $0.machine.meshMemberId == member })
    }

    func testGivenAMeshItsMachinesShouldBeTheSidebars() async throws {
        fleet.withoutPush(MeshFleet.laptop)
        let app = try await app()
        XCTAssertEqual(Set(app.machines.map(\.machine.name)), ["studio", "laptop"])
        XCTAssertEqual(app.meshMemberNames[MeshEnrollmentFixtures.device], "ipad", "devices too, for the chats' sender labels")
        try await until("both to run") { app.machines.allSatisfy(\.state.isDaemonRunning) }
        try await until("their grants") { app.machines.allSatisfy { $0.allowsPush != nil } }
        XCTAssertEqual(try machine(MeshFleet.studio, in: app).allowsPush, true)
        XCTAssertEqual(try machine(MeshFleet.laptop, in: app).allowsPush, false)
        XCTAssertNil(try machine(MeshFleet.studio, in: app).meshGate(.terminalInput, project: nil), "it may control terminals")
        XCTAssertNil(app.deviceMesh.membership.adoptPolicy(try MeshFleet.policy(version: 8, revoked: [MeshFleet.laptop])))
        try await until("the laptop to go") { app.machines.map(\.machine.name) == ["studio"] }
    }

    // MARK: The demo

    func testGivenNoMeshNothingShouldStartUntilTheDemoIsAskedForAndItShouldLeaveNothing() async throws {
        let app = try started(joined: false)
        try await settle()
        XCTAssertNil(app.deviceMesh.demo, "a button, not automatic")
        XCTAssertEqual(app.machines.count, 0)

        app.deviceMesh.startDemo()
        try await until("the demo's machines to run") {
            app.machines.count == DemoContent.machines.count && app.machines.allSatisfy(\.state.isDaemonRunning)
        }
        XCTAssertEqual(Set(app.machines.map(\.machine.name)), Set(DemoContent.machines.map(\.name)))
        try await until("their projects") { app.machines.allSatisfy { $0.projects.count == 1 } }
        XCTAssertEqual(fleet.dials, [], "nothing is dialled")

        app.deviceMesh.endDemo()
        try await until("them to go") { app.machines.isEmpty }
        guard case .none = MeshMachineSessions.shared.state else { return XCTFail("\(MeshMachineSessions.shared.state)") }
        XCTAssertEqual(app.meshRoster, .none)
    }

    func testGivenAMeshTheDemoShouldNotStart() async throws {
        let app = try await app()
        app.deviceMesh.startDemo()
        XCTAssertNil(app.deviceMesh.demo)
        XCTAssertEqual(Set(app.machines.map(\.machine.name)), ["studio", "laptop"])
    }

    // MARK: The project order

    func testGivenAMoveTheHubShouldKeepItAndTheNextLaunchShowIt() async throws {
        for member in [MeshFleet.studio, MeshFleet.laptop] { fleet.run("ag-\(member)", on: member) }
        fleet.order = ["p-elsewhere"]
        let app = try await app()
        try await until("the hub's order") { app.projectSettings.order == ["p-elsewhere"] }
        try await until("both projects") { app.projectGroups.count == 2 }
        let shown = app.projectGroups.map(\.id)
        app.moveProjectGroup(shown[1], before: shown[0])
        XCTAssertEqual(app.projectGroups.map(\.id), [shown[1], shown[0]])
        try await until("the hub to have it") { fleet.order == ["p-elsewhere", shown[1], shown[0]] }

        fleet.order = nil
        app.moveProjectGroup(shown[0], before: shown[1])
        try await until("the refusal") { app.toast != nil }
        XCTAssertEqual(app.projectGroups.map(\.id), [shown[1], shown[0]], "put back")
        XCTAssertEqual(app.toast?.text.contains("projects needs a grant from an admin"), true)
    }

    // MARK: Push

    private let config = PushConfig(relay: URL(string: "https://relay.test")!, topic: "t", environment: "development", keychainGroup: nil)

    /// A registrar holding a ticket for its token already, so it asks no relay.
    private func registrar(_ app: AppState, _ defaults: UserDefaults) -> PushRegistrar {
        let token = Data([1, 2, 3])
        defaults.set("ticket", forKey: "PP_push_ticket")
        defaults.set(PushRelay.hex(token), forKey: "PP_push_ticket_token")
        let push = PushRegistrar(defaults: defaults, config: config, replyLimit: 2, previewKey: { _ in "key" })
        push.appState = app
        push.didRegister(token: token)
        return push
    }

    func testGivenPushEachMachineThatAllowsItShouldRegisterThisIPadOnce() async throws {
        fleet.withoutPush(MeshFleet.laptop)
        let app = try await app(), defaults = try defaults()
        try await until("their grants") { app.machines.allSatisfy { $0.allowsPush != nil } }
        let push = registrar(app, defaults)
        let studio = try machine(MeshFleet.studio, in: app)
        try await until("the registration") { push.covers(machineID: studio.id) }
        for machine in app.machines { push.grantsRead(machine) }
        try await settle()
        let sent = fleet.requests("push_register", to: MeshFleet.studio)
        XCTAssertEqual(sent.count, 1, "the grants read again change nothing")
        let device = try XCTUnwrap(sent.first?["device"] as? [String: Any])
        XCTAssertEqual(device["device_id"] as? String, "device-\(F.device)")
        XCTAssertEqual(device["host_tag"] as? String, MeshFleet.studio, "its pushes say which machine they're from")
        XCTAssertEqual(fleet.requests("push_register", to: MeshFleet.laptop).count, 0, "it allows this iPad no push")
        XCTAssertFalse(push.covers(machineID: try machine(MeshFleet.laptop, in: app).id), "so local alerts carry on")
    }

    func testGivenPushTurnedOffTheMachineShouldForgetThisIPad() async throws {
        let app = try await app(), defaults = try defaults()
        try await until("their grants") { app.machines.allSatisfy { $0.allowsPush != nil } }
        let push = registrar(app, defaults)
        try await until("both registrations") { push.registeredMachines.count == 2 }
        defaults.set(false, forKey: PushSettings.enabledKey)
        push.refresh()
        try await until("both to forget it") { push.registeredMachines.isEmpty }
        for member in [MeshFleet.studio, MeshFleet.laptop] {
            XCTAssertEqual(fleet.requests("push_unregister", to: member).map { $0["device_id"] as? String }, ["device-\(F.device)"])
        }
    }

    private func route(_ tag: String) throws -> PushRoute {
        try XCTUnwrap(PushRoute(userInfo: ["pp": ["v": 1, "h": tag, "a": "ag-1", "k": "question", "e": "e-1"] as [String: Any]]))
    }

    func testGivenATapItsAgentShouldBeChosenOnItsOwnMachine() async throws {
        let app = try await app()
        try await until("both to run") { app.machines.allSatisfy(\.state.isDaemonRunning) }
        let studio = try machine(MeshFleet.studio, in: app), laptop = try machine(MeshFleet.laptop, in: app)
        let registry = WorkspaceRegistry()
        let agent = AgentModel(id: "ag-1", name: "Agent", agentType: "claude", status: .running, prompt: "", startedAt: "")
        let roots = [studio, laptop].map { ProjectKey(machineId: $0.id, root: "/tmp/tablet-mesh-\(UUID())").id }
        defer { roots.forEach(registry.forgetProject) }
        let push = PushRegistrar(defaults: try defaults(), config: config, previewKey: { _ in "key" })
        // Tapped before the machines were loaded, as when it launches the app.
        push.open(try route(MeshFleet.laptop))
        XCTAssertNil(app.pendingSelectAgentId)
        push.appState = app
        XCTAssertEqual(app.pendingSelectAgentId, "ag-1")
        registry.reconcile(projectRoot: roots[0], rootAgents: [agent], worktrees: [])
        XCTAssertNil(app.takePendingAgent(in: registry), "the other machine's agent isn't it")
        registry.reconcile(projectRoot: roots[1], rootAgents: [agent], worktrees: [])
        XCTAssertEqual(app.takePendingAgent(in: registry)?.agentId, "ag-1", "its own machine has it now")
        XCTAssertNil(app.pendingSelectAgentId)
        try await settle()
        XCTAssertEqual(fleet.dials, [MeshFleet.studio], "the open session reaches it")
    }

    func testGivenATapForAMachineTheSessionCannotReachItShouldBeOpenedDirectly() async throws {
        fleet.turnOff(MeshFleet.laptop)
        let app = try await app()
        let laptop = try machine(MeshFleet.laptop, in: app)
        try await until("the laptop to be offline") { if case .offline = laptop.state { true } else { false } }
        let push = PushRegistrar(defaults: try defaults(), config: config, previewKey: { _ in "key" })
        push.appState = app
        push.open(try route(MeshFleet.laptop))
        try await until("its own session") { app.deviceMesh.connection.isOpen && app.deviceMesh.connection.computer?.id == MeshFleet.laptop }
        XCTAssertEqual(fleet.dials, [MeshFleet.studio, MeshFleet.laptop])
    }

    // MARK: Chat

    /// Opened, read, sent to and steered on a machine reached through another.
    func testGivenAChatOnAMeshMachineItShouldOpenFollowSendAndSteer() async throws {
        fleet.chat(#"""
            {"agent_id":"ag-chat","revision":3,"thread":{"driver":"claude","native_session_id":"s-1"},
             "capabilities":{"streaming":true,"interrupt":true,"steer":true},
             "turn":{"id":"t1","status":"running","started_at_ms":1},
             "items":[{"id":"i1","turn_id":"t1","status":"running","type":"assistant_message","text":"Look"}],
             "requests":[]}
            """#)
        let app = try await app()
        let laptop = try machine(MeshFleet.laptop, in: app)
        try await until("the laptop to run") { laptop.state.isDaemonRunning }
        let chat = AgentConversation(agentId: "ag-chat")
        addTeardownBlock { @MainActor in chat.stop() }
        chat.start(client: laptop.endpoint.makeClient())
        try await until("its first snapshot") { chat.snapshot != nil }
        fleet.push(["type": "conversation_update", "agent_id": "ag-chat", "revision": 4,
                    "event": ["type": "text_delta", "item_id": "i1", "text": "ing"]])
        try await until("its text") { chat.items.first?.body == .assistantMessage(text: "Looking") }

        let sent = await chat.send(text: "Ship it", attachments: [], mentions: [])
        XCTAssertTrue(sent, chat.error ?? "")
        let steered = await chat.steer(text: "Not that", attachments: [], mentions: [], expectedTurnId: "t1")
        XCTAssertTrue(steered, chat.error ?? "")
        XCTAssertEqual(fleet.requests("conversation_submit", to: MeshFleet.laptop).map { $0["text"] as? String }, ["Ship it"])
        let steer = try XCTUnwrap(fleet.requests("conversation_submit_steered", to: MeshFleet.laptop).first)
        XCTAssertEqual(steer["text"] as? String, "Not that")
        XCTAssertEqual(steer["expected_turn_id"] as? String, "t1")
        XCTAssertEqual(fleet.requests("conversation_subscribe", to: MeshFleet.studio).count, 0, "the machine asked is the laptop")
        XCTAssertEqual(fleet.dials, [MeshFleet.studio], "over the one session")
    }
}

/// Keys that only a test has: what it does never touches those of the device it runs on.
private final class TestSigningKeys: SigningKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var held: [SigningKey]
    init(_ held: [SigningKey] = []) { self.held = held }

    static func key() -> SigningKey {
        SigningKey(
            place: SigningPlace(machine: "m-office", entry: "thirdhand"), name: "Office PC",
            point: P256.Signing.PrivateKey().publicKey.x963Representation, made: Date())
    }

    func make(for place: SigningPlace, name: String) throws -> SigningKey { throw CancellationError() }
    func all() throws -> [SigningKey] { lock.withLock { held } }
    func sign(_ data: Data, with key: SigningKey, asking prompt: SigningPrompt) throws -> Data { throw CancellationError() }
    func remove(_ ids: [String]) throws { lock.withLock { held.removeAll { ids.contains($0.id) } } }
}

#endif
