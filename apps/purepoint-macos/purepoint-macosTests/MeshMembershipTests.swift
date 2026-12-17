import CryptoKit
import Foundation
import XCTest
@testable import PurePoint

private typealias F = MeshEnrollmentFixtures

// The phone's and the tablet's mesh after joining (MESH-PHONE wiring): the stored membership, its
// key mode, the request channel over a `pu-device/1` session, and the session's lifecycle.

private nonisolated enum Fixture {
    static let hub = "hub.example.net:7443"
    static let inviteEndpoint = "192.168.1.20:7443"

    static func policy(members: [[String: Any]], revoked: [[String: Any]] = [], hubAddresses: [String] = [hub],
                       name: String? = "home", hub hubComputer: String? = nil) -> Data {
        var policy: [String: Any] = ["mesh_id": F.meshId, "version": 7, "members": members, "revoked": revoked,
                                     "hub_addresses": hubAddresses]
        if let name { policy["name"] = name }
        if let hubComputer { policy["hub"] = hubComputer }
        return try! JSONSerialization.data(withJSONObject: ["format": 2, "alg": "ES256", "policy": policy, "sig": "x"])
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

/// The bridge's side of an open session, scripted: what it sends is read by the device, and what
/// the device sends (masked client frames) is decoded into `sent`.
private nonisolated final class ScriptedStream: MeshByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var inbox: [Data] = []
    private var waiting: CheckedContinuation<Data?, Error>?
    private var ended = false
    private(set) var cancelled = false
    private var texts: [String] = []
    /// Called with each text the device sends, on the sending task.
    var onSend: (@Sendable (String) -> Void)?

    var sent: [String] { lock.withLock { texts } }

    func push(_ text: String) { deliver(Self.serverFrame(0x1, Data(text.utf8))) }
    func pushClose() { deliver(Self.serverFrame(0x8, Data([0x03, 0xE8]))) }

    /// The bridge ends the stream with no close frame.
    func finish() {
        let continuation = lock.withLock { () -> CheckedContinuation<Data?, Error>? in
            ended = true
            defer { waiting = nil }
            return waiting
        }
        continuation?.resume(returning: nil)
    }

    func send(_ data: Data) async throws {
        guard let text = Self.clientText(data) else { return }
        lock.withLock { texts.append(text) }
        onSend?(text)
    }

    func receive() async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            let ready = lock.withLock { () -> Result<Data?, Error>? in
                if !inbox.isEmpty { return .success(inbox.removeFirst()) }
                if cancelled { return .failure(POSIXError(.ECANCELED)) }
                if ended { return .success(nil) }
                waiting = continuation
                return nil
            }
            if let ready { continuation.resume(with: ready) }
        }
    }

    func sendAndCancel(_ data: Data) { cancel() }

    func cancel() {
        let continuation = lock.withLock { () -> CheckedContinuation<Data?, Error>? in
            cancelled = true
            defer { waiting = nil }
            return waiting
        }
        continuation?.resume(throwing: POSIXError(.ECANCELED))
    }

    private func deliver(_ frame: Data) {
        let continuation = lock.withLock { () -> CheckedContinuation<Data?, Error>? in
            guard let waiting else { inbox.append(frame); return nil }
            self.waiting = nil
            return waiting
        }
        continuation?.resume(returning: frame)
    }

    private static func serverFrame(_ opcode: UInt8, _ payload: Data) -> Data {
        var frame = Data([0x80 | opcode])
        if payload.count < 126 {
            frame.append(UInt8(payload.count))
        } else {
            frame.append(126)
            frame.append(contentsOf: [UInt8(payload.count >> 8), UInt8(payload.count & 0xFF)])
        }
        return frame + payload
    }

    /// The text of one masked client frame.
    private static func clientText(_ frame: Data) -> String? {
        let bytes = [UInt8](frame)
        guard bytes.count >= 6, bytes[0] == 0x81, bytes[1] & 0x80 != 0 else { return nil }
        var length = Int(bytes[1] & 0x7F), offset = 2
        if length == 126 {
            length = Int(bytes[2]) << 8 | Int(bytes[3])
            offset = 4
        }
        let mask = Array(bytes[offset..<offset + 4])
        let payload = bytes[(offset + 4)...].enumerated().map { $0.element ^ mask[$0.offset % 4] }
        guard payload.count == length else { return nil }
        return String(decoding: payload, as: UTF8.self)
    }
}

private nonisolated func object(_ text: String) -> [String: Any] {
    (try? JSONSerialization.jsonObject(with: Data(text.utf8))) as? [String: Any] ?? [:]
}

