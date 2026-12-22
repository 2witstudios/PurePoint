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
        XCTAssertEqual(device.deviceID, "phone-d-1")
        XCTAssertEqual(device.hostTag, "m-studio")
        XCTAssertEqual(device.kinds, settings.kinds)
        XCTAssertFalse(device.previews)
    }

    func testGivenPushTurnedOffEveryMachineThatAllowsItShouldForgetThisPhoneOnce() async throws {
        try await turnOff(laptopPush: false) { studio, laptop, mesh in
            for _ in 0..<500 where studio.requests("push_unregister").isEmpty { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(studio.requests("push_unregister").first?["device_id"] as? String, "phone-\(MeshEnrollmentFixtures.device)")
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
            self.push?.connected(DeviceSessionLink(host: "mesh:next", service: DeviceMachines(
                sessionMachine: "studio", roster: MachineRoster([.init(id: "studio", name: "Studio")])) { next.daemon.client($0) }))
            for _ in 0..<500 where next.requests("push_unregister").isEmpty { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertFalse(next.requests("push_unregister").isEmpty)
        }
    }

    /// A mesh of Studio and Laptop, connected with push turned off on this phone.
    private func turnOff(
        laptopPush: Bool, silent: Bool = false, _ check: (ScriptedMachine, ScriptedMachine, DeviceMesh) async throws -> Void
    ) async throws {
        typealias F = MeshEnrollmentFixtures
        let suite = "test.push.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        defaults.set(false, forKey: PushSettings.enabledKey)
        let policy = try JSONSerialization.data(withJSONObject: ["format": 2, "alg": "ES256", "sig": "x", "policy": ["mesh_id": F.meshId, "version": 7, "members": [Any]()] as [String: Any]])
        let store = Store(MeshMembership(
            enrollment: MeshEnrollment(meshID: F.meshId, memberID: F.device, memberCertDER: F.deviceCert, rootCertDER: F.root,
                                       policyEnvelope: policy, policy: MeshPolicyRank(adminEpoch: 1, version: 7)),
            invite: MeshInvite(meshID: F.meshId, rootSHA256: "", computer: F.computer, name: "studio", endpoints: [], hub: [], token: "t", expiresAt: 0)))
        let mesh = DeviceMesh(membership: MeshMembershipModel(store: store, enrollStore: store), agentControl: AgentControlModel(defaults: defaults))

        let studio = ScriptedMachine(), laptop = ScriptedMachine()
        for (machine, push) in [(studio, true), (laptop, laptopPush)] {
            machine.always("health", #"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":24,"agent_count":0}"#)
            machine.always("device_grants", #"{"type":"device_grants","terminals":"view","machine_terminals":"view","workspace_management":false,"machine_home":false,"push":\#(push)}"#)
            machine.always("inventory", #"{"type":"inventory","complete":true}"#)
            machine.always("push_unregister", #"{"type":"ok"}"#)
        }
        if silent { laptop.always("push_unregister") { _ in nil } }
        let service = DeviceMachines(sessionMachine: "studio", roster: MachineRoster([.init(id: "studio", name: "Studio"), .init(id: "laptop", name: "Laptop")])) {
            ($0 == "laptop" ? laptop : studio).daemon.client($0)
        }
        let push = PhonePush(defaults: defaults, config: PushConfig(relay: URL(string: "https://relay.test")!, topic: "t", environment: "sandbox", keychainGroup: nil), replyLimit: 0.3)
        self.push = push
        push.mesh = mesh
        push.connected(DeviceSessionLink(host: "mesh:\(F.meshId)", service: service))
        mesh.agentControl.transport(host: "mesh:\(F.meshId)", connected: true, service: service)
        try await check(studio, laptop, mesh)
        push.connected(nil)
    }
}
