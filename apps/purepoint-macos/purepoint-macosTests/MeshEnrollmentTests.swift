import CryptoKit
import Network
import Security
import XCTest
@testable import PurePoint

// The device's side of C46 on iPhone and iPad (and macOS, which compiles the same models): the
// invite, the join request, the pu-enroll/1 lines, the checks against the pinned root, the client's
// redial loop, and one real Network.framework enrolment over loopback.

private typealias F = MeshEnrollmentFixtures

/// The fixture certificates are valid from 2026-01-01; this is 2026-12-11.
private nonisolated let fixtureNow: Int64 = 1_797_000_000

private func invite(endpoints: [String] = ["192.168.1.20:47950"], hub: [String] = [], root: Data = F.root,
                    meshID: String = F.meshId, computer: String = F.computer, now: Int64 = fixtureNow) -> MeshInvite {
    MeshInvite(meshID: meshID, rootSHA256: MeshCertificates.hexSHA256(root), computer: computer, name: "studio",
               endpoints: endpoints, hub: hub, token: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", expiresAt: now + 120)
}

/// The fixture device's key in software, standing in for the Secure Enclave key.
private nonisolated struct SoftwareDeviceKey: MeshDeviceKey {
    let key: P256.Signing.PrivateKey
    func publicKeyX963() throws -> Data { key.publicKey.x963Representation }
    func sign(_ message: Data) throws -> Data { try key.signature(for: message).derRepresentation }
}

private func deviceSigner(_ raw: Data = F.deviceKey) throws -> MeshKeyJoinSigner {
    MeshKeyJoinSigner(key: SoftwareDeviceKey(key: try P256.Signing.PrivateKey(rawRepresentation: raw)))
}

private func pem(_ der: Data) -> String {
    "-----BEGIN CERTIFICATE-----\n" + der.base64EncodedString(options: [.lineLength64Characters, .endLineWithLineFeed])
        + "\n-----END CERTIFICATE-----\n"
}

/// A policy envelope signed by the fixture root (C19), listing the fixture device unless told otherwise.
private func envelope(meshID: String = F.meshId, roster: [[String: Any]]? = nil, revoked: [[String: Any]] = [],
                      signer: Data = F.rootKey, deviceCert: Data = F.deviceCert) throws -> Data {
    let serial = try XCTUnwrap(X509(der: deviceCert)).serialHex
    let policy: [String: Any] = [
        "mesh_id": meshID, "name": "home", "version": 7, "issued_at": 1_796_000_000, "hub": NSNull(), "revoked": revoked,
        "grants": [], "members": roster ?? [
            ["id": F.computer, "kind": "computer", "name": "studio", "cert_serial": "01", "admin": true],
            ["id": F.device, "kind": "device", "name": "iphone", "cert_serial": serial, "admin": false],
        ],
    ]
    let key = try P256.Signing.PrivateKey(rawRepresentation: signer)
    let sig = try key.signature(for: try MeshJSON.canonical(policy)).derRepresentation.base64EncodedString()
    return try JSONSerialization.data(withJSONObject: ["format": 1, "alg": "ES256", "policy": policy, "sig": sig])
}

private func approvedLine(member: Data = F.deviceCert, root: Data = F.root, envelope: Data) throws -> String {
    let object: [String: Any] = [
        "type": "join_approved", "member_cert_pem": pem(member), "root_cert_pem": pem(root),
        "policy_envelope": try JSONSerialization.jsonObject(with: envelope),
    ]
    return String(decoding: try JSONSerialization.data(withJSONObject: object), as: UTF8.self)
}

// MARK: - C46: the shared invite table

/// docs/reference/fixtures/mesh-invite/invites.json, also loaded by pu-core's invite tests.
final class MeshInviteFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-invite/invites.json")

    private func fixture() throws -> [String: Any] {
        // The fixture is read from the source tree, which a test run on a device cannot see.
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: Self.fixtureURL)) as? [String: Any])
    }

    func testGivenTheSharedTableShouldAcceptEachValidInviteAndReencodeIt() throws {
        let table = try fixture()
        let now = try XCTUnwrap(table["now"] as? NSNumber).int64Value
        let valid = try XCTUnwrap(table["valid"] as? [[String: String]])
        XCTAssertFalse(valid.isEmpty)
        for row in valid {
            let payload = try XCTUnwrap(row["payload"])
            switch MeshInvite.parse(payload, now: now) {
            case let .success(invite): XCTAssertEqual(invite.encode(), payload, row["name"] ?? "")
            case let .failure(refusal): XCTFail("\(row["name"] ?? ""): refused \(refusal)")
            }
        }
    }

    func testGivenTheSharedTableShouldRefuseEachInviteWithItsCode() throws {
        let table = try fixture()
        let now = try XCTUnwrap(table["now"] as? NSNumber).int64Value
        let refused = try XCTUnwrap(table["refused"] as? [[String: String]])
        XCTAssertFalse(refused.isEmpty)
        for row in refused {
            let result = MeshInvite.parse(try XCTUnwrap(row["payload"]), now: now)
            guard case let .failure(refusal) = result else { XCTFail("\(row["name"] ?? ""): accepted"); continue }
            XCTAssertEqual(refusal.rawValue, row["code"], row["name"] ?? "")
        }
    }
}

