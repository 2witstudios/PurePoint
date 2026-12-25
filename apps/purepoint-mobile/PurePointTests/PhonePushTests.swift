import XCTest
@testable import PurePoint

@MainActor
final class PhonePushTests: XCTestCase {
    private var push: PhonePush?

    private nonisolated final class Store: MeshMembershipStore, MeshEnrollStateStore, @unchecked Sendable {
        let membership: MeshMembership
        init(_ membership: MeshMembership) { self.membership = membership }
        func load() throws -> MeshMembership? { membership }
        func save(_ membership: MeshMembership) throws {}
        func load() throws -> MeshEnrollState? { nil }
        func save(_ state: MeshEnrollState) throws {}
        func clear() throws {}
    }

    /// One phone is one device to each machine, whichever session it registered through, and a
    /// machine's pushes carry that machine's own ID.
    func testGivenAMachineTheRegistrationShouldNameTheMemberAndTheMachine() {
        let settings = PushSettings(enabled: true, kinds: PushKinds(question: true, permission: true, finished: false, error: false), previews: false)
        let device = PhonePush.registration(member: "d-1", machine: "m-studio", relay: "https://relay.test", ticket: "t", previewKey: "k", settings: settings)
        XCTAssertEqual(device.deviceID, "device-d-1")
        XCTAssertEqual(device.hostTag, "m-studio")
        XCTAssertEqual(device.kinds, settings.kinds)
        XCTAssertFalse(device.previews)
    }

