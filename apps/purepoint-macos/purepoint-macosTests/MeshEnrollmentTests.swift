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

/// A policy envelope signed by the fixture computer, an admin (C19, MESH-ISSUE.23), listing the
/// fixture device unless told otherwise.
private func envelope(meshID: String = F.meshId, roster: [[String: Any]]? = nil, revoked: [[String: Any]] = [],
                      signer: Data = F.computerKey, setKey: Data = F.recoveryKey, epoch: Int = 1,
                      deviceCert: Data = F.deviceCert) throws -> Data {
    let serial = try XCTUnwrap(X509(der: deviceCert)).serialHex
    let policy: [String: Any] = [
        "mesh_id": meshID, "name": "home", "version": 7, "issued_at": 1_796_000_000, "admin_epoch": epoch, "hub": NSNull(),
        "revoked": revoked, "grants": [], "members": roster ?? [
            ["id": F.computer, "kind": "computer", "name": "studio", "cert_serial": "01", "admin": true],
            ["id": F.device, "kind": "device", "name": "iphone", "cert_serial": serial, "admin": false],
        ],
    ]
    return try F.envelope(policy: policy, signerKey: signer, setKey: setKey)
}

private func approvedLine(member: Data = F.deviceCert, root: Data = F.root, envelope: Data) throws -> String {
    let object: [String: Any] = [
        "type": "join_approved", "member_cert_pem": pem(member), "root_cert_pem": pem(root),
        "policy_envelope": try JSONSerialization.jsonObject(with: envelope),
    ]
    return String(decoding: try JSONSerialization.data(withJSONObject: object), as: UTF8.self)
}

// MARK: - Admins another admin made: the shared policies

