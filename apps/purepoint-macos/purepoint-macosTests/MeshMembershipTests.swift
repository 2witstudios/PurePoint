import CryptoKit
import Foundation
import XCTest
@testable import PurePoint

private typealias F = MeshEnrollmentFixtures

// The phone's and the tablet's mesh after joining (MESH-PHONE wiring): the stored membership, its
// key mode, and the lifecycle of its `pu-device/3` session.

private nonisolated enum Fixture {
    static let hub = "hub.example.net:7443"
    static let inviteEndpoint = "192.168.1.20:7443"

    static func policy(members: [[String: Any]], revoked: [[String: Any]] = [], hubAddresses: [String] = [hub],
                       name: String? = "home") -> Data {
        var policy: [String: Any] = ["mesh_id": F.meshId, "version": 7, "members": members,
                                     "revoked": revoked.map(removal),
                                     "hub_addresses": hubAddresses]
        if let name { policy["name"] = name }
        return try! JSONSerialization.data(withJSONObject: ["format": 2, "alg": "ES256", "policy": policy, "sig": "x"])
    }

    /// `entry` with the time and reason every revocation has.
    static func removal(_ entry: [String: Any]) -> [String: Any] {
        entry.merging(["at": 1, "reason": "lost"]) { stated, _ in stated }
    }

    static let roster: [[String: Any]] = [
        ["id": "m-zeta", "kind": "computer", "name": "zeta", "cert_serial": "0a"],
        ["id": F.computer, "kind": "computer", "name": "studio", "cert_serial": "0b"],
        ["id": "m-alpha", "kind": "computer", "name": "alpha", "cert_serial": "0c"],
        ["id": "m-gone", "kind": "computer", "name": "gone", "cert_serial": "0d"],
        ["id": "m-old", "kind": "computer", "name": "old", "cert_serial": "0e"],
        ["id": F.device, "kind": "device", "name": "phone", "cert_serial": "0f"],
    ]

    static func invite(hub: [String] = []) -> MeshInvite {
        MeshInvite(meshID: F.meshId, rootSHA256: String(repeating: "a", count: 64), computer: F.computer, name: "studio",
                   endpoints: [inviteEndpoint], hub: hub, token: "t", expiresAt: 2_000_000_000)
    }

    static func membership(cert: Data = F.deviceCert, policy: Data? = nil, hub: [String] = []) -> MeshMembership {
        let envelope = policy ?? Self.policy(members: roster, revoked: [["id": "m-gone"], ["cert_serial": "0e"]])
        return MeshMembership(
            enrollment: MeshEnrollment(meshID: F.meshId, memberID: F.device, memberCertDER: cert, rootCertDER: F.root,
                                       policyEnvelope: envelope, policy: MeshPolicyRank(adminEpoch: 1, version: 7)),
            invite: invite(hub: hub))
    }
}

private nonisolated final class MemoryMembershipStore: MeshMembershipStore, @unchecked Sendable {
    private let lock = NSLock()
    private var value: MeshMembership?
    init(_ value: MeshMembership? = nil) { self.value = value }
    var stored: MeshMembership? { lock.withLock { value } }
    func load() throws -> MeshMembership? { lock.withLock { value } }
    func save(_ membership: MeshMembership) throws { lock.withLock { value = membership } }
    func clear() throws { lock.withLock { value = nil } }
}

private nonisolated final class EmptyEnrollStore: MeshEnrollStateStore, @unchecked Sendable {
    func load() throws -> MeshEnrollState? { nil }
    func save(_ state: MeshEnrollState) throws {}
    func clear() throws {}
}

/// A machine in memory: each session's pipe and the daemon at its end.
private nonisolated final class Machine: @unchecked Sendable {
    let pipe = MemoryPipe()
    let daemon: MuxDaemon
    init(_ id: String = F.computer, policyVersion: Int = 7,
         answer: @escaping @Sendable (MuxDaemon.Frame, MuxDaemon.Channel) -> Void = { _, _ in }) {
        daemon = .machine(on: pipe, hello: MuxDaemon.hello(machine: id, member: F.device, mesh: F.meshId, policyVersion: policyVersion),
                          answer: answer)
    }

    func session(for id: String = F.computer) async throws -> MeshDeviceSession {
        try await MeshDeviceSession.start(DeviceMux.start(pipe), machine: id, trust: Fixture.membership().trust, route: Fixture.hub)
    }
    var asked: [String] { daemon.requests.compactMap { $0["type"] as? String } }
}

private struct TimedOut: Error {}

@MainActor
private func waitUntil(_ timeout: Double = 5, file: StaticString = #filePath, line: UInt = #line,
                       _ condition: () -> Bool) async throws {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        guard Date() < deadline else {
            XCTFail("timed out waiting", file: file, line: line)
            throw TimedOut()
        }
        try await Task.sleep(nanoseconds: 5_000_000)
    }
}

// MARK: - The membership

final class MeshMembershipTests: XCTestCase {
    func testGivenAPolicyTheComputersShouldBeItsUnrevokedComputersWithTheInvitingOneFirst() {
        let computers = Fixture.membership().computers
        XCTAssertEqual(computers.map(\.id), [F.computer, "m-alpha", "m-zeta"],
                       "devices aren't listed, revoked IDs and serials are dropped, the inviting computer leads")
        XCTAssertEqual(computers.first?.name, "studio")
    }

    func testGivenTheInvitingComputerItsRoutesShouldBeTheInvitesAndTheHubs() {
        let membership = Fixture.membership(hub: ["relay.example.net:7443", Fixture.hub])
        XCTAssertEqual(membership.routes(to: F.computer),
                       MeshComputerRoutes(direct: [Fixture.inviteEndpoint], hub: [Fixture.hub, "relay.example.net:7443"],
                                          preferred: nil),
                       "the policy's hub addresses, then the invite's, without repeats")
        XCTAssertEqual(membership.routes(to: "m-alpha").direct, [], "the device knows no other computer's addresses")
        XCTAssertEqual(membership.routes(to: "m-alpha").hub, [Fixture.hub, "relay.example.net:7443"])
    }