    func testGivenPushTurnedOffEveryMachineThatAllowsItShouldForgetThisPhoneOnce() async throws {
        try await turnOff(laptopPush: false) { studio, laptop, mesh in
            for _ in 0..<500 where studio.requests("push_unregister").isEmpty { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(studio.requests("push_unregister").first?["device_id"] as? String, "device-\(MeshEnrollmentFixtures.device)")
            _ = await mesh.agentControl.refresh()
            try await Task.sleep(for: .milliseconds(50))
            XCTAssertEqual(studio.requests("push_unregister").count, 1, "it was told already")
            XCTAssertTrue(laptop.requests("push_unregister").isEmpty, "that machine allows this phone no push")
        }
    }

    func testGivenAMachineThatNeverAnswersTheNextShouldStillBeTold() async throws {
        // The machines are told in order of name: Laptop, then Studio.
        try await turnOff(laptopPush: true, silent: true) { studio, laptop, _ in
            for _ in 0..<500 where studio.requests("push_unregister").isEmpty { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(laptop.requests("push_unregister").count, 1)
            XCTAssertEqual(studio.requests("push_unregister").count, 1)
        }
    }

    func testGivenANewSessionWhileAMachineIsAskedItsMachinesShouldBeToldToo() async throws {
        try await turnOff(laptopPush: true, silent: true) { _, laptop, _ in
            for _ in 0..<500 where laptop.requests("push_unregister").isEmpty { try await Task.sleep(for: .milliseconds(5)) }
            let next = ScriptedMachine()
            next.always("push_unregister", #"{"type":"ok"}"#)
            // The same mesh, through another machine.
            self.push?.connected(DeviceSessionLink(host: "mesh:\(MeshEnrollmentFixtures.meshId)", service: DeviceMachines(
                sessionMachine: "laptop", roster: MachineRoster([.init(id: "laptop", name: "Laptop")])) { next.daemon.client($0) }))
            for _ in 0..<500 where next.requests("push_unregister").isEmpty { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertFalse(next.requests("push_unregister").isEmpty)
        }
    }

    func testGivenAPushItsMachineShouldBeOpenedOnlyWhenTheOpenSessionCannotReachIt() async throws {
        try await turnOff(laptopPush: true, laptopOff: true) { _, _, mesh in
            var dialled: [String] = []
            mesh.connection.dial = { dialled.append($0.id); throw MeshDeviceDialer.Failure.notInMesh }
            @MainActor func tap(_ machine: String) throws {
                self.push?.open(try XCTUnwrap(PushRoute(userInfo: ["pp": ["v": 1, "h": machine, "a": "ag-1", "k": "question", "e": "e-1"] as [String: Any]])))
            }
            for _ in 0..<500 where mesh.agentControl.machines.contains(where: \.pending) { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(mesh.agentControl.machines.first { $0.id == "laptop" }?.online, false)
            XCTAssertEqual(mesh.agentControl.machines.first { $0.id == "studio" }?.online, true)
            try tap("studio")
            try await Task.sleep(for: .milliseconds(30))
            XCTAssertNil(mesh.connection.computer, "the open session reaches it")
            try tap("laptop")
            XCTAssertEqual(mesh.connection.computer?.id, "laptop")
            for _ in 0..<500 where dialled.isEmpty { try await Task.sleep(for: .milliseconds(5)) }
            XCTAssertEqual(dialled.first, "laptop")
            mesh.connection.close()
        }
    }

    /// A mesh of Studio and Laptop, connected with push turned off on this phone.
    private func turnOff(
        laptopPush: Bool, silent: Bool = false, laptopOff: Bool = false, _ check: @MainActor (ScriptedMachine, ScriptedMachine, DeviceMesh) async throws -> Void
    ) async throws {
        typealias F = MeshEnrollmentFixtures
        let suite = "test.push.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        defaults.set(false, forKey: PushSettings.enabledKey)
        let policy = try JSONSerialization.data(withJSONObject: ["format": 2, "alg": "ES256", "sig": "x", "policy": ["mesh_id": F.meshId, "version": 7, "members": ["studio", "laptop"].map { ["id": $0, "kind": "computer", "name": $0] }] as [String: Any]])
        let store = Store(MeshMembership(
            enrollment: MeshEnrollment(meshID: F.meshId, memberID: F.device, memberCertDER: F.deviceCert, rootCertDER: F.root,
                                       policyEnvelope: policy, policy: MeshPolicyRank(adminEpoch: 1, version: 7)),
            invite: MeshInvite(meshID: F.meshId, rootSHA256: "", computer: F.computer, name: "studio", endpoints: [], hub: [], token: "t", expiresAt: 0)))
        let mesh = DeviceMesh(membership: MeshMembershipModel(store: store, enrollStore: store), agentControl: AgentControlModel(defaults: defaults), defaults: defaults)

        let studio = ScriptedMachine(), laptop = ScriptedMachine()
        for (machine, push) in [(studio, true), (laptop, laptopPush)] {
            machine.always("health", #"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":25,"agent_count":0}"#)
            machine.always("device_grants", #"{"type":"device_grants","terminals":"view","machine_terminals":"view","workspace_management":false,"machine_home":false,"push":\#(push)}"#)
            machine.always("inventory", #"{"type":"inventory","complete":true}"#)
            machine.always("push_unregister", #"{"type":"ok"}"#)
        }
        if laptopOff { laptop.always("health", #"{"type":"error","code":"PEER_UNREACHABLE","message":"No route answered"}"#) }
        if silent { laptop.always("push_unregister") { _ in nil } }
        let service = DeviceMachines(sessionMachine: "studio", roster: MachineRoster([.init(id: "studio", name: "Studio"), .init(id: "laptop", name: "Laptop")])) {
            ($0 == "laptop" ? laptop : studio).daemon.client($0)
        }
        let push = PhonePush(defaults: defaults, config: PushConfig(relay: URL(string: "https://relay.test")!, topic: "t", environment: "development", keychainGroup: nil), replyLimit: 0.3)
        self.push = push
        push.mesh = mesh
        push.connected(DeviceSessionLink(host: "mesh:\(F.meshId)", service: service))
        mesh.agentControl.transport(host: "mesh:\(F.meshId)", connected: true, service: service)
        try await check(studio, laptop, mesh)
        push.connected(nil)
    }
}
