#if os(iOS)
import Foundation
import SwiftUI
import XCTest
@testable import PurePoint

private typealias F = MeshEnrollmentFixtures

// The iPad on its mesh (V3): the one session it keeps, the sidebar's machines over it, push from
// each of them, and a chat on one.

private nonisolated final class MembershipStore: MeshMembershipStore, MeshEnrollStateStore, @unchecked Sendable {
    private let lock = NSLock()
    private var value: MeshMembership?
    init(_ value: MeshMembership?) { self.value = value }
    func load() throws -> MeshMembership? { lock.withLock { value } }
    func save(_ membership: MeshMembership) throws { lock.withLock { value = membership } }
    func load() throws -> MeshEnrollState? { nil }
    func save(_ state: MeshEnrollState) throws {}
    func clear() throws { lock.withLock { value = nil } }
}

private nonisolated struct StoppedClock: MeshEnrollClock {
    let time: Int64
    func now() -> Int64 { time }
    func sleep(seconds: Double) async throws {}
}

/// A mesh of machines in memory. Each session is to one of them, and calls to the others come
/// through it as `MeshPeerCall`s, as the hub carries them.
private nonisolated final class Fleet: @unchecked Sendable {
    typealias Frame = MuxDaemon.Frame
    static let studio = F.computer, laptop = "m-laptop"

    private let lock = NSLock()
    private var calls: [(member: String, request: Frame)] = []
    private var pipes: [MemoryPipe] = []
    private var subscribers: [MuxDaemon.Channel] = []
    private var refusals: [String: MeshDeviceDialer.Failure] = [:]
    private var dialled: [String] = []
    private var noPush: Set<String> = []
    private var off: Set<String> = []
    private var snapshot = ""

    /// Dialling `member` fails so, until nil.
    func refuse(_ member: String, _ failure: MeshDeviceDialer.Failure?) { lock.withLock { refusals[member] = failure } }
    /// `member` grants this iPad everything but push.
    func withoutPush(_ member: String) { lock.withLock { _ = noPush.insert(member) } }
    /// `member` is asleep: the hub can't reach it.
    func turnOff(_ member: String) { lock.withLock { _ = off.insert(member) } }
    /// What a chat's subscription answers.
    func chat(_ json: String) { lock.withLock { snapshot = json } }

    var dials: [String] { lock.withLock { dialled } }
    func requests(_ kind: String, to member: String) -> [Frame] {
        lock.withLock { calls }.filter { $0.member == member && $0.request["type"] as? String == kind }.map(\.request)
    }
    /// Sends `frame` to the open chat.
    func push(_ frame: Frame) { lock.withLock { subscribers }.forEach { $0.reply(frame) } }
    /// The open session's connection drops.
    func hangUp() { lock.withLock { pipes }.last?.finish() }

    func session(to member: String) async throws -> MeshDeviceSession {
        let failure = lock.withLock { () -> MeshDeviceDialer.Failure? in
            dialled.append(member)
            return refusals[member]
        }
        if let failure { throw failure }
        let pipe = MemoryPipe()
        lock.withLock { pipes.append(pipe) }
        let daemon = MuxDaemon.machine(
            on: pipe, hello: MuxDaemon.hello(machine: member, member: F.device, mesh: F.meshId), grants: grants(of: member)
        ) { [self] request, channel in
            if request["type"] as? String == "mesh_peer_call", let peer = request["member"] as? String,
                let inner = request["request"] as? Frame
            {
                answer(inner, from: peer, on: channel)
            } else {
                answer(request, from: member, on: channel)
            }
        }
        _ = daemon
        return try await MeshDeviceSession.start(
            DeviceMux.start(pipe), machine: member, trust: Self.membership().trust, route: "hub.example.net:7443")
    }

    private func grants(of member: String) -> Frame {
        var grants = MuxDaemon.control
        grants["push"] = lock.withLock { !noPush.contains(member) }
        return grants
    }

    private func answer(_ request: Frame, from member: String, on channel: MuxDaemon.Channel) {
        let kind = request["type"] as? String ?? ""
        let (isOff, snapshot) = lock.withLock {
            calls.append((member, request))
            return (off.contains(member), self.snapshot)
        }
        if isOff {
            return channel.reply(["type": "error", "code": "PEER_UNREACHABLE", "message": "No route answered"])
        }
        switch kind {
        case "health":
            channel.reply(["type": "health_report", "pid": 1, "uptime_seconds": 2, "protocol_version": 24, "projects": [String](), "agent_count": 0])
        case "device_grants": channel.reply(grants(of: member))
        case "push_register", "push_unregister": channel.reply(["type": "ok"])
        case "conversation_subscribe":
            lock.withLock { subscribers.append(channel) }
            let value = (try? JSONSerialization.jsonObject(with: Data(snapshot.utf8))) ?? [String: Any]()
            channel.reply(["type": "conversation_subscribed", "snapshot": value])
        case "conversation_submit", "conversation_submit_steered":
            channel.reply(["type": "conversation_receipt", "agent_id": "ag-chat", "delivery": [
                "request_id": request["request_id"] ?? "", "message_id": "message", "turn_id": "t2", "state": "queued",
            ]])
        default: channel.reply(["type": "error", "code": "PARSE_ERROR", "message": "Unsupported"])
        }
    }

    // MARK: The membership

    static func policy(version: Int64 = 7, revoked: [String] = []) throws -> Data {
        let serial = X509(der: F.deviceCert)?.serialHex ?? ""
        return try F.envelope(policy: [
            "mesh_id": F.meshId, "version": version, "admin_epoch": 1, "name": "home",
            "hub_addresses": ["hub.example.net:7443"], "revoked": revoked.map { ["id": $0] },
            "members": [
                ["id": studio, "kind": "computer", "name": "studio", "cert_serial": "0a", "admin": true],
                ["id": laptop, "kind": "computer", "name": "laptop", "cert_serial": "0b"],
                ["id": F.device, "kind": "device", "name": "ipad", "cert_serial": serial],
            ],
        ], epoch: 1)
    }

    static func membership() -> MeshMembership {
        MeshMembership(
            enrollment: MeshEnrollment(
                meshID: F.meshId, memberID: F.device, memberCertDER: F.deviceCert, rootCertDER: F.root,
                policyEnvelope: (try? policy()) ?? Data(), policy: MeshPolicyRank(adminEpoch: 1, version: 7)),
            invite: MeshInvite(
                meshID: F.meshId, rootSHA256: "", computer: studio, name: "studio", endpoints: [], hub: [], token: "t",
                expiresAt: 0))
    }
}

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
    fileprivate let fleet = Fleet()

    func defaults() throws -> UserDefaults {
        let suite = "test.tablet.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        return defaults
    }

    /// An iPad's mesh whose waits between rounds pass at once.
    func mesh(sessions: MeshMachineSessions, defaults: UserDefaults? = nil, joined: Bool = true) throws -> TabletMesh {
        let store = MembershipStore(joined ? Fleet.membership() : nil)
        let model = MeshMembershipModel(
            store: store, enrollStore: store,
            keychain: MeshDeviceKeychain(enclaveTag: "test.tablet.enclave", tlsTag: "test.tablet.tls", certificateLabel: "test.tablet.device"),
            clock: StoppedClock(time: X509(der: F.deviceCert)?.notBefore ?? 0))
        let mesh = TabletMesh(membership: model, sessions: sessions, defaults: try defaults ?? self.defaults())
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
        XCTAssertEqual(fleet.dials, [Fleet.studio], "the inviting machine leads at first")
        first.reach(Fleet.laptop)
        try await until("the laptop's") { first.connection.isOpen && first.connection.computer?.id == Fleet.laptop }

        let next = try mesh(sessions: MeshMachineSessions(), defaults: defaults)
        next.start()
        try await until("the next launch's session") { next.connection.isOpen }
        XCTAssertEqual(fleet.dials.last, Fleet.laptop)
    }

    func testGivenAMachineThatCannotBeReachedTheNextShouldBeOpenedAtOnce() async throws {
        fleet.refuse(Fleet.studio, .refused(code: "PEER_IDENTITY", message: ""))
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        XCTAssertEqual(fleet.dials, [Fleet.studio, Fleet.laptop])
        guard case .open = sessions.state else { return XCTFail("\(sessions.state)") }
        XCTAssertTrue(mesh.statusText.hasPrefix("Connected through laptop"), mesh.statusText)
    }

    func testGivenNoMachineToReachItShouldSayWhyAndKeepTrying() async throws {
        for member in [Fleet.studio, Fleet.laptop] { fleet.refuse(member, .refused(code: "PEER_BUSY", message: "")) }
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a second round") { fleet.dials.count >= 4 }
        XCTAssertEqual(mesh.statusText, "That machine is busy.")
        guard case .failed("That machine is busy.") = sessions.state else { return XCTFail("\(sessions.state)") }
        fleet.refuse(Fleet.studio, nil)
        try await until("a session") { mesh.connection.isOpen }
    }

    /// Every machine would say the same, so none is asked in turn.
    func testGivenThisIPadWasRemovedNoOtherMachineShouldBeTried() async throws {
        fleet.refuse(Fleet.studio, .refused(code: "REVOKED", message: ""))
        let mesh = try mesh(sessions: MeshMachineSessions())
        mesh.start()
        try await until("the refusal") { mesh.connection.isRefused }
        mesh.setForeground(false)
        mesh.setForeground(true)
        mesh.retry()
        try await settle()
        XCTAssertEqual(fleet.dials, [Fleet.studio])
        mesh.retry(byPerson: true)
        try await until("the person's own try") { fleet.dials.count == 2 }
    }

    func testGivenTheSessionDropsTheNextMachineShouldTakeOver() async throws {
        let mesh = try mesh(sessions: MeshMachineSessions())
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        fleet.refuse(Fleet.studio, .closed)
        fleet.hangUp()
        try await until("the laptop's session") { mesh.connection.isOpen && mesh.connection.computer?.id == Fleet.laptop }
    }

    func testGivenTheBackgroundTheSessionShouldEndAndTheForegroundShouldReopenIt() async throws {
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        mesh.setForeground(false)
        guard case .none = sessions.state else { return XCTFail("\(sessions.state)") }
        mesh.setForeground(true)
        try await until("it again") { mesh.connection.isOpen }
        XCTAssertEqual(fleet.dials, [Fleet.studio, Fleet.studio])
    }

    func testGivenTheOpenMachineLeavesTheMeshAnotherShouldBeOpened() async throws {
        let mesh = try mesh(sessions: MeshMachineSessions())
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        XCTAssertNil(mesh.membership.adoptPolicy(try Fleet.policy(version: 8, revoked: [Fleet.studio])))
        try await until("the laptop's session") { mesh.connection.isOpen && mesh.connection.computer?.id == Fleet.laptop }
    }

    func testGivenNoMeshNothingShouldDialAndLeavingShouldEndTheSession() async throws {
        let outside = try mesh(sessions: MeshMachineSessions(), joined: false)
        outside.start()
        try await settle()
        XCTAssertEqual(fleet.dials, [])
        let sessions = MeshMachineSessions(), mesh = try mesh(sessions: sessions)
        mesh.start()
        try await until("a session") { mesh.connection.isOpen }
        mesh.membership.leave()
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
        fleet.turnOff(Fleet.laptop)
        let sessions = MeshMachineSessions(), studio = States(), laptop = States()
        let rows = [
            MeshMachineConnection(machine: machine(Fleet.studio), sessions: sessions, onState: studio.add),
            MeshMachineConnection(machine: machine(Fleet.laptop), sessions: sessions, onState: laptop.add),
        ]
        for row in rows { await row.connect() }
        try await until("connecting") { studio.last == .connecting && laptop.last == .connecting }
        sessions.set(.open(try await fleet.session(to: Fleet.studio)))
        try await until("the session's own machine") { studio.last == .connected(.running) }
        try await until("the one that's off") { if case .offline = laptop.last { true } else { false } }
        sessions.set(.failed("No route"))
        try await until("no session") { studio.last == .offline("No route", cause: .other, title: MeshMachineConnection.noSession) }
        for row in rows { await row.disconnect() }
        XCTAssertEqual(studio.last, .disconnected)
    }

    func testGivenNoSessionAMeshMachineShouldCountAsNotRunning() async throws {
        let id = machine(Fleet.laptop).id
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
    /// The app on a mesh, with no SSH machine, once its machines are up.
    private func app() async throws -> AppState {
        let sessions = MeshMachineSessions.shared
        let app = AppState(startProject: { _ in }, followsLocalDaemon: false)
        app.deviceMesh = try mesh(sessions: sessions)
        addTeardownBlock { @MainActor in
            app.deviceMesh.onRoster = {}
            app.deviceMesh.connection.close()
            for machine in app.machines { machine.disconnect(forgetting: true) }
            AppActivity.shared.onSuspend = {}
            sessions.set(.none)
        }
        app.startMeshFollowing()
        try await until("the mesh's machines") { app.sidebarMachines.count == 2 }
        return app
    }

    private func machine(_ member: String, in app: AppState) throws -> MachineState {
        try XCTUnwrap(app.machines.first { $0.machine.meshMemberId == member })
    }

    func testGivenAMeshAndNoSSHMachineItsMachinesShouldBeTheSidebars() async throws {
        fleet.withoutPush(Fleet.laptop)
        let app = try await app()
        XCTAssertEqual(Set(app.sidebarMachines.map(\.machine.name)), ["studio", "laptop"])
        try await until("both to run") { app.machines.allSatisfy(\.state.isDaemonRunning) }
        try await until("their grants") { app.machines.allSatisfy { $0.allowsPush != nil } }
        XCTAssertEqual(try machine(Fleet.studio, in: app).allowsPush, true)
        XCTAssertEqual(try machine(Fleet.laptop, in: app).allowsPush, false)
        XCTAssertNil(try machine(Fleet.studio, in: app).meshGate(.terminalInput, project: nil), "it may control terminals")
        XCTAssertNil(app.deviceMesh.membership.adoptPolicy(try Fleet.policy(version: 8, revoked: [Fleet.laptop])))
        try await until("the laptop to go") { app.sidebarMachines.map(\.machine.name) == ["studio"] }
    }

    /// R14: reached both ways, a machine is one row, through the mesh.
    func testGivenAnSSHMachineInTheMeshOnlyItsMeshRowShouldShow() async throws {
        let app = try await app()
        var ssh = Machine(id: UUID(), name: "studio-ssh", sshHost: "studio")
        ssh.enrolledMemberId = Fleet.studio
        app.machines.append(MachineState(machine: ssh, appState: app, registry: nil))
        XCTAssertEqual(app.machines.count, 3)
        XCTAssertEqual(Set(app.sidebarMachines.map(\.machine.name)), ["studio", "laptop"])
        XCTAssertEqual(app.mergedSSHMachinesByMember[Fleet.studio]?.id, ssh.id)
    }

    /// Merging drops the SSH row's projects, but never one with unsaved edits: it stays, and in reach.
    func testGivenUnsavedEditsOnAnSSHMachineNowInTheMeshTheyShouldBeKept() async throws {
        let app = try await app()
        var machine = Machine(id: UUID(), name: "studio-ssh", sshHost: "studio")
        machine.enrolledMemberId = Fleet.studio
        let ssh = MachineState(
            machine: machine, appState: app, registry: nil, snapshots: MachineCheckoutSnapshotStore(defaults: nil))
        func project(_ root: String) -> ProjectState {
            let endpoint = DaemonEndpoint.machine(ssh.id)
            return ProjectState(
                projectRoot: root, service: DaemonWorkspaceService(), registry: nil, endpoint: endpoint,
                host: DaemonProjectHost(client: endpoint.makeClient(), machineId: ssh.id))
        }
        let edited = project("/srv/edited"), clean = project("/srv/clean")
        ssh.replaceProjectsForTesting([edited, clean])
        ssh.setStateForTesting(.connected(.running))
        let editor = EditorState()
        editor.host = edited.host
        editor.currentFile = EditorTab(
            id: "/srv/edited/main.rs", name: "main.rs", content: "x", isDirty: true, lastModified: nil,
            isBinary: false, language: .plaintext)
        app.machines.append(ssh)
        app.settleMergedMachines()
        try await until("SSH to end") { ssh.state == .disconnected }
        XCTAssertEqual(ssh.projects.map(\.projectRoot), ["/srv/edited"])
        XCTAssertTrue(edited.isUnavailable)
        XCTAssertEqual(ssh.unsavedFileNames, ["main.rs"])
        XCTAssertTrue(app.sidebarMachines.contains { $0 === ssh }, "its row stays while it holds them")
        editor.currentFile = nil
        XCTAssertFalse(app.sidebarMachines.contains { $0 === ssh })
    }

    /// At launch its SSH connection is queued before the mesh's machines are known: it ends too,
    /// and what was chosen on it is its mesh machine's from then on.
    func testGivenAnSSHMachineNotYetConnectedItShouldEndAndTheLibraryShouldUseItsMeshMachine() async throws {
        let app = try await app()
        var machine = Machine(id: UUID(), name: "studio-ssh", sshHost: "studio")
        machine.enrolledMemberId = Fleet.studio
        let ssh = MachineState(machine: machine, appState: app, registry: nil)
        XCTAssertEqual(ssh.state, .disconnected)
        app.machines.append(ssh)
        app.pickedLibraryMachineId = ssh.id
        app.settleMergedMachines()
        try await until("its connection to end") { ssh.isUserDisconnecting }
        XCTAssertTrue(app.libraryMachine === (try self.machine(Fleet.studio, in: app)))
    }

    // MARK: Push

    private let config = PushConfig(relay: URL(string: "https://relay.test")!, topic: "t", environment: "sandbox", keychainGroup: nil)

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
        fleet.withoutPush(Fleet.laptop)
        let app = try await app(), defaults = try defaults()
        try await until("their grants") { app.machines.allSatisfy { $0.allowsPush != nil } }
        let push = registrar(app, defaults)
        let studio = try machine(Fleet.studio, in: app)
        try await until("the registration") { push.covers(machineID: studio.id) }
        for machine in app.machines { push.grantsRead(machine) }
        try await settle()
        let sent = fleet.requests("push_register", to: Fleet.studio)
        XCTAssertEqual(sent.count, 1, "the grants read again change nothing")
        let device = try XCTUnwrap(sent.first?["device"] as? [String: Any])
        XCTAssertEqual(device["device_id"] as? String, "device-\(F.device)")
        XCTAssertEqual(device["host_tag"] as? String, Fleet.studio, "its pushes say which machine they're from")
        XCTAssertEqual(fleet.requests("push_register", to: Fleet.laptop).count, 0, "it allows this iPad no push")
        XCTAssertFalse(push.covers(machineID: try machine(Fleet.laptop, in: app).id), "so local alerts carry on")
    }

    func testGivenPushTurnedOffTheMachineShouldForgetThisIPad() async throws {
        let app = try await app(), defaults = try defaults()
        try await until("their grants") { app.machines.allSatisfy { $0.allowsPush != nil } }
        let push = registrar(app, defaults)
        try await until("both registrations") { push.registeredMachines.count == 2 }
        defaults.set(false, forKey: PushSettings.enabledKey)
        push.refresh()
        try await until("both to forget it") { push.registeredMachines.isEmpty }
        for member in [Fleet.studio, Fleet.laptop] {
            XCTAssertEqual(fleet.requests("push_unregister", to: member).map { $0["device_id"] as? String }, ["device-\(F.device)"])
        }
    }

    /// R14: once the mesh reaches a machine, its SSH registration goes, or each event would arrive twice.
    func testGivenAnSSHMachineNowInTheMeshItShouldForgetItsSSHRegistration() async throws {
        let defaults = try defaults(), sent = Lines()
        let ssh = MachineState(machine: Machine(id: UUID(), name: "studio-ssh", sshHost: "studio"), appState: nil, registry: nil)
        ssh.setStateForTesting(.connected(.running))
        defaults.set([ssh.id.uuidString], forKey: "PP_push_registered_machines")
        let push = PushRegistrar(defaults: defaults, config: config, replyLimit: 2, previewKey: { _ in "key" })
        XCTAssertTrue(push.covers(machineID: ssh.id))
        let transport = InMemoryTransport { server in
            sent.add(try await DaemonLineReader(stream: server).readLine())
            try await server.send(Data(#"{"type":"ok"}"#.utf8) + [0x0A])
        }
        await DaemonEndpoint.$transportOverride.withValue({ _ in transport }) {
            let gone = await push.withdraw(ssh)
            XCTAssertTrue(gone)
        }
        let request = try XCTUnwrap(JSONSerialization.jsonObject(with: try XCTUnwrap(sent.all.first)) as? [String: Any])
        XCTAssertEqual(request["type"] as? String, "push_unregister")
        XCTAssertEqual(request["device_id"] as? String, PushSettings.deviceID(defaults), "the ID it registered over SSH")
        XCTAssertFalse(push.covers(machineID: ssh.id))
    }

    /// A machine that didn't take the withdrawal still pushes, so it is asked again later.
    func testGivenAFailedWithdrawalTheSSHRegistrationShouldBeKept() async throws {
        let defaults = try defaults()
        let ssh = MachineState(machine: Machine(id: UUID(), name: "studio-ssh", sshHost: "studio"), appState: nil, registry: nil)
        defaults.set([ssh.id.uuidString], forKey: "PP_push_registered_machines")
        let push = PushRegistrar(defaults: defaults, config: config, replyLimit: 2, previewKey: { _ in "key" })
        ssh.setStateForTesting(.offline("Connection refused"))
        let whileOffline = await push.withdraw(ssh)
        XCTAssertFalse(whileOffline)
        ssh.setStateForTesting(.connected(.running))
        let transport = InMemoryTransport { server in
            _ = try await DaemonLineReader(stream: server).readLine()
            try await server.send(Data(#"{"type":"error","code":"INTERNAL","message":"no"}"#.utf8) + [0x0A])
        }
        await DaemonEndpoint.$transportOverride.withValue({ _ in transport }) {
            let refused = await push.withdraw(ssh)
            XCTAssertFalse(refused)
        }
        XCTAssertTrue(push.registeredMachines.contains(ssh.id))
    }

    private nonisolated final class Lines: @unchecked Sendable {
        private let lock = NSLock()
        private var lines: [Data] = []
        var all: [Data] { lock.withLock { lines } }
        func add(_ line: Data) { lock.withLock { lines.append(line) } }
    }

    private func route(_ tag: String) throws -> PushRoute {
        try XCTUnwrap(PushRoute(userInfo: ["pp": ["v": 1, "h": tag, "a": "ag-1", "k": "question", "e": "e-1"] as [String: Any]]))
    }

    func testGivenATapItsAgentShouldBeChosenOnItsOwnMachine() async throws {
        let app = try await app()
        try await until("both to run") { app.machines.allSatisfy(\.state.isDaemonRunning) }
        let studio = try machine(Fleet.studio, in: app), laptop = try machine(Fleet.laptop, in: app)
        let registry = WorkspaceRegistry()
        let agent = AgentModel(id: "ag-1", name: "Agent", agentType: "claude", status: .running, prompt: "", startedAt: "")
        let roots = [studio, laptop].map { ProjectKey(machineId: $0.id, root: "/tmp/tablet-mesh-\(UUID())").id }
        defer { roots.forEach(registry.forgetProject) }
        let push = PushRegistrar(defaults: try defaults(), config: config, previewKey: { _ in "key" })
        // Tapped before the machines were loaded, as when it launches the app.
        push.open(try route(Fleet.laptop))
        XCTAssertNil(app.pendingSelectAgentId)
        push.appState = app
        XCTAssertEqual(app.pendingSelectAgentId, "ag-1")
        registry.reconcile(projectRoot: roots[0], rootAgents: [agent], worktrees: [])
        XCTAssertNil(app.takePendingAgent(in: registry), "the other machine's agent isn't it")
        registry.reconcile(projectRoot: roots[1], rootAgents: [agent], worktrees: [])
        XCTAssertEqual(app.takePendingAgent(in: registry)?.agentId, "ag-1", "its own machine has it now")
        XCTAssertNil(app.pendingSelectAgentId)
        try await settle()
        XCTAssertEqual(fleet.dials, [Fleet.studio], "the open session reaches it")
    }

    func testGivenATapForAMachineTheSessionCannotReachItShouldBeOpenedDirectly() async throws {
        fleet.turnOff(Fleet.laptop)
        let app = try await app()
        let laptop = try machine(Fleet.laptop, in: app)
        try await until("the laptop to be offline") { if case .offline = laptop.state { true } else { false } }
        let push = PushRegistrar(defaults: try defaults(), config: config, previewKey: { _ in "key" })
        push.appState = app
        push.open(try route(Fleet.laptop))
        try await until("its own session") { app.deviceMesh.connection.isOpen && app.deviceMesh.connection.computer?.id == Fleet.laptop }
        XCTAssertEqual(fleet.dials, [Fleet.studio, Fleet.laptop])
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
        let laptop = try machine(Fleet.laptop, in: app)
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
        XCTAssertEqual(fleet.requests("conversation_submit", to: Fleet.laptop).map { $0["text"] as? String }, ["Ship it"])
        let steer = try XCTUnwrap(fleet.requests("conversation_submit_steered", to: Fleet.laptop).first)
        XCTAssertEqual(steer["text"] as? String, "Not that")
        XCTAssertEqual(steer["expected_turn_id"] as? String, "t1")
        XCTAssertEqual(fleet.requests("conversation_subscribe", to: Fleet.studio).count, 0, "the machine asked is the laptop")
        XCTAssertEqual(fleet.dials, [Fleet.studio], "over the one session")
    }
}
#endif