    func testGivenNoHubOtherComputersShouldHaveNoRoute() {
        let membership = Fixture.membership(policy: Fixture.policy(members: Fixture.roster, hubAddresses: []))
        XCTAssertTrue(membership.routes(to: "m-alpha").isEmpty)
        XCTAssertFalse(membership.routes(to: F.computer).isEmpty)
    }

    func testGivenALastRouteItShouldBeDialledFirstAndSurviveStorage() throws {
        var membership = Fixture.membership()
        membership.lastRoutes[F.computer] = Fixture.hub
        let stored = try JSONDecoder().decode(MeshMembership.self, from: JSONEncoder().encode(membership))
        XCTAssertEqual(stored, membership)
        XCTAssertEqual(stored.routes(to: F.computer).preferred, Fixture.hub)
        XCTAssertEqual(stored.enrollment.policy, MeshPolicyRank(adminEpoch: 1, version: 7))
        XCTAssertEqual(stored.trust.memberID, F.device)
    }

    func testGivenTheCertificateTheKeyModeShouldBeRead() {
        XCTAssertEqual(Fixture.membership(cert: F.deviceCert).keyMode, .enclaveIdentity)
        XCTAssertEqual(Fixture.membership(cert: F.b2DeviceCert).keyMode, .enclaveProof)
        XCTAssertEqual(Fixture.membership(cert: F.b2MalformedCert).keyMode, .unreadable)
        XCTAssertEqual(Fixture.membership(cert: Data([1, 2, 3])).keyMode, .unreadable)
        XCTAssertEqual(MeshKeyMode.enclaveIdentity.code, "A")
        XCTAssertEqual(MeshKeyMode.enclaveProof.code, "B2")
    }

    func testGivenTheSettingTheKeyModeBeforeJoiningShouldFollowIt() {
        XCTAssertEqual(MeshKeyMode(provider: .enclaveIdentity), .enclaveIdentity)
        XCTAssertEqual(MeshKeyMode(provider: .enclaveProof), .enclaveProof)
    }

    func testGivenAMembershipItsNameAndFingerprintShouldShow() {
        XCTAssertEqual(Fixture.membership().meshName, "home")
        XCTAssertNil(Fixture.membership(policy: Fixture.policy(members: Fixture.roster, name: nil)).meshName)
        XCTAssertEqual(Fixture.membership().fingerprint, String(F.device.prefix(8)))
    }

    func testGivenPolicyRanksTheNoticeShouldShowOnlyForANewerOne() {
        func rank(_ epoch: Int64, _ version: Int64) -> MeshPolicyRank { MeshPolicyRank(adminEpoch: epoch, version: version) }
        XCTAssertNil(MeshPolicyNotice(ours: rank(1, 7), theirs: rank(1, 7)))
        XCTAssertNil(MeshPolicyNotice(ours: rank(1, 7), theirs: rank(1, 6)))
        XCTAssertNil(MeshPolicyNotice(ours: rank(2, 1), theirs: rank(1, 900)), "a lower admin set is older whatever its version")
        XCTAssertEqual(MeshPolicyNotice(ours: rank(1, 900), theirs: rank(2, 1)), .newer(ours: rank(1, 900), theirs: rank(2, 1)))
        let notice = MeshPolicyNotice(ours: rank(1, 7), theirs: rank(1, 9))
        XCTAssertEqual(notice, .newer(ours: rank(1, 7), theirs: rank(1, 9)))
        XCTAssertTrue(notice?.message.contains("v9") == true && notice?.message.contains("revoked") == true)
    }

    /// A format 2 policy envelope under admin set `epoch` (the invite's computer its admin), listing
    /// this device under its certificate's serial.
    private func signed(version: Int64, revoked: [[String: Any]] = [], meshID: String = F.meshId,
                        epoch: Int64 = 1) throws -> Data {
        let serial = try XCTUnwrap(X509(der: F.deviceCert)).serialHex
        let roster = Fixture.roster.filter { $0["id"] as? String != F.device }.map { entry -> [String: Any] in
            var entry = entry
            if entry["id"] as? String == F.computer { entry["admin"] = true }
            return entry
        } + [["id": F.device, "kind": "device", "name": "phone", "cert_serial": serial]]
        let policy: [String: Any] = ["mesh_id": meshID, "version": version, "admin_epoch": epoch, "members": roster,
                                     "revoked": revoked.map(Fixture.removal)]
        return try F.envelope(policy: policy, epoch: epoch)
    }

    func testGivenANewerSignedPolicyTheDeviceShouldHoldItOnlyWhenC19Passes() throws {
        let now = try XCTUnwrap(X509(der: F.deviceCert)).notBefore
        let revoked: [[String: Any]] = [["id": "m-gone"], ["cert_serial": "0e"]]
        let held = Fixture.membership(policy: try signed(version: 7, revoked: revoked))

        let next = try held.adopting(policy: try signed(version: 8, revoked: revoked + [["id": "m-zeta"]]), now: now).get()
        XCTAssertEqual(next.policy, MeshPolicyRank(adminEpoch: 1, version: 8))
        XCTAssertFalse(next.computers.contains { $0.id == "m-zeta" }, "the newer policy's revocation applies")

        func refusal(_ envelope: Data) -> MeshCertificateFailure? {
            if case let .failure(failure) = held.adopting(policy: envelope, now: now) { return failure }
            return nil
        }
        XCTAssertEqual(refusal(try signed(version: 7, revoked: revoked)), .policy("it isn't newer than the policy this device holds"))
        XCTAssertEqual(refusal(try signed(version: 8, revoked: [["id": "m-gone"]])), .policy("it drops a revocation"))
        XCTAssertNotNil(refusal(try signed(version: 8, revoked: revoked, meshID: F.otherMeshId)), "another mesh's policy")
        var forged = try XCTUnwrap(JSONSerialization.jsonObject(with: try signed(version: 8, revoked: revoked)) as? [String: Any])
        forged["sig"] = (try signed(version: 9, revoked: revoked)).base64EncodedString()
        XCTAssertNotNil(refusal(try JSONSerialization.data(withJSONObject: forged)), "a signature over other bytes")
        XCTAssertEqual(refusal(try signed(version: 7 + MeshPolicyRank.maxVersionStep + 1, revoked: revoked)),
                       .policy("its version jumps too far"))
    }