/// Answers every request with `reply(op, id)`.
private nonisolated func answering(_ stream: ScriptedStream, _ reply: @escaping @Sendable (String, String) -> String?) {
    stream.onSend = { [weak stream] text in
        let request = object(text)
        guard let op = request["op"] as? String, let id = request["id"] as? String, let answer = reply(op, id) else { return }
        stream?.push(answer)
    }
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
                                     "revoked": revoked]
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

    @MainActor func testGivenPresenceTheDeviceShouldDialOnlyRuleCheckedReportedAddresses() {
        let model = MeshMembershipModel(store: MemoryMembershipStore(Fixture.membership()), enrollStore: EmptyEnrollStore())
        model.learnPresence([
            ["member_id": "m-alpha", "online": true, "addresses": ["10.0.0.7:7443", "8.8.8.8:7443"],
             "observed": "192.168.1.99:50000", "last_seen": 1],
            ["member_id": "m-zeta", "online": false, "addresses": ["203.0.113.5:7443"], "last_seen": 1],
        ])
        XCTAssertEqual(model.presence, ["m-alpha": ["10.0.0.7:7443"]], "public addresses and observed are never dialled")
        let routes = model.membership?.routes(to: "m-alpha", learned: model.presence["m-alpha"] ?? [])
        XCTAssertEqual(routes?.direct, ["10.0.0.7:7443"])
        XCTAssertEqual(model.membership?.routes(to: F.computer, learned: [Fixture.inviteEndpoint]).direct, [Fixture.inviteEndpoint])
        model.leave()
        XCTAssertEqual(model.presence, [:])
    }
}

// MARK: - What the bridge sends