final class MeshInviteTests: XCTestCase {
    func testGivenATokenShouldReadExactly32BytesWithNoStrayBits() {
        XCTAssertEqual(MeshInvite.tokenBytes("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"), Data(0..<32))
        // The last character carries two bits past the 32nd byte; they must be zero.
        XCTAssertNil(MeshInvite.tokenBytes("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh9"))
        XCTAssertNil(MeshInvite.tokenBytes("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8="))
        XCTAssertNil(MeshInvite.tokenBytes(String(repeating: "A", count: 44)))
    }

    func testGivenAddressesShouldSplitHostAndPortLikePuCore() {
        XCTAssertEqual(MeshInvite.host(of: "192.168.1.20:47950")?.host, "192.168.1.20")
        XCTAssertEqual(MeshInvite.host(of: "[fd00::5]:47950")?.host, "fd00::5")
        XCTAssertEqual(MeshInvite.host(of: "hub.example.com:443")?.port, 443)
        for bad in ["fd00::5:47950", "host", "host:0", "host:65536", ":47950", "[fd00::5]47950"] {
            XCTAssertNil(MeshInvite.host(of: bad), bad)
        }
    }

    func testGivenAnInviteShouldDialTheComputersMeshName() {
        XCTAssertEqual(invite().serverName, "\(F.computer).mesh.pu")
    }
}

// MARK: - C17: the join request