    /// MESH-ISSUE.23 and delta review N1, as `pu_core` applies them: a newer admin set is held even
    /// when it starts at version 1, below the held version, and lacks a revocation held here, which
    /// stays in force; it starts at most at the step; a lower admin set is a rollback whatever its
    /// version; and within the new set a signed revocation still can't be dropped.
    func testGivenANewAdminSetTheDeviceShouldHoldItAndCarryTheRevocationsItLacks() throws {
        let now = try XCTUnwrap(X509(der: F.deviceCert)).notBefore
        let revoked: [[String: Any]] = [["id": "m-gone"], ["cert_serial": "0e"]]
        let held = Fixture.membership(policy: try signed(version: 50, revoked: revoked))

        let next = try held.adopting(policy: try signed(version: 1, revoked: [["id": "m-zeta"]], epoch: 2), now: now).get()
        XCTAssertEqual(next.policy, MeshPolicyRank(adminEpoch: 2, version: 1))
        XCTAssertEqual(next.carried.count, 2, "both revocations the new set lacks are carried")
        let listed = Set(next.computers.map(\.id))
        XCTAssertFalse(listed.contains("m-gone") || listed.contains("m-old") || listed.contains("m-zeta"))
        XCTAssertTrue(next.trust.revokedMembers.contains("m-gone") && next.trust.revokedSerials.contains("0e"))

        func refusal(_ from: MeshMembership, _ envelope: Data) -> MeshCertificateFailure? {
            if case let .failure(failure) = from.adopting(policy: envelope, now: now) { return failure }
            return nil
        }
        XCTAssertEqual(refusal(held, try signed(version: MeshPolicyRank.maxVersionStep + 1, epoch: 2)),
                       .policy("a new admin set starts at version 1"))
        XCTAssertEqual(refusal(next, try signed(version: 900, revoked: revoked)),
                       .policy("it isn't newer than the policy this device holds"))
        XCTAssertEqual(refusal(next, try signed(version: 2, epoch: 2)), .policy("it drops a revocation"))

        // A policy of the new set that lists a carried revocation stops carrying it.
        let listing = try next.adopting(policy: try signed(version: 2, revoked: [["id": "m-zeta"], ["id": "m-gone"]], epoch: 2),
                                        now: now).get()
        XCTAssertEqual(listing.carried.count, 1)
        XCTAssertTrue(listing.trust.revokedSerials.contains("0e"))
    }

    /// An admin another admin made, as `pu_core` applies it: it signs policies until it is stopped, and
    /// no later policy brings it back by leaving that out.
    func testGivenAnAddedAdminTheDeviceShouldHoldItsPoliciesOnlyUntilItIsStopped() throws {
        let now = try XCTUnwrap(X509(der: F.deviceCert)).notBefore
        let serial = try XCTUnwrap(X509(der: F.deviceCert)).serialHex
        let founder = try P256.Signing.PrivateKey(rawRepresentation: F.computerKey), added = P256.Signing.PrivateKey()
        let addedID = MeshMemberID.derive(.computer, spki: added.publicKey.derRepresentation)
        let set: [String: Any] = ["mesh_id": F.meshId, "epoch": 1,
                                  "admins": [["id": F.computer, "spki": founder.publicKey.derRepresentation.base64EncodedString()]]]
        func signed(_ type: String, _ fields: [String: Any]) throws -> String {
            var body = fields
            body["type"] = type
            body["mesh_id"] = F.meshId
            body["set"] = MeshCertificates.hexSHA256(try MeshJSON.canonical(set))
            return try founder.signature(for: MeshJSON.canonical(body)).derRepresentation.base64EncodedString()
        }
        var addition: [String: Any] = ["admin": ["id": addedID, "spki": added.publicKey.derRepresentation.base64EncodedString()],
                                       "by": F.computer, "nonce": String(repeating: "5a", count: 16)]
        var body = addition
        body["type"] = "pu-admin-add/1"
        body["mesh_id"] = F.meshId
        body["set"] = MeshCertificates.hexSHA256(try MeshJSON.canonical(set))
        addition["sig"] = try signed("pu-admin-add/1", addition)
        let hash = MeshCertificates.hexSHA256(try MeshJSON.canonical(body))
        let withdrawal: [String: Any] = ["addition": addition, "by": F.computer,
                                         "sig": try signed("pu-admin-withdraw/1", ["addition": hash, "by": F.computer])]
        func policy(_ version: Int64, added isAdmin: Bool, stopped: Bool = false, by signer: String = F.computer) throws -> Data {
            var policy: [String: Any] = ["mesh_id": F.meshId, "version": version, "admin_epoch": 1, "revoked": [[String: Any]](),
                                         "members": [
                                             ["id": F.computer, "kind": "computer", "name": "studio", "cert_serial": "0b", "admin": true],
                                             ["id": addedID, "kind": "computer", "name": "den", "cert_serial": "0a", "admin": isAdmin],
                                             ["id": F.device, "kind": "device", "name": "phone", "cert_serial": serial],
                                         ] as [[String: Any]]]
            if isAdmin { policy["admins_added"] = [addition] }
            if stopped { policy["admins_withdrawn"] = [withdrawal] }
            return try F.envelope(policy: policy, signerKey: signer == addedID ? added.rawRepresentation : F.computerKey,
                                  signer: signer)
        }

        let held = try Fixture.membership(policy: policy(7, added: false))
            .adopting(policy: policy(8, added: true), now: now).get()
            .adopting(policy: policy(9, added: true, by: addedID), now: now).get()
        XCTAssertEqual(held.policy.version, 9, "the added admin's own policy")
        let studio = MeshAdmin(memberId: F.computer, founding: true)
        XCTAssertEqual(held.admins, [studio, MeshAdmin(memberId: addedID, addedBy: F.computer)])
        XCTAssertEqual(Fixture.membership().admins, [], "a policy without its admin set names none")

        let stopped = try held.adopting(policy: policy(10, added: false, stopped: true), now: now).get()
        XCTAssertThrowsError(try stopped.adopting(policy: policy(11, added: true, by: addedID), now: now).get(), "its own policy")
        XCTAssertNoThrow(try stopped.adopting(policy: policy(11, added: false, stopped: true), now: now).get())
        XCTAssertEqual(stopped.admins, [studio])

        // A founding admin that hasn't heard signs on; what this device knows stays in force beside it.
        for listed in [false, true] {
            let unaware = try stopped.adopting(policy: policy(11, added: listed), now: now).get()
            XCTAssertThrowsError(try unaware.adopting(policy: policy(12, added: true, by: addedID), now: now).get(),
                                 "listed again: \(listed)")
            XCTAssertEqual(unaware.admins, [studio], "whatever the policy marks: \(listed)")
        }
    }