final class MeshDeviceIncomingTests: XCTestCase {
    func testGivenAReceiptItShouldCarryItsDataAsJSON() throws {
        guard case let .receipt(id, .success(data)) = MeshDeviceIncoming.parse(#"{"type":"receipt","id":"r1","ok":true,"data":{"terminals":"view"}}"#)
        else { return XCTFail("not a receipt") }
        XCTAssertEqual(id, "r1")
        XCTAssertEqual(object(String(decoding: data, as: UTF8.self))["terminals"] as? String, "view")
        guard case let .receipt(_, .success(none)) = MeshDeviceIncoming.parse(#"{"type":"receipt","id":"r2","ok":true}"#)
        else { return XCTFail("not a receipt") }
        XCTAssertEqual(String(decoding: none, as: UTF8.self), "null")
    }

    func testGivenARefusalItShouldCarryTheDaemonsCode() {
        XCTAssertEqual(MeshDeviceIncoming.parse(#"{"type":"receipt","id":"r1","ok":false,"error":"Not granted","code":"not_granted"}"#),
                       .receipt(id: "r1", result: .failure(MeshDeviceRequestError(message: "Not granted", code: "not_granted"))))
        XCTAssertEqual(MeshDeviceIncoming.parse(#"{"type":"receipt","id":"r1","ok":false}"#),
                       .receipt(id: "r1", result: .failure(MeshDeviceRequestError(message: "The computer refused this request.", code: nil))))
    }

    func testGivenAnythingElseItShouldBeAnEventOrMalformed() {
        let event = #"{"type":"terminal.output","streamId":"s","data":"aGk="}"#
        XCTAssertEqual(MeshDeviceIncoming.parse(event), .event(Data(event.utf8)))
        XCTAssertEqual(MeshDeviceIncoming.parse("not json"), .malformed)
        XCTAssertEqual(MeshDeviceIncoming.parse(#"{"id":"r1"}"#), .malformed, "no type")
        XCTAssertEqual(MeshDeviceIncoming.parse(#"{"type":"receipt","ok":true}"#), .malformed, "a receipt needs its ID")
    }
}

// MARK: - Requests over a session

@MainActor
final class MeshDeviceChannelTests: XCTestCase {
    private func channel(_ stream: ScriptedStream) -> MeshDeviceChannel {
        MeshDeviceChannel(session: MeshDeviceSession(bytes: stream, route: "r"), memberID: F.device)
    }

    func testGivenARequestItShouldCarryTheWireFieldsAndGetItsReceipt() async throws {
        let stream = ScriptedStream()
        answering(stream) { op, id in
            #"{"type":"receipt","id":"\#(id)","ok":true,"data":{"op":"\#(op)"}}"#
        }
        let channel = channel(stream)
        channel.start()
        defer { channel.close() }
        let data = try await channel.request("terminal.open", fields: ["agentId": "ag-1"])
        XCTAssertEqual(object(String(decoding: data, as: UTF8.self))["op"] as? String, "terminal.open")
        let sent = object(try XCTUnwrap(stream.sent.first))
        XCTAssertEqual(sent["version"] as? Int, 1)
        XCTAssertEqual(sent["clientId"] as? String, F.device, "the member ID is the client ID")
        XCTAssertEqual(sent["op"] as? String, "terminal.open")
        XCTAssertEqual(sent["agentId"] as? String, "ag-1")
        XCTAssertFalse((sent["id"] as? String ?? "").isEmpty)
    }

    func testGivenTwoRequestsEachShouldGetItsOwnReceiptWhateverTheOrder() async throws {
        let stream = ScriptedStream()
        let channel = channel(stream)
        channel.start()
        defer { channel.close() }
        async let first = channel.request("permissions")
        async let second = channel.request("agents")
        while stream.sent.count < 2 { try await Task.sleep(nanoseconds: 2_000_000) }
        let ids = stream.sent.map { (object($0)["op"] as! String, object($0)["id"] as! String) }
        for (op, id) in ids.reversed() {
            stream.push(#"{"type":"receipt","id":"\#(id)","ok":true,"data":"\#(op)"}"#)
        }
        let (a, b) = try await (first, second)
        XCTAssertEqual(String(decoding: a, as: UTF8.self), #""permissions""#)
        XCTAssertEqual(String(decoding: b, as: UTF8.self), #""agents""#)
    }

    func testGivenARefusalTheRequestShouldThrowTheDaemonsCode() async throws {
        let stream = ScriptedStream()
        answering(stream) { _, id in #"{"type":"receipt","id":"\#(id)","ok":false,"error":"Not granted","code":"not_granted"}"# }
        let channel = channel(stream)
        channel.start()
        defer { channel.close() }
        do {
            _ = try await channel.request("terminal.keys")
            XCTFail("refused")
        } catch let error as MeshDeviceRequestError {
            XCTAssertEqual(error, MeshDeviceRequestError(message: "Not granted", code: "not_granted"))
        }
    }

    func testGivenEventsTheyShouldReachTheHandlerInOrder() async throws {
        let stream = ScriptedStream()
        let channel = channel(stream)
        var events: [String] = []
        channel.onEvent = { events.append(String(decoding: $0, as: UTF8.self)) }
        channel.start()
        defer { channel.close() }
        stream.push(#"{"type":"terminal.output","n":1}"#)
        stream.push(#"{"type":"terminal.output","n":2}"#)
        try await waitUntil { events.count == 2 }
        XCTAssertEqual(events.map { object($0)["n"] as? Int }, [1, 2])
    }

    func testGivenTheBridgeEndsTheSessionPendingRequestsShouldFailAndTheEndBeReported() async throws {
        let stream = ScriptedStream()
        let channel = channel(stream)
        var reasons: [String?] = []
        channel.onClose = { reasons.append($0) }
        channel.start()
        async let pending: Data = channel.request("agents")
        while stream.sent.isEmpty { try await Task.sleep(nanoseconds: 2_000_000) }
        stream.pushClose()
        do {
            _ = try await pending
            XCTFail("the session ended")
        } catch let error as MeshDeviceRequestError {
            XCTAssertTrue(error.message.contains("ended before it answered"))
        }
        XCTAssertEqual(reasons.count, 1)
        XCTAssertNotNil(reasons.first ?? nil, "the bridge ended it, so there is a reason")
        XCTAssertFalse(channel.isOpen)
        do {
            _ = try await channel.request("agents")
            XCTFail("closed")
        } catch {}
    }

    func testGivenSomethingUnreadableTheSessionShouldEnd() async throws {
        let stream = ScriptedStream()
        let channel = channel(stream)
        var reasons: [String?] = []
        channel.onClose = { reasons.append($0) }
        channel.start()
        stream.push("not json")
        try await waitUntil { !reasons.isEmpty }
        XCTAssertTrue(reasons.first??.contains("Update PurePoint") == true)
        try await waitUntil { stream.cancelled }
    }

    func testGivenACloseHereTheEndShouldHaveNoReason() async throws {
        let stream = ScriptedStream()
        let channel = channel(stream)
        var reasons: [String?] = []
        channel.onClose = { reasons.append($0) }
        channel.start()
        channel.close()
        channel.close()
        XCTAssertEqual(reasons.count, 1)
        XCTAssertNil(reasons[0])
        try await waitUntil { stream.cancelled }
    }

    func testGivenNoAnswerTheRequestShouldTimeOut() async throws {
        let stream = ScriptedStream()
        let channel = channel(stream)
        channel.start()
        defer { channel.close() }
        do {
            _ = try await channel.request("agents", timeout: 0.05)
            XCTFail("no answer")
        } catch let error as MeshDeviceRequestError {
            XCTAssertTrue(error.message.contains("No answer"))
        }
        XCTAssertTrue(channel.isOpen, "a timeout ends the request, not the session")
    }
}

// MARK: - The session's lifecycle

@MainActor
final class MeshDeviceConnectionTests: XCTestCase {
    private var streams: [ScriptedStream] = []
    private var dials = 0

    private func model(_ membership: MeshMembership? = Fixture.membership()) -> MeshMembershipModel {
        MeshMembershipModel(store: MemoryMembershipStore(membership), enrollStore: EmptyEnrollStore(),
                            keychain: MeshDeviceKeychain(enclaveTag: "test.mesh.enclave", tlsTag: "test.mesh.tls",
                                                         certificateLabel: "test.mesh.device"))
    }

    /// A connection to `computer` that never reopens on its own unless `reconnect` says when.
    private func connection(_ membership: MeshMembershipModel, features: [String] = ["terminals"],
                            notice: MeshPolicyNotice? = nil, failure: Error? = nil,
                            reconnect: Duration? = nil) -> MeshDeviceConnection {
        let connection = MeshDeviceConnection(membership: membership, computer: computer)
        connection.reconnectDelay = { _ in reconnect }
        connection.dial = { [unowned self] _ in
            dials += 1
            if let failure { throw failure }
            let stream = ScriptedStream()
            streams.append(stream)
            return MeshDeviceSession(bytes: stream, route: Fixture.hub,
                                     hello: MeshDeviceHello(features: features, policy: MeshPolicyRank(adminEpoch: 1, version: 9)), policyNotice: notice)
        }
        return connection
    }

    private let computer = MeshComputer(id: F.computer, name: "studio")

    func testGivenAComputerItsSessionShouldOpenAndBeHandedOn() async throws {
        let connection = connection(model(), notice: .newer(ours: MeshPolicyRank(adminEpoch: 1, version: 7), theirs: MeshPolicyRank(adminEpoch: 1, version: 9)))
        var opened: [String] = []
        var served: Set<String> = []
        connection.onOpen = { _, host, features in opened.append(host); served = features }
        connection.start()
        XCTAssertEqual(connection.status, .connecting)
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(opened, ["mesh:\(F.meshId)/\(F.computer)"])
        XCTAssertEqual(served, ["terminals"], "the hello's features are handed on with the session")
        XCTAssertEqual(connection.features, ["terminals"])
        XCTAssertEqual(connection.route, Fixture.hub)
        XCTAssertEqual(connection.statusLine, "Connected")
        XCTAssertEqual(connection.policyNotice, .newer(ours: MeshPolicyRank(adminEpoch: 1, version: 7), theirs: MeshPolicyRank(adminEpoch: 1, version: 9)), "the deferred policy nit is surfaced")
        XCTAssertTrue(connection.isOpen)
    }

    /// A computer that serves no terminals still opens: the device uses only what the hello names (C47).
    func testGivenNoTerminalsFeatureTheSessionShouldOpenWithoutThem() async throws {
        let connection = connection(model(), features: ["point_guard"])
        var served: Set<String>?
        connection.onOpen = { _, _, features in served = features }
        connection.start()
        try await waitUntil { connection.status != .connecting }
        XCTAssertEqual(connection.status, .connected)
        XCTAssertEqual(served, ["point_guard"])
        connection.close()
        XCTAssertEqual(connection.features, [], "a closed session serves nothing")
    }

    func testGivenADialFailureItShouldSayWhy() async throws {
        let connection = connection(model(), failure: MeshDeviceDialer.Failure.busy)
        connection.start()
        try await waitUntil { connection.status != .connecting }
        XCTAssertEqual(connection.status, .failed(MeshDeviceCopy.message(.busy)))
        XCTAssertEqual(connection.statusLine, MeshDeviceCopy.message(.busy), "Devices' row says why the computer isn't reachable")
        connection.retry()
        try await waitUntil { dials == 2 }
    }

    /// Each computer reconnects on its own (MESH-ONE): a failed dial is tried again after a wait.
    func testGivenAFailureItShouldReopenOnItsOwn() async throws {
        let membership = model()
        let connection = MeshDeviceConnection(membership: membership, computer: computer)
        var waits: [Int] = []
        connection.reconnectDelay = { failures in waits.append(failures); return .milliseconds(5) }
        connection.dial = { [unowned self] _ in
            dials += 1
            if dials < 3 { throw MeshDeviceDialer.Failure.busy }
            let stream = ScriptedStream()
            streams.append(stream)
            return MeshDeviceSession(bytes: stream, route: Fixture.hub,
                                     hello: MeshDeviceHello(features: ["terminals"], policy: MeshPolicyRank(adminEpoch: 1, version: 7)))
        }
        connection.start()
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(dials, 3)
        XCTAssertEqual(waits, [1, 2], "each failure in a row waits longer")

        // An end the device didn't ask for reopens too, the wait starting over.
        streams[0].finish()
        try await waitUntil { dials == 4 && connection.status == .connected }
        XCTAssertEqual(waits, [1, 2, 1])
    }

    func testGivenTheDefaultBackoffItShouldGrowAndCapAtAMinute() {
        let connection = MeshDeviceConnection(membership: model(), computer: computer)
        XCTAssertEqual((1...8).map { connection.reconnectDelay($0) },
                       [.seconds(2), .seconds(4), .seconds(8), .seconds(16), .seconds(32), .seconds(60), .seconds(60), .seconds(60)])
    }

    func testGivenTheBridgeEndsTheSessionTheEndShouldBeReportedAndRetryReopen() async throws {
        let connection = connection(model())
        var ended: [String] = []
        connection.onEnd = { ended.append($0) }
        connection.start()
        try await waitUntil { connection.status == .connected }
        streams[0].finish()
        try await waitUntil { !ended.isEmpty }
        guard case .failed = connection.status else { return XCTFail("\(connection.status)") }
        XCTAssertEqual(connection.computer, computer)
        XCTAssertNil(connection.route)
        connection.retry()
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(dials, 2)
    }

    func testGivenTheBackgroundTheSessionShouldEndAndReopenInTheForeground() async throws {
        let connection = connection(model(), reconnect: .milliseconds(1))
        var ended = 0
        connection.onEnd = { _ in ended += 1 }
        connection.start()
        try await waitUntil { connection.status == .connected }
        connection.setForeground(false)
        XCTAssertEqual(ended, 1)
        XCTAssertEqual(connection.status, .idle)
        XCTAssertTrue(streams[0].cancelled)
        connection.retry()
        try await Task.sleep(nanoseconds: 30_000_000)
        XCTAssertEqual(dials, 1, "nothing opens in the background, by hand or on its own")
        connection.setForeground(true)
        try await waitUntil { connection.status == .connected }
        XCTAssertEqual(dials, 2)
    }

    func testGivenACloseDuringTheDialTheLateSessionShouldBeDropped() async throws {
        let membership = model()
        let connection = MeshDeviceConnection(membership: membership, computer: computer)
        let stream = ScriptedStream()
        let gate = AsyncStream<Void>.makeStream()
        connection.dial = { _ in
            for await _ in gate.stream { break }
            return MeshDeviceSession(bytes: stream, route: Fixture.hub, hello: MeshDeviceHello(features: ["terminals"], policy: MeshPolicyRank(adminEpoch: 1, version: 7)))
        }
        var opened = 0
        connection.onOpen = { _, _, _ in opened += 1 }
        connection.start()
        connection.close()
        gate.continuation.yield()
        try await waitUntil { stream.cancelled }
        XCTAssertEqual(opened, 0)
        XCTAssertEqual(connection.status, .idle)
        connection.retry()
        XCTAssertEqual(connection.status, .idle, "a closed connection stays closed")
    }

    func testGivenARenameTheSessionShouldStayUnderTheNewName() async throws {
        let connection = connection(model())
        connection.start()
        try await waitUntil { connection.status == .connected }
        connection.rename(MeshComputer(id: F.computer, name: "studio-2"))
        XCTAssertEqual(connection.computer.name, "studio-2")
        connection.rename(MeshComputer(id: "m-alpha", name: "alpha"))
        XCTAssertEqual(connection.computer.id, F.computer, "a connection is one computer's")
        XCTAssertTrue(connection.isOpen)
    }

    func testGivenAHostItsComputerShouldBeRead() {
        XCTAssertEqual(MeshDeviceConnection.computer(ofHost: MeshDeviceConnection.host(mesh: F.meshId, computer: F.computer)), F.computer)
        XCTAssertNil(MeshDeviceConnection.computer(ofHost: "bridge:192.168.1.2"))
        XCTAssertNil(MeshDeviceConnection.computer(ofHost: "mesh:x/"))
    }

    func testGivenNoMembershipNothingShouldDial() {
        let connection = connection(model(nil))
        connection.start()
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

/// Every computer's session the mesh dialled, by computer ID, in order.
private nonisolated final class DialedStreams: @unchecked Sendable {
    private let lock = NSLock()
    private var streams: [(computer: String, stream: ScriptedStream)] = []
    func append(_ computer: String, _ stream: ScriptedStream) { lock.withLock { streams.append((computer, stream)) } }
    var all: [ScriptedStream] { lock.withLock { streams.map(\.stream) } }
    func of(_ computer: String) -> [ScriptedStream] { lock.withLock { streams.filter { $0.computer == computer }.map(\.stream) } }
    var computers: [String] { lock.withLock { streams.map(\.computer) } }
}

/// Records the Point Guard client's view of the sessions.
@MainActor private final class RecordingClient: DeviceSessionClient {
    var opened: [String] = []
    var ended: [String] = []
    func sessionOpened(_ link: DeviceSessionLink) { opened.append(link.computer) }
    func sessionEnded(host: String) { ended.append(MeshDeviceConnection.computer(ofHost: host) ?? host) }
    func sessionEvent(_ bytes: Data) {}
}

/// Every computer is connected at once (MESH-ONE): a session and an agent model per computer in the
/// membership, merged for the screens, each row's action going to its own computer.
@MainActor
final class DeviceMeshTests: XCTestCase {
    private static let studio = F.computer
    private static let alpha = "m-alpha"
    private static let zeta = "m-zeta"
    private var suite = ""

    override func setUp() {
        super.setUp()
        suite = "test.mesh.agents.\(UUID().uuidString)"
    }

    override func tearDown() {
        UserDefaults().removePersistentDomain(forName: suite)
        super.tearDown()
    }

    private func ops(_ stream: ScriptedStream?) -> [String] { stream?.sent.compactMap { object($0)["op"] as? String } ?? [] }

    private func membershipModel(_ membership: MeshMembership = Fixture.membership()) -> MeshMembershipModel {
        MeshMembershipModel(
            store: MemoryMembershipStore(membership), enrollStore: EmptyEnrollStore(),
            keychain: MeshDeviceKeychain(enclaveTag: "test.mesh.enclave", tlsTag: "test.mesh.tls", certificateLabel: "test.mesh.device"))
    }

    /// A computer's bridge: Full access, and one machine (`local`, as every bridge names its own)
    /// named after the computer, with a checkout of the same project and one agent.
    private nonisolated static func bridge(_ stream: ScriptedStream, name: String) {
        let inventory = #"{"machines":[{"id":"local","name":"\#(name)","online":true,"protocolVersion":23,"screenMayBeInexact":false,"error":null,"complete":true,"metadataStatus":"complete","agents":[{"id":"ag-\#(name)","name":"\#(name) agent","agentType":"claude","state":"waiting","projectRoot":"/repo","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":1,"startedAt":""}],"projects":[{"id":"/repo","name":"repo","available":true,"error":null,"identity":{"projectId":"p-aaaaaaaaaaaaaaaa","remoteKey":"h/o/repo","currentBranch":"main"}}],"worktrees":[]}]}"#
        answering(stream) { op, id in
            switch op {
            case "permissions":
                #"{"type":"receipt","id":"\#(id)","ok":true,"data":{"terminals":"control","workspaceManagement":true,"workspace":{"management":true}}}"#
            case "agents": #"{"type":"receipt","id":"\#(id)","ok":true,"data":\#(inventory)}"#
            default: nil
            }
        }
    }

    /// A mesh whose computers answer as `bridge` does, except those in `failing`, whose dial fails.
    private func mesh(_ membership: MeshMembershipModel? = nil, failing: Set<String> = [], dialed: DialedStreams,
                      reconnect: Duration? = nil) -> DeviceMesh {
        let names = [Self.studio: "studio", Self.alpha: "alpha", Self.zeta: "zeta"]
        return DeviceMesh(
            membership: membership ?? membershipModel(), defaults: UserDefaults(suiteName: suite)!,
            dial: { computer in
                if failing.contains(computer.id) { throw MeshDeviceDialer.Failure.busy }
                let stream = ScriptedStream()
                Self.bridge(stream, name: names[computer.id] ?? computer.id)
                dialed.append(computer.id, stream)
                return MeshDeviceSession(bytes: stream, route: Fixture.hub,
                                         hello: MeshDeviceHello(features: ["terminals", "workspaces", "point_guard"],
                                                                policy: MeshPolicyRank(adminEpoch: 1, version: 7)))
            },
            reconnectDelay: { _ in reconnect })
    }

    private func host(_ computer: String) -> String { MeshDeviceConnection.host(mesh: F.meshId, computer: computer) }

    private func ready(_ mesh: DeviceMesh, _ computers: [String]) async throws {
        try await waitUntil {
            computers.allSatisfy { id in
                guard let model = mesh.model(for: self.host(id)) else { return false }
                return model.connected && model.permission == .control && !model.machines.isEmpty && !model.loading
            }
        }
    }

    func testGivenAMembershipEveryComputerShouldOpenAtOnceAndShowOneTree() async throws {
        let dialed = DialedStreams()
        let mesh = mesh(dialed: dialed)
        XCTAssertEqual(mesh.connections.map(\.id), [Self.studio, Self.alpha, Self.zeta], "one session per computer, in the membership's order")
        try await ready(mesh, [Self.studio, Self.alpha, Self.zeta])
        XCTAssertEqual(Set(dialed.computers), [Self.studio, Self.alpha, Self.zeta])
        XCTAssertTrue(mesh.connections.allSatisfy { $0.status == .connected })

        // Every bridge calls its own machine `local`; the merged tree tells them apart by host.
        let machines = mesh.machines
        XCTAssertEqual(machines.map(\.id), ["local", "local", "local"])
        XCTAssertEqual(machines.map(\.host), [host(Self.studio), host(Self.alpha), host(Self.zeta)])
        XCTAssertEqual(Set(machines.map(\.key)).count, 3)
        let groups = PhoneProjectGrouping.groups(machines, connected: mesh.connected)
        XCTAssertEqual(groups.count, 1, "one project, whatever computer it is checked out on")
        XCTAssertEqual(groups[0].checkouts.map(\.location.badge), ["alpha", "studio", "zeta"])
        XCTAssertEqual(groups[0].branchesOnSeveralComputers, ["main"], "main is checked out on all three, so its rows name their computer")
    }

    func testGivenOneComputerFailingTheOthersShouldStayOpen() async throws {
        let dialed = DialedStreams()
        let mesh = mesh(failing: [Self.zeta], dialed: dialed)
        try await ready(mesh, [Self.studio, Self.alpha])
        try await waitUntil { mesh.connection(for: self.host(Self.zeta))?.status == .failed(MeshDeviceCopy.message(.busy)) }
        XCTAssertEqual(mesh.connection(for: host(Self.zeta))?.statusLine, MeshDeviceCopy.message(.busy))
        XCTAssertEqual(mesh.connection(for: host(Self.studio))?.status, .connected)
        XCTAssertEqual(mesh.connection(for: host(Self.alpha))?.status, .connected)
        XCTAssertTrue(mesh.anyConnected)
        XCTAssertEqual(Set(mesh.machines.map(\.name)), ["studio", "alpha"])

        // A computer that later drops greys its own rows; the others stay reachable.
        dialed.of(Self.alpha).first?.finish()
        try await waitUntil { mesh.model(for: self.host(Self.alpha))?.connected == false }
        let checkouts = PhoneProjectGrouping.groups(mesh.machines, connected: mesh.connected)[0].checkouts
        XCTAssertEqual(checkouts.map(\.location.badge), ["alpha", "studio"], "its last-known rows stay")
        XCTAssertEqual(checkouts.map(\.isReachable), [false, true])
        XCTAssertEqual(mesh.connection(for: host(Self.studio))?.status, .connected)
    }

    func testGivenMembershipChangesSessionsShouldBeAddedAndClosed() async throws {
        let now = try XCTUnwrap(X509(der: F.deviceCert)).notBefore
        let revoked: [[String: Any]] = [["id": "m-gone"], ["cert_serial": "0e"]]
        let membership = membershipModel(Fixture.membership(policy: try signedPolicy(version: 7, revoked: revoked + [["id": Self.zeta]])))
        let dialed = DialedStreams()
        let mesh = mesh(membership, dialed: dialed)
        XCTAssertEqual(mesh.connections.map(\.id), [Self.studio, Self.alpha])
        try await ready(mesh, [Self.studio, Self.alpha])

        // A newer policy adds a computer: its session opens beside the others.
        XCTAssertNil(membership.adoptPolicy(try signedPolicy(version: 8, revoked: revoked + [["id": Self.zeta], ["id": Self.alpha]],
                                                             extra: [["id": "m-new", "kind": "computer", "name": "new", "cert_serial": "10"]]),
                                            now: now))
        try await waitUntil { mesh.connections.map(\.id) == [Self.studio, "m-new"] }
        try await waitUntil { mesh.model(for: self.host("m-new"))?.connected == true }
        // …and one that drops a computer closes its session and takes its rows away.
        XCTAssertTrue(dialed.of(Self.alpha).first?.cancelled == true, "the dropped computer's session closed")
        XCTAssertNil(mesh.model(for: host(Self.alpha)))
        XCTAssertFalse(mesh.machines.contains { $0.host == host(Self.alpha) })
        XCTAssertEqual(mesh.connection(for: host(Self.studio))?.status, .connected, "the others are untouched")
        XCTAssertEqual(dialed.of(Self.studio).count, 1)

        // Leaving the mesh closes every session.
        let open = dialed.all
        membership.leave()
        try await waitUntil { mesh.connections.isEmpty }
        XCTAssertTrue(open.allSatisfy(\.cancelled))
        XCTAssertTrue(mesh.machines.isEmpty)
    }

    func testGivenTheBackgroundEverySessionShouldCloseAndTheForegroundReopenThemAll() async throws {
        let dialed = DialedStreams()
        let mesh = mesh(dialed: dialed, reconnect: .milliseconds(1))
        try await ready(mesh, [Self.studio, Self.alpha, Self.zeta])
        mesh.setForeground(false)
        XCTAssertTrue(dialed.all.allSatisfy(\.cancelled))
        XCTAssertTrue(mesh.connections.allSatisfy { $0.status == .idle })
        XCTAssertFalse(mesh.anyConnected)
        try await Task.sleep(nanoseconds: 30_000_000)
        XCTAssertEqual(dialed.all.count, 3, "nothing reopens in the background")
        XCTAssertEqual(mesh.machines.count, 3, "the rows stay, greyed")

        mesh.setForeground(true)
        try await waitUntil { dialed.all.count == 6 }
        try await ready(mesh, [Self.studio, Self.alpha, Self.zeta])
        XCTAssertEqual(Set(dialed.computers.suffix(3)), [Self.studio, Self.alpha, Self.zeta])
    }

    func testGivenARowItsActionShouldGoToTheComputerThatOwnsIt() async throws {
        let dialed = DialedStreams()
        let mesh = mesh(dialed: dialed)
        try await ready(mesh, [Self.studio, Self.alpha, Self.zeta])
        let alphaMachine = try XCTUnwrap(mesh.machines.first { $0.host == host(Self.alpha) })
        let agent = try XCTUnwrap(alphaMachine.agents.first)

        let opened = mesh.open(alphaMachine, agent)
        XCTAssertTrue(opened === mesh.model(for: host(Self.alpha)))
        XCTAssertTrue(mesh.active === opened)
        XCTAssertEqual(opened?.selected, AgentScope(host: host(Self.alpha), machine: "local", agent: "ag-alpha"))
        try await waitUntil { self.ops(dialed.of(Self.alpha).first).contains("terminal.open") }
        XCTAssertFalse(ops(dialed.of(Self.studio).first).contains("terminal.open"))
        XCTAssertFalse(ops(dialed.of(Self.zeta).first).contains("terminal.open"))

        // Another computer's agent: its own session opens it, and the first screen closes.
        let studioMachine = try XCTUnwrap(mesh.machines.first { $0.host == host(Self.studio) })
        mesh.open(studioMachine, try XCTUnwrap(studioMachine.agents.first))
        XCTAssertNil(mesh.model(for: host(Self.alpha))?.selected)
        XCTAssertTrue(mesh.active === mesh.model(for: host(Self.studio)))
        try await waitUntil { self.ops(dialed.of(Self.studio).first).contains("terminal.open") }

        // A workspace request made for a row goes over that row's computer's session.
        let target = try XCTUnwrap(mesh.model(for: host(Self.zeta)))
        XCTAssertTrue(target.canManage)
        let request = Task { _ = try? await target.workspaceRequest("workspace.stop", fields: ["machine": "local", "projectId": "/repo", "agentId": "ag-zeta"]) }
        defer { request.cancel() }
        try await waitUntil { self.ops(dialed.of(Self.zeta).first).contains("workspace.stop") }
        XCTAssertFalse(ops(dialed.of(Self.studio).first).contains("workspace.stop"))
        XCTAssertFalse(ops(dialed.of(Self.alpha).first).contains("workspace.stop"))
    }

    /// With no computer named, a new session starts on the computer of the agent on screen, else
    /// the hub, else the first connected.
    func testGivenNoComputerContextASpawnShouldGoToTheSelectedThenTheHubThenTheFirstConnected() async throws {
        let dialed = DialedStreams()
        let membership = membershipModel(Fixture.membership(policy: Fixture.policy(members: Fixture.roster, hub: Self.zeta)))
        let mesh = mesh(membership, dialed: dialed)
        try await ready(mesh, [Self.studio, Self.alpha, Self.zeta])
        XCTAssertEqual(mesh.spawnHost, host(Self.zeta), "the hub")

        let alphaMachine = try XCTUnwrap(mesh.machines.first { $0.host == host(Self.alpha) })
        mesh.open(alphaMachine, try XCTUnwrap(alphaMachine.agents.first))
        XCTAssertEqual(mesh.spawnHost, host(Self.alpha), "the computer of the agent on screen")
        mesh.active?.closeScreen()
        XCTAssertEqual(mesh.spawnHost, host(Self.zeta))

        dialed.of(Self.zeta).first?.finish()
        try await waitUntil { mesh.model(for: self.host(Self.zeta))?.connected == false }
        XCTAssertEqual(mesh.spawnHost, host(Self.studio), "the first connected while the hub is down")

        // The Home group's + starts on that computer.
        let home = #"{"id":"/home","name":"Home","available":true,"error":null}"#
        let machines = try [Self.studio, Self.alpha].map { id in
            try JSONDecoder().decode(AgentMachine.self, from: Data(#"{"id":"local","name":"\#(id)","online":true,"protocolVersion":23,"screenMayBeInexact":false,"error":null,"complete":true,"agents":[],"machineHome":\#(home)}"#.utf8)).on(host(id))
        }
        XCTAssertEqual(PhoneHomeGroup.make(machines, connected: { _ in true }, preferred: host(Self.alpha))?.launchMachine?.host, host(Self.alpha))
        XCTAssertEqual(PhoneHomeGroup.make(machines, connected: { _ in true }, preferred: nil)?.launchMachine?.host, host(Self.studio))
        XCTAssertEqual(PhoneHomeGroup.make(machines, connected: { $0.host != self.host(Self.studio) }, preferred: nil)?.launchMachine?.host,
                       host(Self.alpha), "only a connected computer can start one")
    }

    /// Point Guard and push ride one session: the hub's, else the first connected.
    func testGivenSeveralSessionsPointGuardShouldRideTheHubsElseTheFirstConnected() async throws {
        let dialed = DialedStreams()
        let membership = membershipModel(Fixture.membership(policy: Fixture.policy(members: Fixture.roster, hub: Self.zeta)))
        let mesh = mesh(membership, dialed: dialed, reconnect: .milliseconds(5))
        let client = RecordingClient()
        mesh.client = client
        try await ready(mesh, [Self.studio, Self.alpha, Self.zeta])
        try await waitUntil { mesh.session?.computer == Self.zeta }
        XCTAssertEqual(client.opened.last, Self.zeta)

        // The hub drops: the chat moves to the first connected, then back once the hub reopens.
        dialed.of(Self.zeta).first?.finish()
        try await waitUntil { mesh.session?.computer == Self.studio }
        XCTAssertEqual(client.ended.last, Self.zeta)
        try await waitUntil { mesh.session?.computer == Self.zeta }
        XCTAssertEqual(client.ended.last, Self.studio)

        // With no hub named, the first connected keeps it.
        let plain = self.mesh(dialed: DialedStreams())
        try await ready(plain, [Self.studio, Self.alpha, Self.zeta])
        XCTAssertNotNil(plain.session)
        XCTAssertTrue([Self.studio, Self.alpha, Self.zeta].contains(plain.session?.computer ?? ""))
    }

    /// Each computer's model keeps its drafts in the same store: one computer's save never drops
    /// another's.
    func testGivenTwoComputersDraftsTheirSavesShouldNotDropEachOther() async throws {
        let dialed = DialedStreams()
        let mesh = mesh(dialed: dialed)
        try await ready(mesh, [Self.studio, Self.alpha])
        for id in [Self.studio, Self.alpha] {
            let machine = try XCTUnwrap(mesh.machines.first { $0.host == host(id) })
            let model = try XCTUnwrap(mesh.open(machine, try XCTUnwrap(machine.agents.first)))
            model.editDraft("draft on \(id)", screen: model.screenToken)
            model.closeScreen()
        }
        let saved = UserDefaults(suiteName: suite)?.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String] ?? [:]
        XCTAssertEqual(Set(saved.values), ["draft on \(Self.studio)", "draft on \(Self.alpha)"])
    }

    /// The late failure itself: a request on the first computer's session fails only after the
    /// model moved to another session (#597 review item 3).
    func testGivenAnEarlierSessionsRequestFailingLateItShouldNotShow() async throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let model = AgentControlModel(defaults: defaults)
        var release: CheckedContinuation<Void, Never>?
        model.transport(host: "mesh:\(F.meshId)/\(F.computer)", connected: true) { _, _ in
            await withCheckedContinuation { release = $0 }
            throw AgentControlFailure(message: "the first session's late failure")
        }
        try await waitUntil { release != nil }
        model.transport(host: "mesh:\(F.meshId)/\(F.computer)", connected: false)
        model.transport(host: "mesh:\(F.meshId)/\(F.computer)", connected: true) { op, _ in
            op == "permissions" ? .object(["terminals": .string("control")]) : .object(["machines": .array([])])
        }
        try await waitUntil { model.permission == .control && !model.loading }
        release?.resume()
        try await Task.sleep(nanoseconds: 50_000_000)
        XCTAssertNil(model.error, "a failure from the earlier session isn't shown under the reopened one")
    }

    /// A format 2 policy signed under admin set 1, its roster plus `extra`.
    private func signedPolicy(version: Int64, revoked: [[String: Any]], extra: [[String: Any]] = []) throws -> Data {
        let serial = try XCTUnwrap(X509(der: F.deviceCert)).serialHex
        let roster = Fixture.roster.filter { $0["id"] as? String != F.device }.map { entry -> [String: Any] in
            var entry = entry
            if entry["id"] as? String == F.computer { entry["admin"] = true }
            return entry
        } + extra + [["id": F.device, "kind": "device", "name": "phone", "cert_serial": serial]]
        return try F.envelope(policy: ["mesh_id": F.meshId, "version": version, "admin_epoch": 1, "members": roster,
                                       "revoked": revoked, "hub_addresses": [Fixture.hub]])
    }
}
#endif