final class MeshJoinRequestTests: XCTestCase {
    func testGivenTheDeviceKeyShouldSignTheRequestsCanonicalBytes() throws {
        let signer = try deviceSigner()
        let request = try signer.signedJoinRequest(name: "iphone", issuedAt: 1_797_000_000, nonce: Data(repeating: 7, count: 16))
        XCTAssertEqual(request.memberID, F.device)
        XCTAssertEqual(request.identitySPKI, request.certificateSPKI)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: request.json) as? [String: Any])
        XCTAssertEqual(Set(object.keys), ["request", "sig"])
        let body = try XCTUnwrap(object["request"] as? [String: Any])
        let spki = request.certificateSPKI.base64EncodedString()
        // JCS: members sorted, integers as written, no whitespace (pu-core's MeshJoinRequest::sign).
        let canonical = #"{"issued_at":1797000000,"kind":"device","member_id":"\#(F.device)","name":"iphone","nonce":"BwcHBwcHBwcHBwcHBwcHBw==","spki_der_b64":"\#(spki)"}"#
        XCTAssertEqual(String(decoding: try MeshJSON.canonical(body), as: UTF8.self), canonical)
        XCTAssertTrue(String(decoding: request.json, as: UTF8.self).hasPrefix(#"{"request":\#(canonical),"sig":""#))
        let key = try P256.Signing.PublicKey(derRepresentation: request.certificateSPKI)
        let sig = try P256.Signing.ECDSASignature(derRepresentation: XCTUnwrap(Data(base64Encoded: XCTUnwrap(object["sig"] as? String))))
        XCTAssertTrue(key.isValidSignature(sig, for: Data(canonical.utf8)))
    }

    func testGivenANameThatIsNoRosterNameShouldNotSign() throws {
        XCTAssertThrowsError(try deviceSigner().signedJoinRequest(name: "Jono's iPhone", issuedAt: 0, nonce: Data(count: 16)))
        XCTAssertThrowsError(try deviceSigner().signedJoinRequest(name: "local", issuedAt: 0, nonce: Data(count: 16)))
    }

    func testGivenASecKeyShouldSignThroughSecurity() throws {
        // A software SecKey, created in memory, as the Secure Enclave key is used under outcome A.
        var error: Unmanaged<CFError>?
        let attributes: [String: Any] = [kSecAttrKeyType as String: kSecAttrKeyTypeECSECPrimeRandom, kSecAttrKeySizeInBits as String: 256]
        let secKey = try XCTUnwrap(SecKeyCreateRandomKey(attributes as CFDictionary, &error))
        let key = MeshSecKeyDeviceKey(privateKey: secKey)
        let request = try MeshKeyJoinSigner(key: key).signedJoinRequest(name: "ipad", issuedAt: 1, nonce: Data(count: 16))
        XCTAssertTrue(request.memberID.hasPrefix("d-"))
        XCTAssertEqual(request.certificateSPKI, MeshMemberID.p256SPKI(x963: try key.publicKeyX963()))
        let signature = try key.sign(Data("hello".utf8))
        XCTAssertTrue(try P256.Signing.PublicKey(x963Representation: key.publicKeyX963())
            .isValidSignature(P256.Signing.ECDSASignature(derRepresentation: signature), for: Data("hello".utf8)))
    }

    func testGivenJSONShouldCanonicalizeLikePuCore() throws {
        let value: [String: Any] = ["b": [true, NSNull(), -3], "a": "é\u{1}\"\\\n", "\u{E9}": 1, "A": ["z": 1, "y": 2]]
        XCTAssertEqual(String(decoding: try MeshJSON.canonical(value), as: UTF8.self),
                       #"{"A":{"y":2,"z":1},"a":"é\u0001\"\\\n","b":[true,null,-3],"é":1}"#)
        XCTAssertThrowsError(try MeshJSON.canonical(["x": 1.5]))
        XCTAssertThrowsError(try MeshJSON.canonical(["x": try JSONSerialization.jsonObject(with: Data("[1.0]".utf8))]))
        XCTAssertThrowsError(try MeshJSON.canonical(["x": Int64(1) << 53]))
        XCTAssertNoThrow(try MeshJSON.canonical(["x": (Int64(1) << 53) - 1]))
    }
}

// MARK: - The pu-enroll/1 lines

final class MeshEnrollWireTests: XCTestCase {
    func testGivenTheFirstDialShouldSendTheTokenAndARedialNone() throws {
        let request = MeshSignedJoinRequest(memberID: F.device, certificateSPKI: Data(), identitySPKI: Data(),
                                            json: Data(#"{"request":{"a":1},"sig":"s"}"#.utf8))
        XCTAssertEqual(String(decoding: MeshEnrollWire.enrollLine(token: "tok", request: request), as: UTF8.self),
                       #"{"type":"enroll","token":"tok","request":{"request":{"a":1},"sig":"s"}}"# + "\n")
        XCTAssertEqual(String(decoding: MeshEnrollWire.enrollLine(token: nil, request: request), as: UTF8.self),
                       #"{"type":"enroll","request":{"request":{"a":1},"sig":"s"}}"# + "\n")
    }

    func testGivenTheComputersLinesShouldReadEachMessage() throws {
        func decode(_ text: String) throws -> MeshEnrollWire.Message { try MeshEnrollWire.decode(Data(text.utf8)) }
        XCTAssertEqual(try decode(#"{"type":"join_pending","member_id":"d-x","expires_at":5}"#), .pending(memberID: "d-x", expiresAt: 5))
        XCTAssertEqual(try decode(#"{"type":"join_refused","reason":"token"}"#), .refused(MeshJoinRefusal(reason: "token")))
        XCTAssertEqual(try decode(#"{"type":"join_refused"}"#), .refused(MeshJoinRefusal(reason: nil)))
        XCTAssertEqual(MeshJoinRefusal(reason: "full").known, .full)
        XCTAssertNil(MeshJoinRefusal(reason: "later").known)
        XCTAssertEqual(MeshEnrollWire.receivedLine, Data("{\"type\":\"join_received\"}\n".utf8))
        XCTAssertEqual(try decode(#"{"type":"join_expired"}"#), .expired)
        guard case let .approved(bundle) = try decode(#"{"type":"join_approved","member_cert_pem":"m","root_cert_pem":"r","policy_envelope":{"format":1}}"#)
        else { return XCTFail("not an approval") }
        XCTAssertEqual(bundle.memberCertPEM, "m")
        XCTAssertEqual(bundle.rootCertPEM, "r")
        for bad in [#"{"type":"join_pending","member_id":"d-x","expires_at":1.5}"#, #"{"type":"hello"}"#, "[]", "nope",
                    #"{"type":"join_approved","member_cert_pem":"m","root_cert_pem":"r"}"#] {
            XCTAssertThrowsError(try decode(bad), bad)
        }
    }
}

// MARK: - The pin: the computer's chain and the approval

final class MeshEnrollCertificateTests: XCTestCase {
    func testGivenTheInvitesComputerWithItsRootShouldAcceptIt() throws {
        let member = try MeshCertificates.verifyServer(chain: [F.computerCert, F.root], invite: invite(), now: fixtureNow).get()
        XCTAssertEqual(member.memberID, F.computer)
        XCTAssertEqual(member.kind, .computer)
        XCTAssertEqual(member.meshID, F.meshId)
    }

    func testGivenAChainThePinDoesntMatchShouldRefuseIt() {
        func verify(_ chain: [Data], _ invite: MeshInvite = invite(), now: Int64 = fixtureNow) -> MeshCertificateFailure? {
            if case let .failure(failure) = MeshCertificates.verifyServer(chain: chain, invite: invite, now: now) { return failure }
            return nil
        }
        // The root isn't presented, or another root is.
        XCTAssertEqual(verify([F.computerCert]), .rootNotPresented)
        XCTAssertEqual(verify([F.computerCert, F.otherRoot]), .rootNotPresented)
        XCTAssertEqual(verify([]), .malformed)
        // The pinned root, but the invite names another mesh.
        XCTAssertEqual(verify([F.computerCert, F.root], invite(meshID: F.otherMeshId)), .wrongMesh)
        // Signed by another root.
        guard case .untrusted = verify([F.impostorComputer, F.root]) else { return XCTFail("an impostor was accepted") }
        XCTAssertEqual(verify([F.wrongMeshComputer, F.root]), .notAMember)
        XCTAssertEqual(verify([F.deviceAsServer, F.root]), .wrongComputer)
        XCTAssertEqual(verify([F.computerCert, F.root], invite(computer: "m-aaaaaaaaaaaaaaaa")), .wrongComputer)
        guard case .expired = verify([F.expiredComputer, F.root]) else { return XCTFail("an expired certificate was accepted") }
    }

    func testGivenAClockBehindTheCertificateShouldAllowFiveMinutesOnly() throws {
        let notBefore = try XCTUnwrap(X509(der: F.computerCert)).notBefore
        XCTAssertEqual(notBefore, 1_767_225_600)  // 2026-01-01T00:00:00Z
        let early = invite(now: notBefore - 300)
        XCTAssertNoThrow(try MeshCertificates.verifyServer(chain: [F.computerCert, F.root], invite: early, now: notBefore - 300).get())
        let tooEarly = invite(now: notBefore - 301)
        XCTAssertEqual(MeshCertificates.verifyServer(chain: [F.computerCert, F.root], invite: tooEarly, now: notBefore - 301),
                       .failure(.notYetValid(seconds: 301)))
    }

    func testGivenACertificateShouldReadWhatTheMeshChecks() throws {
        let cert = try XCTUnwrap(X509(der: F.computerCert))
        XCTAssertEqual(cert.commonName, F.computer)
        XCTAssertEqual(cert.uris, ["pu://\(F.meshId)/computer/\(F.computer)"])
        XCTAssertEqual(Set(cert.extendedKeyUsages), ["1.3.6.1.5.5.7.3.1", "1.3.6.1.5.5.7.3.2"])
        XCTAssertEqual(cert.notAfter, 4_922_899_200)  // 2126-01-01T00:00:00Z
        XCTAssertEqual(MeshMemberID.derive(.computer, spki: cert.spki), F.computer)
        XCTAssertNil(X509(der: Data([0x30, 0x03, 0x02, 0x01])))
    }

    func testGivenAnApprovalForThisDeviceShouldAcceptIt() throws {
        let request = try deviceSigner().signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        let bundle = MeshJoinBundle(memberCertPEM: pem(F.deviceCert), rootCertPEM: pem(F.root), policyEnvelope: try envelope())
        let enrollment = try MeshCertificates.verifyBundle(bundle, invite: invite(), request: request, now: fixtureNow).get()
        XCTAssertEqual(enrollment.memberID, F.device)
        XCTAssertEqual(enrollment.meshID, F.meshId)
        XCTAssertEqual(enrollment.policyVersion, 7)
        XCTAssertEqual(enrollment.memberCertDER, F.deviceCert)
        XCTAssertEqual(enrollment.rootCertDER, F.root)
    }

    func testGivenAnApprovalThePinDoesntMatchShouldRefuseIt() throws {
        let request = try deviceSigner().signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        let signed = try envelope()
        func verify(member: Data = F.deviceCert, root: Data = F.root, policy: Data? = nil) throws -> MeshCertificateFailure? {
            let bundle = MeshJoinBundle(memberCertPEM: pem(member), rootCertPEM: pem(root), policyEnvelope: policy ?? signed)
            if case let .failure(failure) = MeshCertificates.verifyBundle(bundle, invite: invite(), request: request, now: fixtureNow) {
                return failure
            }
            return nil
        }
        XCTAssertEqual(try verify(root: F.otherRoot), .rootNotPresented)
        XCTAssertEqual(try verify(member: F.otherDeviceCert), .wrongDevice)
        XCTAssertEqual(try verify(member: F.computerCert), .wrongDevice)
        guard case .policy = try verify(policy: try envelope(signer: F.deviceKey)) else { return XCTFail("a forged policy was accepted") }
        guard case .policy = try verify(policy: try envelope(meshID: F.otherMeshId)) else { return XCTFail("another mesh's policy") }
        guard case .policy = try verify(policy: try envelope(roster: [])) else { return XCTFail("a roster without this device") }
        guard case .policy = try verify(policy: try envelope(revoked: [["id": F.device, "at": 1, "reason": "lost"]])) else { return XCTFail("a revoked device") }
        guard case .policy = try verify(policy: try envelope(deviceCert: F.otherDeviceCert)) else {
            return XCTFail("a roster entry for another certificate")
        }
    }
}

// MARK: - The client: long poll, keep-alives, redial

private nonisolated final class FakeStream: MeshEnrollStream, @unchecked Sendable {
    enum Step { case line(String), closed, silent }
    private let lock = NSLock()
    private var steps: [Step]
    private var waiting: CheckedContinuation<Data?, Error>?
    private(set) var sent: [String] = []
    private(set) var closedByClient = false

    init(_ steps: [Step]) { self.steps = steps }

    func send(_ data: Data) async throws { lock.withLock { sent.append(String(decoding: data, as: UTF8.self)) } }

    func receiveLine() async throws -> Data? {
        let step: Step? = lock.withLock { steps.isEmpty ? nil : steps.removeFirst() }
        switch step {
        case let .line(text): return Data(text.utf8)
        case .closed, nil: return nil
        case .silent:
            return try await withCheckedThrowingContinuation { continuation in
                let closed = lock.withLock { () -> Bool in
                    if closedByClient { return true }
                    waiting = continuation
                    return false
                }
                if closed { continuation.resume(returning: nil) }
            }
        }
    }

    func close() {
        let continuation = lock.withLock { () -> CheckedContinuation<Data?, Error>? in
            closedByClient = true
            defer { waiting = nil }
            return waiting
        }
        continuation?.resume(returning: nil)
    }
}

private nonisolated final class FakeTransport: MeshEnrollTransport, @unchecked Sendable {
    enum Dial { case fail, stream(FakeStream) }
    private let lock = NSLock()
    private var dials: [Dial]
    private(set) var streams: [FakeStream] = []
    init(_ dials: [Dial]) { self.dials = dials }

    func open(invite: MeshInvite, now: Int64) async throws -> any MeshEnrollStream {
        let dial: Dial? = lock.withLock { dials.isEmpty ? nil : dials.removeFirst() }
        guard case let .stream(stream) = dial else { throw NetworkEnrollTransport.Failure.timedOut }
        lock.withLock { streams.append(stream) }
        return stream
    }

    var sent: [String] { lock.withLock { streams.flatMap(\.sent) } }
}

/// Backoff sleeps only move the clock. A keep-alive wait takes 50 ms of real time, so a scripted
/// line always wins it and a silent stream loses it.
private nonisolated final class FakeClock: MeshEnrollClock, @unchecked Sendable {
    private let lock = NSLock()
    private var current: Int64
    private(set) var sleeps: [Double] = []
    init(_ now: Int64) { current = now }
    func now() -> Int64 { lock.withLock { current } }
    func sleep(seconds: Double) async throws {
        if seconds >= 60 {
            try await Task.sleep(nanoseconds: 50_000_000)
        }
        lock.withLock {
            sleeps.append(seconds)
            current += Int64(seconds.rounded(.up))
        }
    }
}

final class MeshEnrollClientTests: XCTestCase {
    private func client(_ transport: FakeTransport, clock: FakeClock = FakeClock(fixtureNow)) throws -> MeshEnrollClient {
        MeshEnrollClient(invite: invite(), name: "iphone", signer: try deviceSigner(), transport: transport, clock: clock)
    }

    private func pending(_ expiresAt: Int64 = fixtureNow + 86_400, member: String = F.device) -> FakeStream.Step {
        .line(#"{"type":"join_pending","member_id":"\#(member)","expires_at":\#(expiresAt)}"#)
    }

    func testGivenAnApprovalAfterARedialShouldResendTheSameRequestWithoutTheToken() async throws {
        let first = FakeStream([pending(), pending(), .closed])
        let second = FakeStream([pending(), .line(try approvedLine(envelope: try envelope()))])
        let transport = FakeTransport([.stream(first), .stream(second)])
        let events = EventLog()
        let outcome = try await client(transport).run(store: { _ in }) { events.append($0) }
        guard case let .approved(enrollment) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(enrollment.memberID, F.device)
        // Two enroll lines, then the acknowledgement once the approval is stored (ruling 30).
        XCTAssertEqual(transport.sent.count, 3)
        XCTAssertEqual(transport.sent.last, "{\"type\":\"join_received\"}\n")
        let firstLine = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(transport.sent[0].utf8)) as? [String: Any])
        let secondLine = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(transport.sent[1].utf8)) as? [String: Any])
        XCTAssertEqual(firstLine["token"] as? String, invite().token)
        XCTAssertNil(secondLine["token"])
        // The request bytes are identical, so the computer finds its pending entry (ruling 22).
        XCTAssertEqual(transport.sent[0].replacingOccurrences(of: #""token":"\#(invite().token)","#, with: ""), transport.sent[1])
        // Every wait shows the same fingerprint, the member ID's first 8 characters (ruling 28).
        XCTAssertEqual(events.values.compactMap { if case let .pending(_, fingerprint) = $0 { fingerprint } else { nil } },
                       Array(repeating: String(F.device.prefix(8)), count: 3))
        XCTAssertEqual(events.values.first, .dialing(redial: false))
        XCTAssertTrue(events.values.contains(.dialing(redial: true)))
    }

    func testGivenSilenceLongerThanAKeepAliveShouldRedial() async throws {
        let first = FakeStream([pending(), .silent])
        let second = FakeStream([.line(#"{"type":"join_refused","reason":"full"}"#)])
        let transport = FakeTransport([.stream(first), .stream(second)])
        let outcome = try await client(transport).run(store: { _ in })
        XCTAssertEqual(outcome, .refused(MeshJoinRefusal(reason: "full")))
        XCTAssertTrue(first.closedByClient)
        XCTAssertEqual(transport.streams.count, 2)
    }

    func testGivenRoutesThatFailBeforeTheTokenIsSentShouldRetryWithTheToken() async throws {
        let stream = FakeStream([.line(#"{"type":"join_expired"}"#)])
        let transport = FakeTransport([.fail, .fail, .stream(stream)])
        let clock = FakeClock(fixtureNow)
        let outcome = try await client(transport, clock: clock).run(store: { _ in })
        XCTAssertEqual(outcome, .expired)
        XCTAssertNotNil(try XCTUnwrap(JSONSerialization.jsonObject(with: Data(stream.sent[0].utf8)) as? [String: Any])["token"])
        // MACH-016's backoff with equal jitter: 0.5–1 s, then 1–2 s.
        XCTAssertEqual(clock.sleeps.count, 2)
        XCTAssertTrue((0.5...1).contains(clock.sleeps[0]) && (1...2).contains(clock.sleeps[1]), "\(clock.sleeps)")
    }

    func testGivenNoRouteBeforeTheInviteExpiresShouldGiveUp() async throws {
        let transport = FakeTransport(Array(repeating: .fail, count: 100))
        do {
            _ = try await client(transport).run(store: { _ in })
            XCTFail("an unreachable computer enrolled")
        } catch let failure as MeshEnrollClient.Failure {
            guard case .unreachable = failure else { return XCTFail("\(failure)") }
        }
    }

    func testGivenAPendingEntryThatExpiresShouldEndExpired() async throws {
        // The computer keeps the entry until fixtureNow + 20; the device keeps redialling until then.
        let streams = (0..<30).map { _ in FakeTransport.Dial.stream(FakeStream([pending(fixtureNow + 20), .closed])) }
        let transport = FakeTransport(streams)
        let clock = FakeClock(fixtureNow)
        let outcome = try await client(transport, clock: clock).run(store: { _ in })
        XCTAssertEqual(outcome, .expired)
        XCTAssertGreaterThan(transport.streams.count, 1)
        // It stops at the computer's expiry, not after the default 24 hours.
        XCTAssertLessThan(clock.now(), fixtureNow + 60)
    }

    func testGivenAPendingLineForAnotherDeviceShouldStop() async throws {
        let transport = FakeTransport([.stream(FakeStream([pending(member: F.otherDevice)]))])
        do {
            _ = try await client(transport).run(store: { _ in })
            XCTFail("accepted another device's entry")
        } catch let failure as MeshEnrollClient.Failure {
            guard case .protocolError = failure else { return XCTFail("\(failure)") }
        }
    }

    func testGivenAnApprovalShouldAcknowledgeItOnlyOnceStored() async throws {
        let stream = FakeStream([pending(), .line(try approvedLine(envelope: try envelope()))])
        let transport = FakeTransport([.stream(stream)])
        let stored = EnrollmentLog()
        let outcome = try await client(transport).run(store: { enrollment in
            // Nothing is acknowledged before the store returns.
            XCTAssertEqual(stream.sent.count, 1)
            stored.append(enrollment)
        })
        guard case let .approved(enrollment) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(stored.values, [enrollment])
        XCTAssertEqual(stream.sent.count, 2)
        XCTAssertEqual(stream.sent.last, String(decoding: MeshEnrollWire.receivedLine, as: UTF8.self))
    }

    func testGivenAnApprovalThatCannotBeStoredShouldNotAcknowledgeIt() async throws {
        struct KeychainFull: Error {}
        let stream = FakeStream([pending(), .line(try approvedLine(envelope: try envelope()))])
        let transport = FakeTransport([.stream(stream)])
        do {
            _ = try await client(transport).run(store: { _ in throw KeychainFull() })
            XCTFail("an unstored approval was reported")
        } catch let failure as MeshEnrollClient.Failure {
            guard case .store = failure else { return XCTFail("\(failure)") }
        }
        // Unacknowledged, the computer keeps the bundle for a redial (ruling 30).
        XCTAssertEqual(stream.sent.count, 1)
        XCTAssertFalse(stream.sent.contains { $0.contains("join_received") })
    }

    func testGivenTheInviteWasAlreadyUsedShouldSaySoAndAskForTheOtherJoinToBeRefused() async throws {
        let transport = FakeTransport([.stream(FakeStream([.line(#"{"type":"join_refused","reason":"token"}"#)]))])
        let outcome = try await client(transport).run(store: { _ in XCTFail("stored a refusal") })
        guard case let .refused(refusal) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(refusal.known, .token)
        XCTAssertTrue(refusal.message.hasPrefix("Someone else used this invite."), refusal.message)
        XCTAssertTrue(refusal.message.contains("refuse the other pending join"), refusal.message)
    }

    func testGivenAnApprovalThatFailsThePinShouldStop() async throws {
        let forged = try approvedLine(envelope: try envelope(signer: F.deviceKey))
        let transport = FakeTransport([.stream(FakeStream([pending(), .line(forged)]))])
        do {
            _ = try await client(transport).run(store: { _ in })
            XCTFail("a forged approval was stored")
        } catch let failure as MeshEnrollClient.Failure {
            guard case .bundle(.policy) = failure else { return XCTFail("\(failure)") }
        }
    }
}

private nonisolated final class EnrollmentLog: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: [MeshEnrollment] = []
    var values: [MeshEnrollment] { lock.withLock { stored } }
    func append(_ enrollment: MeshEnrollment) { lock.withLock { stored.append(enrollment) } }
}

private nonisolated final class EventLog: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: [MeshEnrollClient.Event] = []
    var values: [MeshEnrollClient.Event] { lock.withLock { stored } }
    func append(_ event: MeshEnrollClient.Event) { lock.withLock { stored.append(event) } }
}

// MARK: - Network.framework, over loopback

/// A computer's `pu-enroll/1` side, as small as the device needs: TLS 1.3 with the given identity
/// and chain, ALPN as given; it answers each enroll line with `join_pending` then `reply`.
private nonisolated final class LoopbackEnrollServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "pu.test.enroll.server")
    private let reply: String
    private let lock = NSLock()
    private var received: [String] = []
    var lines: [String] { lock.withLock { received } }

    init(identity p12: Data, alpn: String = MeshEnrollWire.alpn, reply: String) throws {
        self.reply = reply
        var options: [String: Any] = [kSecImportExportPassphrase as String: "pu"]
        if #available(iOS 18, macOS 15, *) { options[kSecImportToMemoryOnly as String] = true }
        var items: CFArray?
        let status = SecPKCS12Import(p12 as CFData, options as CFDictionary, &items)
        guard status == errSecSuccess, let first = (items as? [[String: Any]])?.first,
              let identityRef = first[kSecImportItemIdentity as String],
              let chain = first[kSecImportItemCertChain as String] as? [SecCertificate]
        else { throw NSError(domain: "p12", code: Int(status)) }
        let identity = identityRef as! SecIdentity
        let tls = NWProtocolTLS.Options()
        let secOptions = tls.securityProtocolOptions
        sec_protocol_options_set_min_tls_protocol_version(secOptions, .TLSv13)
        sec_protocol_options_add_tls_application_protocol(secOptions, alpn)
        // The leaf and then the root, as the computer's enrol config sends them.
        let extra = chain.filter { SecCertificateCopyData($0) as Data != Self.leafData(identity) }
        sec_protocol_options_set_local_identity(secOptions, sec_identity_create_with_certificates(identity, extra as CFArray)!)
        listener = try NWListener(using: NWParameters(tls: tls), on: .any)
    }

    private static func leafData(_ identity: SecIdentity) -> Data? {
        var cert: SecCertificate?
        SecIdentityCopyCertificate(identity, &cert)
        return cert.map { SecCertificateCopyData($0) as Data }
    }

    func start() async throws -> UInt16 {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<UInt16, Error>) in
            let once = OnceFlag()
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready: if once.take() { continuation.resume(returning: listener.port!.rawValue) }
                case let .failed(error): if once.take() { continuation.resume(throwing: error) }
                default: break
                }
            }
            listener.newConnectionHandler = { [self] connection in serve(connection) }
            listener.start(queue: queue)
        }
    }

    private func serve(_ connection: NWConnection) {
        connection.start(queue: queue)
        var buffer = Data()
        func read() {
            connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { [self] content, _, done, error in
                if let content { buffer.append(content) }
                if let newline = buffer.firstIndex(of: 0x0A) {
                    lock.withLock { received.append(String(decoding: buffer[..<newline], as: UTF8.self)) }
                    let pending = #"{"type":"join_pending","member_id":"\#(F.device)","expires_at":\#(fixtureNow + 86_400)}"#
                    connection.send(content: Data((pending + "\n" + reply + "\n").utf8), completion: .contentProcessed { _ in })
                    return
                }
                if error == nil && !done { read() }
            }
        }
        read()
    }

    func stop() { listener.cancel() }
}

private nonisolated final class OnceFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var taken = false
    func take() -> Bool { lock.withLock { defer { taken = true }; return !taken } }
}

/// The real clock, but with the invite's time: the fixture certificates are checked at
/// `fixtureNow` while backoff and keep-alives run in real time.
private nonisolated struct FixtureClock: MeshEnrollClock {
    func now() -> Int64 { fixtureNow }
    func sleep(seconds: Double) async throws { try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000)) }
}

final class MeshEnrollNetworkTests: XCTestCase {
    func testGivenTheInvitesComputerOverLoopbackShouldEnrollOverTLS13() async throws {
        let server = try LoopbackEnrollServer(identity: F.computerIdentity, reply: try approvedLine(envelope: try envelope()))
        defer { server.stop() }
        let port = try await server.start()
        let client = MeshEnrollClient(invite: invite(endpoints: ["127.0.0.1:\(port)"]), name: "iphone",
                                      signer: try deviceSigner(), clock: FixtureClock())
        let outcome = try await client.run(store: { _ in })
        guard case let .approved(enrollment) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(enrollment.memberID, F.device)
        let line = try XCTUnwrap(server.lines.first)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any])
        XCTAssertEqual(object["type"] as? String, "enroll")
        XCTAssertEqual(object["token"] as? String, invite().token)
    }

    func testGivenOnlyAHubRouteShouldEnrollThroughIt() async throws {
        let server = try LoopbackEnrollServer(identity: F.computerIdentity, reply: #"{"type":"join_refused","reason":"name"}"#)
        defer { server.stop() }
        let port = try await server.start()
        let client = MeshEnrollClient(invite: invite(endpoints: [], hub: ["127.0.0.1:\(port)"]), name: "iphone",
                                      signer: try deviceSigner(), clock: FixtureClock())
        let outcome = try await client.run(store: { _ in })
        XCTAssertEqual(outcome, .refused(MeshJoinRefusal(reason: "name")))
    }

    func testGivenAComputerThePinDoesntMatchShouldRefuseItInTheHandshake() async throws {
        // The impostor presents its own root, so the pin finds no root at all; the unit tests cover an
        // impostor leaf beside the real root.
        for (identity, expected) in [(F.impostorIdentity, "rootNotPresented"), (F.wrongMeshIdentity, "notAMember"),
                                     (F.deviceServerIdentity, "wrongComputer")] {
            let server = try LoopbackEnrollServer(identity: identity, reply: #"{"type":"join_expired"}"#)
            defer { server.stop() }
            let port = try await server.start()
            do {
                _ = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:\(port)"]), now: fixtureNow)
                XCTFail("\(expected): the handshake completed")
            } catch let NetworkEnrollTransport.Failure.refusedIdentity(failure) {
                XCTAssertTrue(String(describing: failure).hasPrefix(expected), "\(failure)")
            }
            XCTAssertTrue(server.lines.isEmpty, "\(expected): the device sent its request")
        }
    }

    func testGivenAComputerWithoutPuEnrollShouldFailTheHandshake() async throws {
        let server = try LoopbackEnrollServer(identity: F.computerIdentity, alpn: "pu-peer/1", reply: #"{"type":"join_expired"}"#)
        defer { server.stop() }
        let port = try await server.start()
        do {
            _ = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:\(port)"]), now: fixtureNow)
            XCTFail("a computer without pu-enroll/1 was accepted")
        } catch is NetworkEnrollTransport.Failure {}
        XCTAssertTrue(server.lines.isEmpty)
    }
}