    @MainActor func testGivenPresenceTheDeviceShouldDialOnlyRuleCheckedReportedAddresses() {
        let model = MeshMembershipModel(store: MemoryMembershipStore(Fixture.membership()), enrollStore: EmptyEnrollStore())
        model.learnPresence([
            MeshPresenceEntry(memberID: "m-alpha", addresses: ["10.0.0.7:7443", "8.8.8.8:7443"]),
            MeshPresenceEntry(memberID: "m-zeta", addresses: ["203.0.113.5:7443"]),
        ])
        XCTAssertEqual(model.presence, ["m-alpha": ["10.0.0.7:7443"]], "public addresses are never dialled")
        let routes = model.membership?.routes(to: "m-alpha", learned: model.presence["m-alpha"] ?? [])
        XCTAssertEqual(routes?.direct, ["10.0.0.7:7443"])
        XCTAssertEqual(model.membership?.routes(to: F.computer, learned: [Fixture.inviteEndpoint]).direct, [Fixture.inviteEndpoint])
        model.leave()
        XCTAssertEqual(model.presence, [:])
    }
}

// MARK: - The session's lifecycle

/// Counts the waits between tries, letting `passes` of them go by at once and holding the rest.
private nonisolated final class Waits: @unchecked Sendable {
    private let lock = NSLock()
    private var passes: Int
    private var all: [Double] = []
    init(passes: Int = 0) { self.passes = passes }
    var asked: [Double] { lock.withLock { all } }
    @Sendable func wait(_ seconds: Double) async throws {
        let pass = lock.withLock { () -> Bool in
            all.append(seconds)
            defer { passes = max(passes - 1, 0) }
            return passes > 0
        }
        if !pass { try await Task.sleep(for: .seconds(600)) }
    }
}

private nonisolated struct StoppedClock: MeshEnrollClock {
    let time: Int64
    func now() -> Int64 { time }
    func sleep(seconds: Double) async throws {}
}

private nonisolated struct NoKeys: MeshDeviceKeyStore {
    struct Asked: Error {}
    func freshKeys(_ provider: MeshKeyProvider) throws -> MeshDeviceKeys { throw Asked() }
    func credentials(certificateDER: Data) throws -> MeshDeviceCredentials { throw Asked() }
    func storeCertificate(_ der: Data) throws {}
    func remove() {}
}

@MainActor
final class MeshDeviceConnectionTests: XCTestCase {
    private var machines: [Machine] = []
    private var dials = 0

    private func model(_ membership: MeshMembership? = Fixture.membership()) -> MeshMembershipModel {
        MeshMembershipModel(store: MemoryMembershipStore(membership), enrollStore: EmptyEnrollStore(),
                            keychain: MeshDeviceKeychain(enclaveTag: "test.mesh.enclave", tlsTag: "test.mesh.tls",
                                                         certificateLabel: "test.mesh.device"))
    }

    private func connection(
        _ membership: MeshMembershipModel, policyVersion: Int = 7, waits: Waits = Waits(), failure: Error? = nil,
        answer: @escaping @Sendable (MuxDaemon.Frame, MuxDaemon.Channel) -> Void = { _, _ in }
    ) -> MeshDeviceConnection {
        let connection = MeshDeviceConnection(membership: membership)
        connection.sleep = waits.wait
        connection.dial = { [unowned self] _ in
            dials += 1
            if let failure { throw failure }
            let machine = Machine(policyVersion: policyVersion, answer: answer)
            machines.append(machine)
            return try await machine.session()
        }
        addTeardownBlock { @MainActor in connection.close() }
        return connection
    }

    private let computer = MeshComputer(id: F.computer, name: "studio")

    func testGivenAMachineItsSessionShouldOpenAndBeHandedOnWithItsGrants() async throws {
        let connection = connection(model(), policyVersion: 9)
        var opened: [String] = [], grants: [DeviceGrants] = []
        connection.onOpen = { session, host in opened.append("\(host) \(session.hello.machine)") }
        connection.onGrants = { grants.append($0) }
        connection.open(computer)
        XCTAssertEqual(connection.status, .connecting)
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(opened, ["mesh:\(F.meshId) \(F.computer)"], "a mesh's machines all share one host")
        XCTAssertEqual(connection.route, Fixture.hub)
        XCTAssertEqual(connection.policyNotice, .newer(ours: MeshPolicyRank(adminEpoch: 1, version: 7), theirs: MeshPolicyRank(adminEpoch: 1, version: 9)), "the deferred policy nit is surfaced")
        XCTAssertTrue(connection.isOpen)

        try await waitUntil { grants.count == 1 }
        XCTAssertEqual(grants[0].permission, .control)
        var view = MuxDaemon.control
        view["terminals"] = "view"
        view["machine_terminals"] = "view"
        let followed = try XCTUnwrap(machines[0].daemon.channels("device_grants").first)
        followed.reply(view)
        try await waitUntil { grants.count == 2 }
        XCTAssertEqual(grants[1].permission, .view, "a change arrives without asking")
    }

    func testGivenPresenceTheMachinesAddressesShouldBeLearnt() async throws {
        let membership = model()
        let connection = connection(membership) { request, channel in
            guard request["type"] as? String == "mesh_presence" else { return }
            channel.reply(["type": "mesh_presence_result", "members": [["member_id": "m-alpha", "addresses": ["10.0.0.7:7443"], "online": true]]])
        }
        connection.open(computer)
        try await waitUntil { membership.presence == ["m-alpha": ["10.0.0.7:7443"]] }
    }

    func testGivenANewerPolicyThatFailsItsCheckTheNoticeShouldSaySo() async throws {
        let membership = model()
        let connection = connection(membership, policyVersion: 9) { request, channel in
            guard request["type"] as? String == "mesh_policy_get" else { return }
            channel.reply(["type": "mesh_policy", "envelope": ["format": 2, "alg": "ES256", "policy": [String: Any](), "sig": "x"] as [String: Any]])
        }
        connection.open(computer)
        try await waitUntil { if case .refused = connection.policyNotice { true } else { false } }
        XCTAssertEqual(membership.membership?.policy, MeshPolicyRank(adminEpoch: 1, version: 7), "the held policy stays")
    }