/// docs/reference/fixtures/mesh-admins/policies.json, also loaded by pu-core's admin tests.
final class MeshAdminFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-admins/policies.json")

    private func fixture(_ list: String) throws -> [[String: Any]] {
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        let fixture = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: Self.fixtureURL)) as? [String: Any])
        return try XCTUnwrap(fixture[list] as? [[String: Any]])
    }

    func testGivenOnePolicyAfterAnotherShouldHoldWhatTheDaemonHolds() throws {
        let stories = try fixture("stories")
        XCTAssertGreaterThan(stories.count, 10)
        for story in stories {
            let name = try XCTUnwrap(story["name"] as? String)
            let meshID = try XCTUnwrap(story["mesh_id"] as? String)
            let root = try XCTUnwrap((story["root_cert_der_b64"] as? String).flatMap { Data(base64Encoded: $0) })
            let cert = try XCTUnwrap((story["device_cert_der_b64"] as? String).flatMap { Data(base64Encoded: $0) })
            let now = try XCTUnwrap(story["now"] as? NSNumber).int64Value
            let steps = try XCTUnwrap(story["steps"] as? [[String: Any]])
            let member = try MeshCertificates.verifySessionMember(root: root, member: cert, meshID: meshID, now: now).get()
            var held: MeshMembership?
            for (index, step) in steps.enumerated() {
                let envelope = try JSONSerialization.data(withJSONObject: XCTUnwrap(step["envelope"]))
                let taken: Bool
                if let known = held {
                    let next = try? known.adopting(policy: envelope, now: now).get()
                    taken = next != nil
                    held = next ?? known
                } else {
                    let rank = try MeshCertificates.verifyPolicy(envelope, rootDER: root, meshID: meshID, member: member).get()
                    let enrollment = MeshEnrollment(meshID: meshID, memberID: member.memberID, memberCertDER: cert,
                                                    rootCertDER: root, policyEnvelope: envelope, policy: rank)
                    let invite = MeshInvite(meshID: meshID, rootSHA256: "", computer: "m-x", name: "x", endpoints: [], hub: [],
                                            token: "", expiresAt: 0)
                    held = MeshMembership(enrollment: enrollment, invite: invite)
                    taken = true
                }
                XCTAssertEqual(taken, step["taken"] as? Bool, "\(name), step \(index)")
                XCTAssertEqual(held?.trust.revokedMembers, Set(try XCTUnwrap(step["removed"] as? [String])), "\(name), step \(index)")
                XCTAssertEqual(held?.trust.revokedSerials, Set(try XCTUnwrap(step["removed_certificates"] as? [String])),
                               "\(name), step \(index)")
            }
        }
    }

    func testGivenTheSharedPoliciesShouldJudgeEachAsTheDaemonDoes() throws {
        let cases = try fixture("policies")
        XCTAssertGreaterThan(cases.count, 30)
        for entry in cases {
            let name = try XCTUnwrap(entry["name"] as? String)
            let meshID = try XCTUnwrap(entry["mesh_id"] as? String)
            let device = try XCTUnwrap(entry["device"] as? [String: String])
            let envelope = try XCTUnwrap(entry["envelope"] as? [String: Any])
            let member = MeshMemberCertificate(memberID: try XCTUnwrap(device["id"]), kind: .device, meshID: meshID,
                                               serial: try XCTUnwrap(device["cert_serial"]), spki: Data(), notBefore: 0,
                                               notAfter: 0, enclaveSPKI: nil)
            let root = try XCTUnwrap((entry["root_cert_der_b64"] as? String).flatMap { Data(base64Encoded: $0) })
            let verdict = MeshCertificates.verifyPolicy(try JSONSerialization.data(withJSONObject: envelope), rootDER: root,
                                                        meshID: meshID, member: member)
            if entry["admins"] is [String] {
                XCTAssertNoThrow(try verdict.get(), name)
            } else {
                XCTAssertThrowsError(try verdict.get(), "\(name) was accepted")
            }
        }
    }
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
        // Ports are ASCII digits only: `UInt16` alone reads "+80", and Unicode digits are not ports.
        for bad in ["fd00::5:47950", "host", "host:0", "host:65536", ":47950", "[fd00::5]47950", "host:+80", "host:-1",
                    "host:８０", "host:٨٠", "host:", "[fd00::5]:", "host:000000080"] {
            XCTAssertNil(MeshInvite.host(of: bad), bad)
        }
    }

    func testGivenOutOfRangeIntegersShouldRefuseTheInviteRatherThanWrapThem() {
        let base = invite().encode()
        for (field, value, expected) in [
            ("\"version\":1", "\"version\":4294967296", MeshInvite.Refusal.malformed),
            ("\"version\":1", "\"version\":18446744073709551617", .malformed),
            ("\"version\":1", "\"version\":1.0", .malformed),
            ("\"expires_at\":\(fixtureNow + 120)", "\"expires_at\":9223372036854775808", .malformed),
            ("\"expires_at\":\(fixtureNow + 120)", "\"expires_at\":18446744073709551615", .malformed),
            ("\"expires_at\":\(fixtureNow + 120)", "\"expires_at\":-9223372036854775808", .malformed),
            ("\"expires_at\":\(fixtureNow + 120)", "\"expires_at\":9223372036854775807", .expired),
        ] {
            let payload = base.replacingOccurrences(of: field, with: value)
            XCTAssertNotEqual(payload, base)
            XCTAssertEqual(MeshInvite.parse(payload, now: fixtureNow), .failure(expected), value)
        }
    }

    /// Fuzz-style: thousands of seeded mutations of a valid payload are each refused or read, never a crash.
    func testGivenMutatedInvitesShouldNeverCrash() {
        var random = SeededRandom(seed: 46)
        let base = Array(invite().encode().utf8)
        for _ in 0..<4_000 {
            let mutated = random.mutate(base)
            _ = MeshInvite.parse(String(decoding: mutated, as: UTF8.self), now: fixtureNow)
            _ = MeshInvite.restore(String(decoding: mutated, as: UTF8.self))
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
        XCTAssertEqual(Set(object.keys), ["request", "sig", "features"])
        XCTAssertEqual(object["features"] as? [String], ["admins_added"])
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

// MARK: - Ruling 32: the redial hint

final class MeshRedialHintTests: XCTestCase {
    /// The point guard's vector (MESH-ISSUE.65): the token's 32 decoded bytes are hashed.
    static let vector = (token: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", hint: "fbMSn6hhJ3b_D3rMA-8vJ7")

    /// The mesh lane's vectors (pu_core::mesh::invite::redial_hint), also in the shared fixture.
    static let vectors = [
        ("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", "Q3evLlANdtas9gg9VmvFCY"),
        ("AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8", "fbMSn6hhJ3b_D3rMA-8vJ7"),
        ("__________________________________________8", "HMLPXzBvMsP6R-Q5uCDXSc"),
    ]

    /// The shared table pu-core tests too (MESH-ISSUE.65, #584).
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()  // purepoint-macosTests
        .deletingLastPathComponent()  // purepoint-macos
        .deletingLastPathComponent()  // apps
        .deletingLastPathComponent()  // repository root
        .appendingPathComponent("docs/reference/fixtures/mesh-invite/redial.json")

    func testGivenTheVectorShouldDeriveTheSameHintFromTheDecodedToken() {
        XCTAssertEqual(MeshEnrollWire.redialHint(token: Self.vector.token), Self.vector.hint)
        XCTAssertEqual(MeshEnrollWire.redialALPN(hint: Self.vector.hint), "pu-redial/" + Self.vector.hint)
        for (token, hint) in Self.vectors {
            XCTAssertEqual(MeshEnrollWire.redialHint(token: token), hint, token)
        }
        // Not a token: no hint, so never a redial ALPN.
        for token in ["tok", "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=", "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHg"] {
            XCTAssertNil(MeshEnrollWire.redialHint(token: token), token)
        }
    }

    func testGivenTheSharedFixtureShouldDeriveEachHint() throws {
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: Self.fixtureURL)) as? [String: Any])
        let cases = try XCTUnwrap(object["cases"] as? [[String: Any]])
        XCTAssertFalse(cases.isEmpty)
        for row in cases {
            let name = row["name"] as? String ?? "?"
            let token = try XCTUnwrap(row["token"] as? String, name), hint = try XCTUnwrap(row["hint"] as? String, name)
            XCTAssertEqual(MeshEnrollWire.redialHint(token: token), hint, name)
            // The redial's second ALPN entry, after pu-enroll/1.
            XCTAssertEqual(row["alpn"] as? String, MeshEnrollWire.redialALPN(hint: hint), name)
        }
        // Tokens that give no hint.
        let refused = try XCTUnwrap(object["refused"] as? [[String: Any]])
        XCTAssertFalse(refused.isEmpty)
        for row in refused {
            XCTAssertNil(MeshEnrollWire.redialHint(token: try XCTUnwrap(row["token"] as? String)), row["name"] as? String ?? "?")
        }
    }

    func testGivenAnyTokenShouldGive22Base64URLCharacters() {
        var random = SeededRandom(seed: 32)
        let alphabet = Set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_")
        for _ in 0..<500 {
            let bytes = (0..<32).map { _ in UInt8.random(in: 0...255, using: &random) }
            let token = Data(bytes).base64EncodedString().replacingOccurrences(of: "+", with: "-")
                .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
            let hint = try? XCTUnwrap(MeshEnrollWire.redialHint(token: token))
            XCTAssertEqual(hint?.count, 22)
            XCTAssertTrue(hint?.allSatisfy(alphabet.contains) == true, hint ?? token)
        }
    }
}

// MARK: - Review #5 and #6: wire and certificate data never trap

final class MeshUntrustedInputTests: XCTestCase {
    private func number(_ text: String) throws -> Any {
        try XCTUnwrap(JSONSerialization.jsonObject(with: Data("[\(text)]".utf8)) as? [Any]).first as Any
    }