    func testGivenADialFailureItShouldSayWhyAndTryAgainLater() async throws {
        let waits = Waits(passes: 2)
        let connection = connection(model(), waits: waits, failure: MeshDeviceDialer.Failure.refused(code: "PEER_BUSY", message: ""))
        connection.open(computer)
        try await waitUntil { waits.asked.count == 3 }
        XCTAssertEqual(dials, 3)
        XCTAssertEqual(connection.status, .failed("That machine is busy."))
        for (wait, delay) in zip(waits.asked, MeshDeviceConnection.reconnectDelays) {
            XCTAssertTrue((delay / 2...delay).contains(wait), "\(wait) for \(delay)")
        }
        connection.retry()
        try await waitUntil { dials == 4 }
    }

    func testGivenAFailureTryingCannotHelpNothingShouldDialAgain() async throws {
        let waits = Waits(passes: 5)
        let connection = connection(model(), waits: waits, failure: MeshDeviceDialer.Failure.refused(code: "PROTOCOL_MISMATCH", message: ""))
        connection.open(computer)
        try await waitUntil { connection.status != .connecting }
        guard case let .failed(message) = connection.status else { return XCTFail("\(connection.status)") }
        XCTAssertTrue(message.contains("Update PurePoint"))
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(dials, 1)
        XCTAssertEqual(waits.asked, [])
    }

    /// A machine says why it refuses a device (C2.2), so a hang-up alone never means removed.
    func testGivenAMachineThatKeepsHangingUpTheDeviceShouldKeepTrying() async throws {
        let waits = Waits(passes: 8)
        let connection = connection(model(), waits: waits, failure: MeshDeviceDialer.Failure.closed)
        connection.open(computer)
        try await waitUntil { waits.asked.count == 9 }
        XCTAssertEqual(dials, 9)
        XCTAssertEqual(connection.status, .failed(MeshSessionEnd.closed.message))
    }

    /// A device removed while it was away is told so when it dials.
    func testGivenARemovedDeviceDialingItShouldSaySoAndNotDialAgain() async throws {
        let waits = Waits(passes: 5)
        let connection = connection(model(), waits: waits, failure: MeshDeviceDialer.Failure.refused(code: "REVOKED", message: ""))
        connection.open(computer)
        let removed = MeshDeviceConnection.Status.failed(MeshSessionEnd.removed.message)
        try await waitUntil { connection.status == removed }
        XCTAssertTrue(MeshSessionEnd.removed.message.contains("Leave mesh"))
        XCTAssertTrue(MeshSessionEnd.removed.message.contains("Add a phone or tablet"))
        connection.setForeground(false)
        connection.setForeground(true)
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(dials, 1, "coming back to the app doesn't dial again")
        XCTAssertEqual(waits.asked, [])
        XCTAssertEqual(connection.status, removed)
        connection.retry()
        try await waitUntil { dials == 2 }
    }

    func testGivenTheDeviceWasRemovedTheForegroundShouldKeepSayingSoAndNotDial() async throws {
        let connection = connection(model(), waits: Waits(passes: 5))
        var followed = false
        connection.onGrants = { _ in followed = true }
        connection.open(computer)
        try await waitUntil { followed }
        machines[0].daemon.end(code: "REVOKED", over: machines[0].pipe)
        let removed = MeshDeviceConnection.Status.failed(MeshSessionEnd.removed.message)
        try await waitUntil { connection.status == removed }
        connection.setForeground(false)
        connection.setForeground(true)
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(connection.status, removed)
        XCTAssertEqual(dials, 1)
    }

    /// A machine that was asleep when the device was approved answers its hello with PEER_IDENTITY.
    func testGivenAMachineThatDoesNotKnowTheDeviceYetItShouldSaySoAndWaitForTryAgain() async throws {
        let waits = Waits(passes: 5)
        let connection = connection(model(), waits: waits, failure: MeshDeviceDialer.Failure.refused(code: "PEER_IDENTITY", message: "not in this machine's roster"))
        connection.open(computer)
        let unknown = MeshDeviceConnection.Status.failed(MeshSessionEnd.unknownDevice.message)
        try await waitUntil { connection.status == unknown }
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(dials, 1)
        XCTAssertEqual(waits.asked, [], "it doesn't try again by itself")
        XCTAssertFalse(MeshSessionEnd.unknownDevice.message.contains("Leave mesh"), "its membership is good")
        XCTAssertFalse(MeshSessionEnd.unknownDevice.message.contains("removed"))
        connection.dial = { [unowned self] _ in
            dials += 1
            let machine = Machine()
            machines.append(machine)
            return try await machine.session()
        }
        connection.retry()
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(dials, 2, "Try again works once the machine has the policy")
    }

    func testGivenThisDevicesCertificateExpiredItShouldSaySoAndNotDial() async throws {
        let cert = F.expiredComputer
        let end = try XCTUnwrap(X509(der: cert)).notAfter
        func model(at now: Int64) -> MeshMembershipModel {
            MeshMembershipModel(store: MemoryMembershipStore(Fixture.membership(cert: cert)), enrollStore: EmptyEnrollStore(),
                                keychain: NoKeys(), clock: StoppedClock(time: now))
        }
        for (now, expired) in [(end - 1, false), (end, true)] {
            do {
                _ = try await model(at: now).open(computer)
                XCTFail("nothing answers here")
            } catch {
                let refused = error as? MeshDeviceDialer.Failure == .refused(code: "CERT_EXPIRED", message: "")
                XCTAssertEqual(refused, expired, "\(error)")
                XCTAssertEqual(error is NoKeys.Asked, !expired, "its keys are read only for a dial")
            }
        }
        let connection = MeshDeviceConnection(membership: model(at: end)), waits = Waits(passes: 5)
        connection.sleep = waits.wait
        connection.open(computer)
        try await waitUntil { connection.status != .connecting }
        XCTAssertEqual(connection.status, .failed(MeshSessionEnd(code: "CERT_EXPIRED", message: "").message))
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(waits.asked, [], "it doesn't try again")
    }