    func testGivenJSONNumbersShouldReadOnlyExactInt64Integers() throws {
        for (text, expected) in [("42", Int64(42)), ("-7", -7), ("9223372036854775807", .max), ("-9223372036854775808", .min)] {
            XCTAssertEqual(MeshJSON.integer(try number(text)), expected, text)
        }
        // 2^63 and 2^64 − 1 are unsigned to JSONSerialization; `int64Value` would wrap them to
        // Int64.min and −1. Past 64 bits it is an NSDecimalNumber.
        for text in ["9223372036854775808", "18446744073709551615", "18446744073709551616", "1.0", "1e3", "0.5",
                     "true", "false", "\"1\"", "null"] {
            XCTAssertNil(MeshJSON.integer(try number(text)), text)
        }
    }

    func testGivenIntegersPastJCSsRangeShouldFailClosedRatherThanTrap() throws {
        for text in ["-9223372036854775808", "9223372036854775808", "18446744073709551615", "18446744073709551616",
                     "9007199254740992", "-9007199254740992", "1.0", "1e3"] {
            XCTAssertThrowsError(try MeshJSON.canonical(["n": try number(text)]), text) { error in
                XCTAssertEqual(error as? MeshJSON.Failure, .number, text)
            }
        }
        XCTAssertEqual(String(decoding: try MeshJSON.canonical(["n": try number("9007199254740991")]), as: UTF8.self),
                       #"{"n":9007199254740991}"#)
        XCTAssertEqual(String(decoding: try MeshJSON.canonical(["n": try number("-9007199254740991")]), as: UTF8.self),
                       #"{"n":-9007199254740991}"#)
    }

    func testGivenAnApprovalWhosePolicyHoldsInt64MinShouldRefuseIt() throws {
        let request = try deviceSigner().signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        for huge in ["-9223372036854775808", "9223372036854775808", "18446744073709551615"] {
            let text = String(decoding: try envelope(), as: UTF8.self)
            let forged = text.replacingOccurrences(of: #""version":7"#, with: #""version":\#(huge)"#)
            XCTAssertNotEqual(forged, text)
            let line = try approvedLine(envelope: Data(forged.utf8))
            guard case let .approved(bundle) = try MeshEnrollWire.decode(Data(line.utf8)) else { return XCTFail(huge) }
            guard case .failure(.policy) = MeshCertificates.verifyBundle(bundle, invite: invite(), request: request, now: fixtureNow)
            else { return XCTFail("\(huge): accepted") }
        }
    }

    func testGivenOutOfRangeKeepAliveExpiriesShouldBreakTheProtocolNotWrap() {
        for value in ["9223372036854775808", "18446744073709551615", "1.5", "1e3", "true", "\"1\""] {
            let line = #"{"type":"join_pending","member_id":"d-x","expires_at":\#(value)}"#
            XCTAssertThrowsError(try MeshEnrollWire.decode(Data(line.utf8)), value)
        }
    }

    func testGivenCertificateTimesInUnicodeDigitsShouldRefuseThemRatherThanCrash() {
        XCTAssertEqual(X509(der: certificate(notBefore: (0x17, "260101000000Z"), notAfter: (0x18, "21260101000000Z")))?.notBefore,
                       1_767_225_600)
        XCTAssertEqual(X509(der: certificate(notBefore: (0x17, "491231235959Z"), notAfter: (0x17, "500101000000Z")))?.notAfter,
                       -631_152_000)
        for (tag, time) in [(UInt8(0x17), "２60101000000Z"), (0x17, "٢٦0101000000Z"), (0x17, "²60101000000Z"),
                            (0x17, "½60101000000Z"), (0x18, "２０２６0101000000Z"), (0x18, "2026010100000٠Z"),
                            (0x17, "261301000000Z"), (0x17, "260132000000Z"), (0x17, "260431000000Z"), (0x17, "260101240000Z"),
                            (0x17, "26010100000Z"), (0x17, "2601010000000"), (0x17, "+60101000000Z"), (0x17, " 60101000000Z"),
                            (0x18, "260101000000Z"), (0x17, ""), (0x17, "Z")] {
            XCTAssertNil(X509(der: certificate(notBefore: (tag, time), notAfter: (0x18, "21260101000000Z"))), time)
            XCTAssertNil(X509(der: certificate(notBefore: (0x17, "260101000000Z"), notAfter: (tag, time))), time)
        }
    }

    func testGivenAnApprovalWithAUnicodeDigitInItsCertificateShouldRefuseIt() throws {
        let request = try deviceSigner().signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        let crafted = certificate(notBefore: (0x17, "２60101000000Z"), notAfter: (0x18, "21260101000000Z"))
        let line = try approvedLine(member: crafted, envelope: try envelope())
        guard case let .approved(bundle) = try MeshEnrollWire.decode(Data(line.utf8)) else { return XCTFail() }
        guard case .failure = MeshCertificates.verifyBundle(bundle, invite: invite(), request: request, now: fixtureNow) else {
            return XCTFail("a crafted certificate was accepted")
        }
        XCTAssertEqual(MeshCertificates.verifyServer(chain: [crafted, F.root], invite: invite(), now: fixtureNow), .failure(.malformed))
    }

    /// Fuzz-style: seeded mutations of every fixture certificate (flipped, cut, grown, given Unicode
    /// digits or long-form lengths) are each read or refused, never a crash, on both paths that see
    /// a computer's certificates before SecTrust does.
    func testGivenMutatedCertificatesShouldNeverCrash() throws {
        var random = SeededRandom(seed: 47)
        let request = try deviceSigner().signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        let envelope = try envelope()
        for (index, original) in [F.deviceCert, F.computerCert, F.root, F.expiredComputer].enumerated() {
            let bytes = Array(original)
            for round in 0..<3_000 {
                let mutated = Data(random.mutate(bytes))
                _ = X509(der: mutated)
                // SecTrust is slower; one in twenty goes through the full checks.
                guard round % 20 == index else { continue }
                _ = MeshCertificates.verifyServer(chain: [mutated, F.root], invite: invite(), now: fixtureNow)
                let line = try approvedLine(member: mutated, envelope: envelope)
                if case let .approved(bundle) = try MeshEnrollWire.decode(Data(line.utf8)) {
                    _ = MeshCertificates.verifyBundle(bundle, invite: invite(), request: request, now: fixtureNow)
                }
            }
        }
    }

    /// Fuzz-style: seeded mutations of every line the computer can send.
    func testGivenMutatedLinesShouldNeverCrash() throws {
        var random = SeededRandom(seed: 48)
        let lines = [
            #"{"type":"join_pending","member_id":"\#(F.device)","expires_at":1797086400}"#,
            #"{"type":"join_refused","reason":"token"}"#, #"{"type":"join_expired"}"#,
            try approvedLine(envelope: try envelope()),
        ].map { Array($0.utf8) }
        for line in lines {
            for _ in 0..<2_000 {
                let mutated = Data(random.mutate(line))
                if let value = try? JSONSerialization.jsonObject(with: mutated, options: [.fragmentsAllowed]) {
                    _ = try? MeshJSON.canonical(value)
                }
                _ = try? MeshEnrollWire.decode(mutated)
            }
        }
    }
}

/// A minimal certificate around the given validity, as X509 reads it (no signature checked).
private func certificate(notBefore: (UInt8, String), notAfter: (UInt8, String)) -> Data {
    func tlv(_ tag: UInt8, _ body: [UInt8]) -> [UInt8] {
        let length: [UInt8] = body.count < 0x80 ? [UInt8(body.count)]
            : body.count < 0x100 ? [0x81, UInt8(body.count)] : [0x82, UInt8(body.count >> 8), UInt8(body.count & 0xFF)]
        return [tag] + length + body
    }
    let validity = tlv(0x30, tlv(notBefore.0, Array(notBefore.1.utf8)) + tlv(notAfter.0, Array(notAfter.1.utf8)))
    let tbs = tlv(0x30, tlv(0x02, [1]) + tlv(0x30, []) + tlv(0x30, []) + validity + tlv(0x30, []) + tlv(0x30, []))
    return Data(tlv(0x30, tbs + tlv(0x30, []) + tlv(0x03, [0])))
}

/// SplitMix64, so a fuzz failure replays from its seed.
private struct SeededRandom: RandomNumberGenerator {
    private var state: UInt64
    init(seed: UInt64) { state = seed }

    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }

    mutating func below(_ bound: Int) -> Int { bound <= 0 ? 0 : Int(next() % UInt64(bound)) }

    /// One to three edits: a flipped bit, a byte set to an edge value, a cut, a duplicated run, or
    /// inserted bytes (Unicode digits, long-form DER lengths, out-of-range JSON integers).
    mutating func mutate(_ input: [UInt8]) -> [UInt8] {
        var bytes = input
        let insertions: [[UInt8]] = [Array("２".utf8), Array("٣".utf8), Array("²".utf8), [0x84, 0xFF, 0xFF, 0xFF, 0xFF],
                                     [0x88, 0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF], Array("9223372036854775808".utf8),
                                     Array("-9223372036854775808".utf8), Array("18446744073709551616".utf8), Array("1e400".utf8)]
        for _ in 0...below(3) {
            let at = below(bytes.count)
            switch below(5) {
            case 0 where !bytes.isEmpty: bytes[at] ^= UInt8(1 << below(8))
            case 1 where !bytes.isEmpty: bytes[at] = [0x00, 0x7F, 0x80, 0xFF][below(4)]
            case 2: bytes = Array(bytes.prefix(at))
            case 3 where !bytes.isEmpty:
                let end = min(bytes.count, at + 1 + below(16))
                bytes.insert(contentsOf: bytes[at..<end], at: at)
            default: bytes.insert(contentsOf: insertions[below(insertions.count)], at: at)
            }
        }
        return bytes
    }
}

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
        XCTAssertEqual(enrollment.policy, MeshPolicyRank(adminEpoch: 1, version: 7))
        XCTAssertEqual(enrollment.memberCertDER, F.deviceCert)
        XCTAssertEqual(enrollment.rootCertDER, F.root)
        XCTAssertEqual(MeshCertificates.recoverySPKI(rootDER: F.root, meshID: F.meshId),
                       try P256.Signing.PrivateKey(rawRepresentation: F.recoveryKey).publicKey.derRepresentation)
        XCTAssertNil(MeshCertificates.recoverySPKI(rootDER: F.otherRoot, meshID: F.otherMeshId), "a root without a recovery key")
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
        guard case .policy = try verify(policy: try envelope(setKey: F.rootKey)) else {
            return XCTFail("an admin set the recovery key didn't sign")
        }
        guard case .policy = try verify(policy: try envelope(epoch: 2)) else { return XCTFail("a policy under another admin set") }
        guard case .policy = try verify(policy: try envelope(roster: [
            ["id": F.computer, "kind": "computer", "name": "studio", "cert_serial": "01", "admin": false],
            ["id": F.device, "kind": "device", "name": "iphone", "cert_serial": try XCTUnwrap(X509(der: F.deviceCert)).serialHex,
             "admin": false],
        ])) else { return XCTFail("a roster whose admins are not the admin set's") }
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
    /// Every send reports an error after its bytes left, as a reset just after the write would.
    var failSends = false
    var route: String? = "192.168.1.20:47950"

    init(_ steps: [Step]) { self.steps = steps }

    func send(_ data: Data) async throws {
        lock.withLock { sent.append(String(decoding: data, as: UTF8.self)) }
        if failSends { throw NWError.posix(.ECONNRESET) }
    }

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
    /// `notHeld`: the computer refuses `pu-enroll/1` to a hinted redial (ruling 32).
    enum Dial { case fail, notHeld, stream(FakeStream) }
    private let lock = NSLock()
    private var dials: [Dial]
    private(set) var streams: [FakeStream] = []
    /// The redial hint each dial offered (nil on a first attempt), and the route it put first.
    private(set) var hints: [String?] = []
    private(set) var preferred: [String?] = []
    init(_ dials: [Dial]) { self.dials = dials }

    func open(invite: MeshInvite, now: Int64, redialHint: String?, preferredRoute: String?) async throws -> any MeshEnrollStream {
        lock.withLock {
            hints.append(redialHint)
            preferred.append(preferredRoute)
        }
        let dial: Dial? = lock.withLock { dials.isEmpty ? nil : dials.removeFirst() }
        // As the real transport: only a hinted redial can tell "not held" from any other refusal.
        if case .notHeld = dial { throw redialHint == nil ? NetworkEnrollTransport.Failure.timedOut : .notHeld }
        guard case let .stream(stream) = dial else { throw NetworkEnrollTransport.Failure.timedOut }
        lock.withLock { streams.append(stream) }
        return stream
    }

    var sent: [String] { lock.withLock { streams.flatMap(\.sent) } }
}

/// Backoff sleeps only move the clock. A keep-alive wait takes 50 ms of real time, so a scripted
/// line always wins it and a silent stream loses it.
private nonisolated final class EnrollFakeClock: MeshEnrollClock, @unchecked Sendable {
    private let lock = NSLock()
    private var current: Int64
    private(set) var sleeps: [Double] = []
    private let keepAlivesHang: Bool
    init(_ now: Int64, keepAlivesHang: Bool = false) {
        current = now
        self.keepAlivesHang = keepAlivesHang
    }
    func now() -> Int64 { lock.withLock { current } }
    func sleep(seconds: Double) async throws {
        if seconds >= 60 {
            // A keep-alive wait: 50 ms, or (cancellably) far longer than any test.
            try await Task.sleep(nanoseconds: keepAlivesHang ? 600_000_000_000 : 50_000_000)
        }
        lock.withLock {
            sleeps.append(seconds)
            current += Int64(seconds.rounded(.up))
        }
    }
}

final class MeshEnrollClientTests: XCTestCase {
    private func client(_ transport: FakeTransport, clock: EnrollFakeClock = EnrollFakeClock(fixtureNow),
                        state: MemoryStateStore = MemoryStateStore(), invite: MeshInvite = invite()) throws -> MeshEnrollClient {
        MeshEnrollClient(invite: invite, name: "iphone", signer: try deviceSigner(), stateStore: state, transport: transport, clock: clock)
    }