    func testGivenADroppedSessionItShouldReopenByItself() async throws {
        let connection = connection(model(), waits: Waits(passes: 1))
        var ended: [String] = [], opened = 0
        connection.onEnd = { ended.append($0) }
        connection.onOpen = { _, _ in opened += 1 }
        connection.open(computer)
        try await waitUntil { connection.status == .connected }
        machines[0].pipe.finish()
        try await waitUntil { opened == 2 }
        XCTAssertEqual(ended, ["mesh:\(F.meshId)"])
        XCTAssertEqual(connection.computer, computer, "the machine stays chosen")
        XCTAssertEqual(connection.status, .connected)
        XCTAssertEqual(dials, 2)
    }

    /// The daemon says why on every open request before it hangs up.
    func testGivenTheDaemonEndsTheSessionItsReasonShouldShowAndDecideTheRetry() async throws {
        for (code, message, tries) in [("REVOKED", "removed from the mesh", 0), ("PEER_IDENTITY", "doesn't know this device yet", 0), ("CERT_EXPIRED", "has expired", 0), ("SHUTDOWN", "restarting", 1)] {
            let waits = Waits()
            let connection = connection(model(), waits: waits)
            var followed = false
            connection.onGrants = { _ in followed = true }
            connection.open(computer)
            try await waitUntil { followed }
            let machine = try XCTUnwrap(machines.last)
            machine.daemon.end(code: code, over: machine.pipe)
            try await waitUntil { connection.status != .connected }
            guard case let .failed(said) = connection.status else { return XCTFail("\(connection.status)") }
            XCTAssertTrue(said.contains(message), "\(code): \(said)")
            try await Task.sleep(for: .milliseconds(20))
            XCTAssertEqual(waits.asked.count, tries, code)
            XCTAssertNil(connection.route)
        }
    }

    func testGivenTheBackgroundTheSessionShouldEndAndReopenInTheForeground() async throws {
        let connection = connection(model())
        var ended = 0
        connection.onEnd = { _ in ended += 1 }
        connection.open(computer)
        try await waitUntil { connection.status == .connected }
        connection.setForeground(false)
        XCTAssertEqual(ended, 1)
        XCTAssertEqual(connection.status, .idle)
        XCTAssertTrue(machines[0].pipe.cancelled)
        connection.retry()
        XCTAssertEqual(dials, 1, "nothing opens in the background")
        connection.setForeground(true)
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(dials, 2)
    }

    func testGivenACloseDuringTheDialTheLateSessionShouldBeDropped() async throws {
        let connection = MeshDeviceConnection(membership: model())
        let machine = Machine()
        let gate = AsyncStream<Void>.makeStream()
        connection.dial = { _ in
            let session = try await machine.session()
            // Not cancelled with the dial, as a session that opened at the same moment isn't.
            await Task { for await _ in gate.stream { break } }.value
            return session
        }
        var opened = 0
        connection.onOpen = { _, _ in opened += 1 }
        connection.open(computer)
        try await waitUntil { !machine.asked.isEmpty }
        connection.close()
        gate.continuation.yield()
        try await waitUntil { machine.pipe.cancelled }
        XCTAssertEqual(opened, 0)
        XCTAssertEqual(connection.status, .idle)
        XCTAssertNil(connection.computer)
    }

    func testGivenLeavingTheMeshTheSessionShouldClose() async throws {
        let membership = model()
        let connection = connection(membership)
        var ended = 0
        connection.onEnd = { _ in ended += 1 }
        connection.open(computer)
        try await waitUntil { connection.status == .connected }
        membership.leave()
        try await waitUntil { connection.computer == nil }
        XCTAssertEqual(ended, 1)
        XCTAssertNil(membership.membership)
    }

    func testGivenARenameTheOpenComputerShouldBeFollowedByIDNotClosed() {
        var roster = Fixture.roster
        roster[1]["name"] = "studio-2"
        let renamed = Fixture.membership(policy: Fixture.policy(members: roster))
        XCTAssertEqual(MeshDeviceConnection.follow(computer, in: renamed), MeshComputer(id: F.computer, name: "studio-2"),
                       "a policy rename keeps the session and shows the new name")
        let removed = Fixture.membership(policy: Fixture.policy(members: roster.filter { $0["id"] as? String != F.computer }))
        XCTAssertNil(MeshDeviceConnection.follow(computer, in: removed), "a computer that left the roster closes its session")
        XCTAssertNil(MeshDeviceConnection.follow(computer, in: nil), "leaving the mesh closes it")
    }

    func testGivenNoMembershipNothingShouldDial() {
        let connection = connection(model(nil))
        connection.open(computer)
        XCTAssertEqual(dials, 0)
    }
}

// MARK: - The membership model

@MainActor
final class MeshMembershipModelTests: XCTestCase {
    func testGivenAStoredMembershipItShouldLoadAndLeavingShouldForgetIt() throws {
        let stored = Fixture.membership()
        let store = MemoryMembershipStore(stored)
        let model = MeshMembershipModel(store: store, enrollStore: EmptyEnrollStore(),
                                        keychain: MeshDeviceKeychain(enclaveTag: "test.mesh.enclave", tlsTag: "test.mesh.tls",
                                                                     certificateLabel: "test.mesh.device"))
        XCTAssertEqual(model.membership, stored)
        XCTAssertEqual(model.keyMode, .enclaveIdentity, "a member shows its certificate's mode")
        model.join(invite: Fixture.invite(), name: "phone")
        XCTAssertFalse(model.isJoining, "a member can't join another mesh without leaving")
        model.leave()
        XCTAssertNil(model.membership)
        XCTAssertNil(store.stored)
    }

    func testGivenNoSavedJoinResumingShouldDoNothing() {
        let model = MeshMembershipModel(store: MemoryMembershipStore(), enrollStore: EmptyEnrollStore())
        model.resumePendingJoin()
        XCTAssertFalse(model.isJoining)
        XCTAssertEqual(model.phase, .idle)
    }