    private func json(_ line: String) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any])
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
        // Ruling 32: the first attempt offers only pu-enroll/1; the redial names its held join.
        XCTAssertEqual(transport.hints, [nil, MeshRedialHintTests.vector.hint])
        XCTAssertEqual(events.values.first, .dialing(redial: false))
        XCTAssertTrue(events.values.contains(.dialing(redial: true)))
    }

    func testGivenSilenceLongerThanAKeepAliveShouldRedial() async throws {
        let first = FakeStream([pending(), .silent])
        let second = FakeStream([.line(#"{"type":"join_refused","reason":"full"}"#)])
        let transport = FakeTransport([.stream(first), .stream(second)])
        let outcome = try await client(transport).run(store: { _ in })
        XCTAssertEqual(outcome, .refused(MeshJoinRefusal(reason: "full", onRedial: true)))
        XCTAssertTrue(first.closedByClient)
        XCTAssertEqual(transport.streams.count, 2)
    }

    func testGivenRoutesThatFailBeforeTheTokenIsSentShouldRetryWithTheToken() async throws {
        let stream = FakeStream([.line(#"{"type":"join_expired"}"#)])
        let transport = FakeTransport([.fail, .fail, .stream(stream)])
        let clock = EnrollFakeClock(fixtureNow)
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
        let clock = EnrollFakeClock(fixtureNow)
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
        // A refusal is acknowledged too, so the computer can forget the join (#578, ruling 30).
        XCTAssertEqual(transport.sent.last, String(decoding: MeshEnrollWire.receivedLine, as: UTF8.self))
    }

    func testGivenATokenRefusalOnARedialShouldNotBlameSomeoneElse() async throws {
        let first = FakeStream([pending(), .closed])
        let second = FakeStream([.line(#"{"type":"join_refused","reason":"token"}"#)])
        let outcome = try await client(FakeTransport([.stream(first), .stream(second)])).run(store: { _ in })
        guard case let .refused(refusal) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertTrue(refusal.onRedial)
        XCTAssertFalse(refusal.message.contains("Someone else"), refusal.message)
        XCTAssertTrue(refusal.message.contains("no longer"), refusal.message)
    }

    // Review #1: the request and the spent token outlive a run.

    func testGivenAStoreThatFailedShouldRedialTheSameRequestWithoutTheTokenOnTheNextRun() async throws {
        let state = MemoryStateStore()
        let approved = FakeStream.Step.line(try approvedLine(envelope: try envelope()))
        struct KeychainFull: Error {}
        let firstRun = FakeTransport([.stream(FakeStream([pending(), approved]))])
        do {
            _ = try await client(firstRun, state: state).run(store: { _ in throw KeychainFull() })
            XCTFail("an unstored approval was reported")
        } catch MeshEnrollClient.Failure.store {}
        let saved = try XCTUnwrap(state.value)
        XCTAssertTrue(saved.tokenSpent)
        // The hint is stored with the request when the token is spent (ruling 32).
        XCTAssertEqual(saved.redialHint, MeshRedialHintTests.vector.hint)
        // The next run, as after a restart: the same request bytes, no token, and the held bundle.
        let secondRun = FakeTransport([.stream(FakeStream([pending(), approved]))])
        let outcome = try await client(secondRun, state: state).run(store: { _ in })
        guard case .approved = outcome else { return XCTFail("\(outcome)") }
        let first = try json(firstRun.sent[0]), second = try json(secondRun.sent[0])
        XCTAssertNotNil(first["token"])
        XCTAssertNil(second["token"])
        XCTAssertEqual(NSDictionary(dictionary: first["request"] as? [String: Any] ?? [:]),
                       NSDictionary(dictionary: second["request"] as? [String: Any] ?? [:]))
        XCTAssertEqual(firstRun.sent[0].replacingOccurrences(of: #""token":"\#(invite().token)","#, with: ""), secondRun.sent[0])
        XCTAssertNil(state.value, "an ended enrolment leaves no state behind")
    }

    func testGivenARestartAfterTheInviteExpiredShouldResumeFromTheKeptState() async throws {
        let state = MemoryStateStore()
        let clock = EnrollFakeClock(fixtureNow)
        // The first run is cancelled while it waits.
        let waiting = Task { [self] in
            try await client(FakeTransport([.stream(FakeStream([pending(), .silent]))]), clock: clock, state: state)
                .run(store: { _ in })
        }
        while state.value?.tokenSpent != true { try await Task.sleep(nanoseconds: 5_000_000) }
        waiting.cancel()
        let stopped = await within(seconds: 5) { _ = await waiting.result }
        XCTAssertTrue(stopped, "the cancelled run kept waiting")
        // An hour on, the invite is long expired; the app has only the keychain.
        let later = EnrollFakeClock(fixtureNow + 3_600)
        let transport = FakeTransport([.stream(FakeStream([.line(#"{"type":"join_expired"}"#)]))])
        let resumed = try XCTUnwrap(try MeshEnrollClient.resuming(signer: try deviceSigner(), stateStore: state,
                                                                  transport: transport, clock: later))
        XCTAssertEqual(resumed.invite, invite())
        let outcome = try await resumed.run(store: { _ in })
        XCTAssertEqual(outcome, .expired)
        XCTAssertNil(try json(transport.sent[0])["token"])
        XCTAssertEqual(transport.hints, [MeshRedialHintTests.vector.hint])
    }

    func testGivenNoKeptStateShouldResumeNothing() throws {
        XCTAssertNil(try MeshEnrollClient.resuming(signer: try deviceSigner(), stateStore: MemoryStateStore()))
    }

    func testGivenANewInviteShouldReplaceTheKeptEnrolment() async throws {
        let state = MemoryStateStore()
        let first = FakeTransport([.stream(FakeStream([pending(), .line(#"{"type":"bogus"}"#)]))])
        _ = try? await client(first, state: state).run(store: { _ in })
        XCTAssertEqual(state.value?.tokenSpent, true)
        var other = invite()
        other = MeshInvite(meshID: other.meshID, rootSHA256: other.rootSHA256, computer: other.computer, name: other.name,
                           endpoints: other.endpoints, hub: other.hub, token: "AQECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
                           expiresAt: other.expiresAt)
        let second = FakeTransport([.stream(FakeStream([.line(#"{"type":"join_expired"}"#)]))])
        _ = try await client(second, state: state, invite: other).run(store: { _ in })
        XCTAssertEqual(try json(second.sent[0])["token"] as? String, other.token)
    }

    func testGivenStateThatCannotBeSavedShouldSendNothing() async throws {
        let state = MemoryStateStore()
        state.failSaves = true
        let stream = FakeStream([pending()])
        do {
            _ = try await client(FakeTransport([.stream(stream)]), state: state).run(store: { _ in })
            XCTFail("enrolled without saving its state")
        } catch MeshEnrollClient.Failure.state {}
        XCTAssertTrue(stream.sent.isEmpty)
    }

    // Point-guard follow-ups to #578: the redial floor, the route that last worked, "not held".

    func testGivenFailuresAfterTheTokenIsSpentShouldRedialNoMoreThanOnceEvery15Seconds() async throws {
        let clock = EnrollFakeClock(fixtureNow)
        let transport = FakeTransport([.stream(FakeStream([pending(), .closed])), .fail, .fail, .fail,
                                       .stream(FakeStream([.line(#"{"type":"join_expired"}"#)]))])
        let outcome = try await client(transport, clock: clock).run(store: { _ in })
        XCTAssertEqual(outcome, .expired)
        // MACH-016 alone would start at 0.5–1 s; C48 allows 5 attempts a minute.
        XCTAssertEqual(clock.sleeps.count, 4)
        XCTAssertTrue(clock.sleeps.allSatisfy { $0 >= 15 }, "\(clock.sleeps)")
    }

    func testGivenARouteThatAnsweredShouldDialItFirstOnTheRedial() async throws {
        let answered = FakeStream([pending(), .closed])
        answered.route = "[fd00::5]:47950"
        let state = MemoryStateStore()
        let transport = FakeTransport([.stream(answered), .stream(FakeStream([.line(#"{"type":"join_expired"}"#)]))])
        _ = try await client(transport, state: state).run(store: { _ in })
        XCTAssertEqual(transport.preferred, [nil, "[fd00::5]:47950"])
    }

    func testGivenTheRouteThatAnsweredShouldKeepItForTheNextRun() async throws {
        let answered = FakeStream([pending(), .line(#"{"type":"bogus"}"#)])
        answered.route = "[fd00::5]:47950"
        let state = MemoryStateStore()
        _ = try? await client(FakeTransport([.stream(answered)]), state: state).run(store: { _ in })
        XCTAssertEqual(state.value?.lastRoute, "[fd00::5]:47950")
    }

    func testGivenAHintedRedialTheComputerNoLongerHoldsShouldEndAndForgetTheRequest() async throws {
        let state = MemoryStateStore()
        let transport = FakeTransport([.stream(FakeStream([pending(), .closed])), .notHeld, .fail])
        let outcome = try await client(transport, state: state).run(store: { _ in })
        XCTAssertEqual(outcome, .notHeld)
        XCTAssertEqual(transport.hints.count, 2, "it ended at once, without another dial")
        XCTAssertNil(state.value)
        XCTAssertEqual(MeshEnrollClient.Outcome.notHeldMessage, "This machine no longer has your request; ask for a new invite.")
        XCTAssertEqual(MeshJoinRefusal(reason: "token", onRedial: true).message, MeshEnrollClient.Outcome.notHeldMessage)
    }

    func testGivenAFirstAttemptRefusedTheProtocolShouldKeepTrying() async throws {
        // Without a hint, a refused protocol says nothing about a held join (the invite may be gone).
        let transport = FakeTransport([.notHeld, .stream(FakeStream([.line(#"{"type":"join_expired"}"#)]))])
        let outcome = try await client(transport).run(store: { _ in })
        XCTAssertEqual(outcome, .expired)
    }

    // Review #2: the token is spent once its line is handed to the connection.

    func testGivenASendThatReportsAnErrorShouldRedialWithoutTheToken() async throws {
        let reset = FakeStream([.closed])
        reset.failSends = true
        let second = FakeStream([pending(), .line(#"{"type":"join_expired"}"#)])
        let state = MemoryStateStore()
        let transport = FakeTransport([.stream(reset), .stream(second)])
        let outcome = try await client(transport, state: state).run(store: { _ in })
        XCTAssertEqual(outcome, .expired)
        XCTAssertNotNil(try json(reset.sent[0])["token"])
        XCTAssertNil(try json(second.sent[0])["token"])
    }

    // Review #4: a cancel while a line is awaited ends the run at once.

    func testGivenACancelWhileWaitingOnASilentComputerShouldStopAtOnce() async throws {
        let stream = FakeStream([pending(), .silent])
        let events = EventLog()
        let clock = EnrollFakeClock(fixtureNow, keepAlivesHang: true)
        let run = Task { [self] in
            try await client(FakeTransport([.stream(stream)]), clock: clock).run(store: { _ in }) { events.append($0) }
        }
        while !events.values.contains(where: { if case .pending = $0 { true } else { false } }) {
            try await Task.sleep(nanoseconds: 5_000_000)
        }
        try await Task.sleep(nanoseconds: 20_000_000)
        run.cancel()
        let ended = await within(seconds: 5) { _ = await run.result }
        XCTAssertTrue(ended, "the cancelled enrolment kept waiting on the silent computer")
        XCTAssertTrue(stream.closedByClient)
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

/// The enrolment state in memory, as the keychain store keeps it between runs.
private nonisolated final class MemoryStateStore: MeshEnrollStateStore, @unchecked Sendable {
    private let lock = NSLock()
    private var stored: Data?
    var failSaves = false
    var value: MeshEnrollState? { lock.withLock { stored }.flatMap { try? JSONDecoder().decode(MeshEnrollState.self, from: $0) } }

    struct SaveFailed: Error {}
    func load() throws -> MeshEnrollState? { value }
    func save(_ state: MeshEnrollState) throws {
        if lock.withLock({ failSaves }) { throw SaveFailed() }
        let data = try JSONEncoder().encode(state)  // through Codable, as the keychain store does
        lock.withLock { stored = data }
    }
    func clear() throws { lock.withLock { stored = nil } }
}

/// True when `body` finished within `seconds`; false when it was still running, which is left
/// behind rather than awaited (awaiting it is what would hang).
private func within(seconds: Double, _ body: @escaping @Sendable () async -> Void) async -> Bool {
    let once = OnceFlag()
    return await withCheckedContinuation { continuation in
        Task {
            await body()
            if once.take() { continuation.resume(returning: true) }
        }
        Task {
            try? await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            if once.take() { continuation.resume(returning: false) }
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

/// A TCP server that answers a ClientHello with one plaintext fatal alert, as rustls does when it
/// refuses the handshake before its ServerHello (alert 120: no_application_protocol).
private nonisolated final class AlertServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "pu.test.enroll.alert")
    private let alert: UInt8

    init(alert: UInt8) throws {
        self.alert = alert
        listener = try NWListener(using: .tcp, on: .any)
    }

    func start() async throws -> UInt16 {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<UInt16, Error>) in
            let once = OnceFlag()
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready:
                    if once.take() {
                        if let port = listener.port?.rawValue { continuation.resume(returning: port) }
                        else { continuation.resume(throwing: NWError.posix(.EADDRNOTAVAIL)) }
                    }
                case let .failed(error): if once.take() { continuation.resume(throwing: error) }
                default: break
                }
            }
            listener.newConnectionHandler = { [self] connection in
                connection.start(queue: queue)
                connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { [self] _, _, _, _ in
                    connection.send(content: Data([0x15, 0x03, 0x03, 0x00, 0x02, 0x02, alert]), completion: .contentProcessed { _ in })
                }
            }
            listener.start(queue: queue)
        }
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
                                      signer: try deviceSigner(), stateStore: MemoryStateStore(), clock: FixtureClock())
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
                                      signer: try deviceSigner(), stateStore: MemoryStateStore(), clock: FixtureClock())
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

    // Review #3: a task cancelled before the race starts must not leave `open()` waiting forever.
    func testGivenATaskAlreadyCancelledShouldEndTheRaceAtOnce() async throws {
        let open = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            _ = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:9"]), now: fixtureNow)
        }
        let ended = await within(seconds: 5) { _ = await open.result }
        XCTAssertTrue(ended, "open() never returned")
        if ended {
            let result = await open.result
            XCTAssertThrowsError(try result.get()) { XCTAssertTrue($0 is CancellationError, "\($0)") }
        }
    }

    /// Ruling 32 on the wire: a server that accepts only `pu-redial/<hint>` picks it, which shows
    /// the ClientHello offered it; the device then refuses anything but `pu-enroll/1`.
    func testGivenARedialShouldOfferItsHintInTheClientHello() async throws {
        let hint = MeshRedialHintTests.vector.hint
        let server = try LoopbackEnrollServer(identity: F.computerIdentity, alpn: MeshEnrollWire.redialALPN(hint: hint),
                                              reply: #"{"type":"join_expired"}"#)
        defer { server.stop() }
        let port = try await server.start()
        let route = invite(endpoints: ["127.0.0.1:\(port)"])
        do {
            _ = try await NetworkEnrollTransport().open(invite: route, now: fixtureNow, redialHint: hint)
            XCTFail("the device accepted pu-redial as its protocol")
        } catch let NetworkEnrollTransport.Failure.wrongProtocol(alpn) {
            XCTAssertEqual(alpn, "pu-redial/" + hint)
        }
        // A first attempt offers no hint, so that server has nothing in common with it.
        do {
            _ = try await NetworkEnrollTransport().open(invite: route, now: fixtureNow)
            XCTFail("a first attempt negotiated with a redial-only server")
        } catch let NetworkEnrollTransport.Failure.wrongProtocol(alpn) {
            XCTAssertNotEqual(alpn, "pu-redial/" + hint)
        } catch is NetworkEnrollTransport.Failure {}
        XCTAssertTrue(server.lines.isEmpty)
    }

    func testGivenARedialToAComputerOfferingPuEnrollShouldStillEnroll() async throws {
        let server = try LoopbackEnrollServer(identity: F.computerIdentity, reply: #"{"type":"join_expired"}"#)
        defer { server.stop() }
        let port = try await server.start()
        let stream = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:\(port)"]), now: fixtureNow,
                                                             redialHint: MeshRedialHintTests.vector.hint)
        stream.close()
    }

    /// Ruling 32: a computer that holds no join for the hint refuses the protocol (alert 120,
    /// as rustls sends it before its ServerHello); a hinted redial ends there.
    func testGivenNoApplicationProtocolOnAHintedRedialShouldReportNotHeld() async throws {
        let server = try AlertServer(alert: 120)
        defer { server.stop() }
        let port = try await server.start()
        let route = invite(endpoints: ["127.0.0.1:\(port)"])
        do {
            _ = try await NetworkEnrollTransport().open(invite: route, now: fixtureNow, redialHint: MeshRedialHintTests.vector.hint)
            XCTFail("the handshake completed")
        } catch let failure as NetworkEnrollTransport.Failure {
            XCTAssertEqual(failure, .notHeld)
        }
        // A first attempt offers no hint, so the same refusal is only a failed route.
        do {
            _ = try await NetworkEnrollTransport().open(invite: route, now: fixtureNow)
            XCTFail("the handshake completed")
        } catch let failure as NetworkEnrollTransport.Failure {
            XCTAssertNotEqual(failure, .notHeld)
        }
        // Another alert on a hinted redial is a failed route, not a forgotten join.
        let other = try AlertServer(alert: 80)
        defer { other.stop() }
        let otherPort = try await other.start()
        do {
            _ = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:\(otherPort)"]), now: fixtureNow,
                                                        redialHint: MeshRedialHintTests.vector.hint)
            XCTFail("the handshake completed")
        } catch let failure as NetworkEnrollTransport.Failure {
            XCTAssertNotEqual(failure, .notHeld)
        }
    }

    func testGivenAPreferredRouteShouldDialItAheadOfTheRace() async throws {
        let first = try LoopbackEnrollServer(identity: F.computerIdentity, reply: #"{"type":"join_expired"}"#)
        let second = try LoopbackEnrollServer(identity: F.computerIdentity, reply: #"{"type":"join_expired"}"#)
        defer { first.stop(); second.stop() }
        let (a, b) = (try await first.start(), try await second.start())
        let route = invite(endpoints: ["127.0.0.1:\(a)", "127.0.0.1:\(b)"])
        // Unpreferred, the first endpoint starts first and wins; preferred, the second goes alone.
        let plain = try await NetworkEnrollTransport().open(invite: route, now: fixtureNow)
        XCTAssertEqual(plain.route, "127.0.0.1:\(a)")
        plain.close()
        let preferred = try await NetworkEnrollTransport().open(invite: route, now: fixtureNow, preferredRoute: "127.0.0.1:\(b)")
        XCTAssertEqual(preferred.route, "127.0.0.1:\(b)")
        preferred.close()
        // A preferred route that fails hands over to the race at once.
        let dead = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:9", "127.0.0.1:\(b)"]),
                                                           now: fixtureNow, preferredRoute: "127.0.0.1:9")
        XCTAssertEqual(dead.route, "127.0.0.1:\(b)")
        dead.close()
    }

    func testGivenAComputerWithoutPuEnrollShouldFailTheHandshake() async throws {
        let server = try LoopbackEnrollServer(identity: F.computerIdentity, alpn: "pu-peer/2", reply: #"{"type":"join_expired"}"#)
        defer { server.stop() }
        let port = try await server.start()
        do {
            _ = try await NetworkEnrollTransport().open(invite: invite(endpoints: ["127.0.0.1:\(port)"]), now: fixtureNow)
            XCTFail("a computer without pu-enroll/1 was accepted")
        } catch is NetworkEnrollTransport.Failure {}
        XCTAssertTrue(server.lines.isEmpty)
    }
}

// MARK: - For other suites

/// What other suites need to run a join against this file's fixtures: the invite, an approval
/// signed by the fixture root, and the fixture device's key in software.
enum MeshEnrollTestKit {
    static let now = fixtureNow
    static func meshInvite() -> MeshInvite { invite() }
    static func approvalLine() throws -> String { try approvedLine(envelope: try envelope()) }
    static func softwareDeviceKey() throws -> any MeshDeviceKey {
        SoftwareDeviceKey(key: try P256.Signing.PrivateKey(rawRepresentation: F.deviceKey))
    }
}