    func testGivenNoMembershipTheKeyModeShouldFollowTheSetting() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "mesh-membership-\(UUID().uuidString)"))
        let model = MeshMembershipModel(store: MemoryMembershipStore(), enrollStore: EmptyEnrollStore(), defaults: defaults)
        XCTAssertEqual(model.keyMode, .enclaveIdentity)
        MeshKeyProvider.set(.enclaveProof, defaults)
        XCTAssertEqual(model.keyMode, .enclaveProof)
    }
}

// MARK: - Joining: the approval and Stop waiting (#597 review finding 2)

/// The fixture device's keys in memory, standing in for the keychain.
private nonisolated final class MemoryKeyStore: MeshDeviceKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private let key: any MeshDeviceKey
    private var state = (certificate: Data?.none, removed: 0)
    init(key: any MeshDeviceKey) { self.key = key }
    var certificate: Data? { lock.withLock { state.certificate } }
    var removed: Int { lock.withLock { state.removed } }
    func freshKeys(_ provider: MeshKeyProvider) throws -> MeshDeviceKeys {
        MeshDeviceKeys(provider: .enclaveIdentity, tlsKey: key, enclaveKey: key)
    }
    func credentials(certificateDER: Data) throws -> MeshDeviceCredentials { throw MeshDeviceKeychain.Failure.noIdentity }
    func storeCertificate(_ der: Data) throws { lock.withLock { state.certificate = der } }
    func remove() { lock.withLock { state = (nil, state.removed + 1) } }
}

/// One `pu-enroll/1` session that answers the join with an approval, then holds the device's
/// `join_received` until released: the moment after the approval is stored and before the join
/// ends, when the screen still offers Stop waiting.
private nonisolated final class ApprovingTransport: MeshEnrollTransport, MeshEnrollStream, @unchecked Sendable {
    private let lock = NSLock()
    private var lines: [String]
    private var closed = false
    private var waiting: [CheckedContinuation<Data?, Error>] = []
    private let release = AsyncStream<Void>.makeStream()
    private(set) var acknowledging = false

    init(reply: String?) { lines = reply.map { [$0] } ?? [] }

    func open(invite: MeshInvite, now: Int64, redialHint: String?, preferredRoute: String?) async throws -> any MeshEnrollStream { self }

    func send(_ data: Data) async throws {
        guard String(decoding: data, as: UTF8.self).contains("join_received") else { return }
        lock.withLock { acknowledging = true }
        for await _ in release.stream { break }
    }

    func receiveLine() async throws -> Data? {
        if let line = lock.withLock({ lines.isEmpty ? nil : lines.removeFirst() }) { return Data(line.utf8) }
        return try await withCheckedThrowingContinuation { continuation in
            let done = lock.withLock { () -> Bool in
                if closed { return true }
                waiting.append(continuation)
                return false
            }
            if done { continuation.resume(returning: nil) }
        }
    }

    func close() {
        let pending = lock.withLock { () -> [CheckedContinuation<Data?, Error>] in
            closed = true
            defer { waiting = [] }
            return waiting
        }
        pending.forEach { $0.resume(returning: nil) }
    }

    func finishAcknowledging() { release.continuation.finish() }
}

/// The fixture's time; a keep-alive wait lasts until cancelled.
private nonisolated struct FixedClock: MeshEnrollClock {
    func now() -> Int64 { MeshEnrollTestKit.now }
    func sleep(seconds: Double) async throws {
        if seconds >= 60 { try await Task.sleep(nanoseconds: 600_000_000_000) }
    }
}

@MainActor
final class MeshMembershipJoinTests: XCTestCase {
    private func model(_ transport: ApprovingTransport, store: MemoryMembershipStore, keys: MemoryKeyStore) -> MeshMembershipModel {
        MeshMembershipModel(store: store, enrollStore: MemoryEnrollStore(), keychain: keys, transport: transport, clock: FixedClock())
    }

    func testGivenAnApprovalTheJoinShouldStoreTheMembershipAndKeepTheKeys() async throws {
        let transport = ApprovingTransport(reply: try MeshEnrollTestKit.approvalLine())
        let store = MemoryMembershipStore(), keys = MemoryKeyStore(key: try MeshEnrollTestKit.softwareDeviceKey())
        let model = model(transport, store: store, keys: keys)
        model.join(invite: MeshEnrollTestKit.meshInvite(), name: "iphone")
        try await waitUntil { transport.acknowledging }
        transport.finishAcknowledging()
        try await waitUntil { model.phase == .approved }
        XCTAssertEqual(model.membership?.memberID, F.device)
        XCTAssertEqual(store.stored, model.membership)
        XCTAssertEqual(keys.certificate, F.deviceCert)
        XCTAssertEqual(keys.removed, 0, "an approved join removes no keys")
    }

    #if os(iOS)
    func testGivenAnApprovalTheDeviceShouldConnectByItself() async throws {
        let transport = ApprovingTransport(reply: try MeshEnrollTestKit.approvalLine())
        let model = model(transport, store: MemoryMembershipStore(), keys: MemoryKeyStore(key: try MeshEnrollTestKit.softwareDeviceKey()))
        let suite = "test.mesh.join.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        let mesh = DeviceMesh(membership: model, agentControl: AgentControlModel(defaults: defaults), defaults: defaults)
        addTeardownBlock { @MainActor in mesh.connection.close() }
        var dialled: [String] = []
        mesh.connection.dial = { dialled.append($0.id); throw MeshDeviceDialer.Failure.notInMesh }
        mesh.start()
        XCTAssertNil(mesh.connection.computer)
        model.join(invite: MeshEnrollTestKit.meshInvite(), name: "iphone")
        try await waitUntil { transport.acknowledging }
        transport.finishAcknowledging()
        try await waitUntil { !dialled.isEmpty }
        XCTAssertEqual(dialled.first, model.membership?.computers.first?.id)
        XCTAssertEqual(mesh.agentControl.machines.map(\.id).sorted(), model.membership?.computers.map(\.id).sorted())
    }
    #endif

    func testGivenStopWaitingAfterTheApprovalIsStoredTheMembershipShouldKeepItsKeys() async throws {
        let transport = ApprovingTransport(reply: try MeshEnrollTestKit.approvalLine())
        let store = MemoryMembershipStore(), keys = MemoryKeyStore(key: try MeshEnrollTestKit.softwareDeviceKey())
        let model = model(transport, store: store, keys: keys)
        model.join(invite: MeshEnrollTestKit.meshInvite(), name: "iphone")
        // Stored, and the join_received still on its way: the screen still offers Stop waiting.
        try await waitUntil { transport.acknowledging }
        XCTAssertTrue(model.isJoining)
        let removedBefore = keys.removed
        model.cancelJoin()
        XCTAssertEqual(keys.removed, removedBefore, "the approved device's keys stay")
        XCTAssertEqual(keys.certificate, F.deviceCert)
        XCTAssertNotNil(store.stored)
        XCTAssertEqual(model.membership, store.stored, "the device is the member it was approved as")
        XCTAssertEqual(model.phase, .approved)
        XCTAssertFalse(model.isJoining)
        transport.finishAcknowledging()
    }

    func testGivenStopWaitingBeforeAnyApprovalTheKeysShouldGo() async throws {
        let transport = ApprovingTransport(reply: nil)
        let store = MemoryMembershipStore(), keys = MemoryKeyStore(key: try MeshEnrollTestKit.softwareDeviceKey())
        let model = model(transport, store: store, keys: keys)
        model.join(invite: MeshEnrollTestKit.meshInvite(), name: "iphone")
        XCTAssertTrue(model.isJoining)
        let removedBefore = keys.removed
        model.cancelJoin()
        XCTAssertEqual(keys.removed, removedBefore + 1)
        XCTAssertNil(model.membership)
        XCTAssertNil(store.stored)
        XCTAssertEqual(model.phase, .idle)
    }

    func testGivenAStopWaitingFirstALateApprovalShouldNotBeStored() async throws {
        let gate = MeshJoinCommit()
        XCTAssertFalse(gate.cancel(), "nothing committed yet")
        XCTAssertThrowsError(try gate.commit { XCTFail("a cancelled join stores nothing") })
        let committed = MeshJoinCommit()
        try committed.commit {}
        XCTAssertTrue(committed.cancel(), "a committed join stays committed")
    }
}

/// The enrolment state in memory.
private nonisolated final class MemoryEnrollStore: MeshEnrollStateStore, @unchecked Sendable {
    private let lock = NSLock()
    private var value: MeshEnrollState?
    func load() throws -> MeshEnrollState? { lock.withLock { value } }
    func save(_ state: MeshEnrollState) throws { lock.withLock { value = state } }
    func clear() throws { lock.withLock { value = nil } }
}

#if os(iOS)
// MARK: - The device's mesh (apps/shared/AgentControl, the iPhone and iPad targets)

@MainActor
final class DeviceMeshTests: XCTestCase {
    /// A daemon with no projects: what the device asks of any machine, itself or through it.
    private nonisolated static func answer(_ request: MuxDaemon.Frame, _ channel: MuxDaemon.Channel) {
        let request = request["request"] as? MuxDaemon.Frame ?? request
        switch request["type"] as? String {
        case "health": channel.reply(["type": "health_report", "pid": 1, "uptime_seconds": 2, "protocol_version": DaemonProtocol.version, "agent_count": 0])
        case "device_grants": channel.reply(MuxDaemon.control)
        case "inventory": channel.reply(["type": "inventory", "complete": true, "projects": [Any](), "agents": [Any](), "worktrees": [Any]()])
        default: channel.reply(["type": "error", "code": "PARSE_ERROR", "message": "Unsupported"])
        }
    }

    private func mesh() throws -> DeviceMesh {
        let suite = "test.mesh.agents.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults().removePersistentDomain(forName: suite) }
        let membership = MeshMembershipModel(
            store: MemoryMembershipStore(Fixture.membership()), enrollStore: EmptyEnrollStore(),
            keychain: MeshDeviceKeychain(enclaveTag: "test.mesh.enclave", tlsTag: "test.mesh.tls", certificateLabel: "test.mesh.device"))
        let mesh = DeviceMesh(membership: membership, agentControl: AgentControlModel(defaults: defaults), defaults: defaults)
        addTeardownBlock { @MainActor in mesh.connection.close() }
        return mesh
    }

    func testGivenASessionEveryMachineShouldBeReadThroughIt() async throws {
        let mesh = try mesh()
        let machine = Machine(answer: Self.answer)
        mesh.connection.dial = { _ in try await machine.session() }
        mesh.connection.open(MeshComputer(id: F.computer, name: "studio"))
        try await waitUntil { mesh.agentControl.machines.filter(\.online).count == 3 && !mesh.agentControl.loading }
        XCTAssertEqual(mesh.agentControl.machines.map(\.id), ["m-alpha", F.computer, "m-zeta"])
        XCTAssertEqual(mesh.agentControl.machines.map(\.name), ["alpha", "studio", "zeta"])
        XCTAssertTrue(mesh.agentControl.machines.allSatisfy(\.online))
        XCTAssertEqual(mesh.agentControl.hostIdentity, "mesh:\(F.meshId)")
        XCTAssertEqual(mesh.session?.host, "mesh:\(F.meshId)")
        let through = Set(machine.daemon.requests.filter { $0["type"] as? String == "mesh_peer_call" }.compactMap { $0["member"] as? String })
        XCTAssertEqual(through, ["m-alpha", "m-zeta"], "its own daemon is asked directly, the others through it")
    }

    func testGivenASwitchToAnotherMachineTheFirstSessionsFailureShouldNotShowUnderTheSecond() async throws {
        let mesh = try mesh()
        // The first machine never answers for its agents.
        let first = Machine(), second = Machine("m-alpha", answer: Self.answer)
        mesh.connection.dial = { computer in
            computer.id == "m-alpha" ? try await second.session(for: "m-alpha") : try await first.session()
        }
        mesh.connection.open(MeshComputer(id: F.computer, name: "studio"))
        try await waitUntil { first.asked.contains("health") }
        mesh.connection.open(MeshComputer(id: "m-alpha", name: "alpha"))
        try await waitUntil { mesh.agentControl.machines.filter(\.online).count == 3 && !mesh.agentControl.loading }
        XCTAssertNil(mesh.agentControl.error, "the abandoned session's failure isn't shown under the newly opened machine")
        XCTAssertTrue(mesh.agentControl.machines.allSatisfy(\.online))
        XCTAssertTrue(first.pipe.cancelled, "the first session closed")
    }
}
#endif
