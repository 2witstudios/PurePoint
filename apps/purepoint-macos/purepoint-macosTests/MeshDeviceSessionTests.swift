import CryptoKit
import Network
import Security
import XCTest
@testable import PurePoint

// C45 on the device (MESH-PHONE; ruling 20): both Secure Enclave outcomes' keys and join requests,
// B2's per-session proof, the computer checked against the pinned root and cached policy, the
// upgrade to the bridge's v1 WebSocket, its frames, `device_hello`, and real sessions over loopback
// TLS 1.3 with the device's certificate. Software keys stand in for the Secure Enclave.

private typealias F = MeshEnrollmentFixtures

/// The fixture certificates are valid from 2026-01-01; this is 2026-12-11.
private nonisolated let fixtureNow: Int64 = 1_797_000_000

private nonisolated struct SoftwareKey: MeshDeviceKey {
    let key: P256.Signing.PrivateKey
    init(_ key: P256.Signing.PrivateKey = .init()) { self.key = key }
    func publicKeyX963() throws -> Data { key.publicKey.x963Representation }
    func sign(_ message: Data) throws -> Data { try key.signature(for: message).derRepresentation }
}

private nonisolated func verifies(_ signature: String?, by key: SoftwareKey, over bytes: Data) -> Bool {
    guard let signature, let der = Data(base64Encoded: signature),
          let parsed = try? P256.Signing.ECDSASignature(derRepresentation: der) else { return false }
    return key.key.publicKey.isValidSignature(parsed, for: bytes)
}

private nonisolated func trust(member: String = F.device, revokedMembers: Set<String> = [],
                               revokedSerials: Set<String> = []) -> MeshDeviceTrust {
    MeshDeviceTrust(meshID: F.meshId, memberID: member, rootCertDER: F.root, revokedMembers: revokedMembers,
                    revokedSerials: revokedSerials, policy: MeshPolicyRank(adminEpoch: 1, version: 7))
}

// MARK: - Which outcome

final class MeshKeyProviderTests: XCTestCase {
    func testGivenNoSettingTheDefaultShouldBeOutcomeA() throws {
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "pu.test.\(UUID().uuidString)"))
        XCTAssertEqual(MeshKeyProvider.current(defaults), .enclaveIdentity)
        XCTAssertEqual(MeshKeyProvider.default, .enclaveIdentity)
        MeshKeyProvider.set(.enclaveProof, defaults)
        XCTAssertEqual(MeshKeyProvider.current(defaults), .enclaveProof)
        MeshKeyProvider.set(.enclaveIdentity, defaults)
        XCTAssertEqual(MeshKeyProvider.current(defaults), .enclaveIdentity)
        defaults.set("c", forKey: MeshKeyProvider.defaultsKey)
        XCTAssertEqual(MeshKeyProvider.current(defaults), .enclaveIdentity, "an unknown value is the default")
    }

    func testGivenOutcomeAOneKeySignsAndNoProofIsSent() throws {
        let enclave = SoftwareKey()
        let keys = MeshDeviceKeys(provider: .enclaveIdentity, tlsKey: enclave, enclaveKey: enclave)
        let request = try keys.joinSigner.signedJoinRequest(name: "iphone", issuedAt: 1, nonce: Data(count: 16))
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: request.json) as? [String: Any])
        let body = try XCTUnwrap(object["request"] as? [String: Any])
        XCTAssertNil(body["se_spki_der_b64"], "outcome A signs the same bytes as before B2 existed")
        XCTAssertNil(object["se_sig"])
        XCTAssertEqual(request.identitySPKI, request.certificateSPKI)
        XCTAssertEqual(request.memberID, MeshMemberID.derive(.device, spki: request.certificateSPKI))
    }

    /// pu-core's `verify_key` for B2: the member ID is the Secure Enclave key's, `sig` is the TLS
    /// key's and `se_sig` the Secure Enclave key's, both over the request's JCS bytes.
    func testGivenB2TheMemberIsTheEnclaveKeyAndBothKeysSign() throws {
        let tls = SoftwareKey(), enclave = SoftwareKey()
        let keys = MeshDeviceKeys(provider: .enclaveProof, tlsKey: tls, enclaveKey: enclave)
        let request = try keys.joinSigner.signedJoinRequest(name: "iphone", issuedAt: 1_797_000_000, nonce: Data(count: 16))
        let tlsSPKI = try XCTUnwrap(MeshMemberID.p256SPKI(x963: tls.publicKeyX963()))
        let enclaveSPKI = try XCTUnwrap(MeshMemberID.p256SPKI(x963: enclave.publicKeyX963()))
        XCTAssertEqual(request.certificateSPKI, tlsSPKI)
        XCTAssertEqual(request.identitySPKI, enclaveSPKI)
        XCTAssertEqual(request.memberID, MeshMemberID.derive(.device, spki: enclaveSPKI))

        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: request.json) as? [String: Any])
        let body = try XCTUnwrap(object["request"] as? [String: Any])
        XCTAssertEqual(body["member_id"] as? String, request.memberID)
        XCTAssertEqual(body["spki_der_b64"] as? String, tlsSPKI.base64EncodedString())
        XCTAssertEqual(body["se_spki_der_b64"] as? String, enclaveSPKI.base64EncodedString())
        let canonical = try MeshJSON.canonical(body)
        XCTAssertTrue(verifies(object["sig"] as? String, by: tls, over: canonical))
        XCTAssertTrue(verifies(object["se_sig"] as? String, by: enclave, over: canonical))
        XCTAssertFalse(verifies(object["sig"] as? String, by: enclave, over: canonical))
        // The bytes sent carry the request exactly as signed (a redial resends them, ruling 22).
        let sent = String(decoding: request.json, as: UTF8.self)
        XCTAssertTrue(sent.hasPrefix("{\"request\":" + String(decoding: canonical, as: UTF8.self) + ","))
    }

    func testGivenB2AnInvalidNameIsRefusedBeforeSigning() {
        let keys = MeshDeviceKeys(provider: .enclaveProof, tlsKey: SoftwareKey(), enclaveKey: SoftwareKey())
        XCTAssertThrowsError(try keys.joinSigner.signedJoinRequest(name: "local", issuedAt: 1, nonce: Data(count: 16)))
    }
}

// MARK: - B2's proof

final class MeshDeviceProofTests: XCTestCase {
    func testGivenTheExporterTheLineShouldCarryTheEnclaveSignature() throws {
        let enclave = SoftwareKey()
        let exporter = Data((0..<32).map { UInt8($0) })
        let line = try MeshDeviceProof.line(exporter: exporter, key: enclave)
        XCTAssertEqual(line.last, 0x0A)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: line.dropLast()) as? [String: Any])
        XCTAssertEqual(object["type"] as? String, "device_proof")
        XCTAssertEqual(object.count, 2)
        XCTAssertTrue(verifies(object["sig"] as? String, by: enclave, over: exporter))
        XCTAssertFalse(verifies(object["sig"] as? String, by: enclave, over: Data(count: 32)), "bound to this session's exporter")
        XCTAssertThrowsError(try MeshDeviceProof.line(exporter: Data(count: 31), key: enclave))
        XCTAssertEqual(MeshDeviceProof.exporterLabel, "EXPORTER-pu-device-se")
    }
}

// MARK: - The computer, against the pinned root and the cached policy

final class MeshDeviceTrustTests: XCTestCase {
    func testGivenTheComputersCertificateShouldAcceptOnlyThatComputer() throws {
        let member = try trust().verifyComputer(chain: [F.computerCert], computer: F.computer, now: fixtureNow).get()
        XCTAssertEqual(member.memberID, F.computer)
        XCTAssertEqual(trust().verifyComputer(chain: [F.computerCert, F.root], computer: F.computer, now: fixtureNow).map(\.memberID),
                       .success(F.computer), "the root in the chain changes nothing")
        XCTAssertEqual(trust().verifyComputer(chain: [F.computerCert], computer: "m-aaaaaaaaaaaaaaaa", now: fixtureNow).map(\.memberID),
                       .failure(.wrongComputer))
        XCTAssertEqual(trust().verifyComputer(chain: [F.deviceAsServer], computer: F.device, now: fixtureNow).map(\.memberID),
                       .failure(.wrongComputer), "a device is never a computer")
        XCTAssertEqual(trust().verifyComputer(chain: [], computer: F.computer, now: fixtureNow).map(\.memberID), .failure(.malformed))
    }

    func testGivenAnotherRootOrMeshShouldRefuse() throws {
        guard case .failure(.untrusted) = trust().verifyComputer(chain: [F.impostorComputer], computer: F.computer, now: fixtureNow)
        else { return XCTFail("another root's certificate for the same name") }
        XCTAssertEqual(trust().verifyComputer(chain: [F.wrongMeshComputer], computer: F.computer, now: fixtureNow).map(\.memberID),
                       .failure(.notAMember))
        guard case .failure(.expired) = trust().verifyComputer(chain: [F.expiredComputer], computer: F.computer, now: fixtureNow)
        else { return XCTFail("an expired certificate") }
    }

    func testGivenARevocationInTheCachedPolicyShouldRefuse() throws {
        let serial = try XCTUnwrap(X509(der: F.computerCert)).serialHex
        XCTAssertEqual(trust(revokedSerials: [serial]).verifyComputer(chain: [F.computerCert], computer: F.computer, now: fixtureNow)
            .map(\.memberID), .failure(.policy("this computer is revoked")))
        XCTAssertEqual(trust(revokedMembers: [F.computer]).verifyComputer(chain: [F.computerCert], computer: F.computer, now: fixtureNow)
            .map(\.memberID), .failure(.policy("this computer is revoked")))
    }

    func testGivenAnEnrolmentTrustShouldReadItsPolicysRevocations() throws {
        let policy: [String: Any] = ["mesh_id": F.meshId, "version": 9, "revoked": [["id": "m-aaaaaaaaaaaaaaaa", "cert_serial": "0a"]]]
        let envelope = try JSONSerialization.data(withJSONObject: ["format": 2, "alg": "ES256", "policy": policy, "sig": ""])
        let enrollment = MeshEnrollment(meshID: F.meshId, memberID: F.device, memberCertDER: F.deviceCert, rootCertDER: F.root,
                                        policyEnvelope: envelope, policy: MeshPolicyRank(adminEpoch: 1, version: 9))
        let trust = MeshDeviceTrust(enrollment: enrollment, carried: [])
        XCTAssertEqual(trust, MeshDeviceTrust(meshID: F.meshId, memberID: F.device, rootCertDER: F.root,
                                              revokedMembers: ["m-aaaaaaaaaaaaaaaa"], revokedSerials: ["0a"], policy: MeshPolicyRank(adminEpoch: 1, version: 9)))
        // Revocations carried from an earlier admin set (delta review N1) are in force too.
        let carried = try MeshJSON.canonical(["id": "m-bbbbbbbbbbbbbbbb", "cert_serial": "0b"])
        let carrying = MeshDeviceTrust(enrollment: enrollment, carried: [carried])
        XCTAssertEqual(carrying.revokedMembers, ["m-aaaaaaaaaaaaaaaa", "m-bbbbbbbbbbbbbbbb"])
        XCTAssertEqual(carrying.revokedSerials, ["0a", "0b"])
    }
}

// MARK: - Ruling 34: the Secure Enclave key in the certificate

/// A policy envelope signed by the fixture computer, an admin, listing `device` with `cert`.
private nonisolated func envelope(device: String, cert: Data) throws -> Data {
    let policy: [String: Any] = [
        "mesh_id": F.meshId, "name": "home", "version": 7, "issued_at": 1_796_000_000, "hub": NSNull(), "revoked": [],
        "grants": [], "members": [
            ["id": F.computer, "kind": "computer", "name": "studio", "cert_serial": "01", "admin": true],
            ["id": device, "kind": "device", "name": "iphone", "cert_serial": try XCTUnwrap(X509(der: cert)).serialHex, "admin": false],
        ],
    ]
    return try F.envelope(policy: policy)
}

private nonisolated func pem(_ der: Data) -> String {
    "-----BEGIN CERTIFICATE-----\n" + der.base64EncodedString(options: [.lineLength64Characters, .endLineWithLineFeed])
        + "\n-----END CERTIFICATE-----\n"
}

final class MeshEnclaveCertificateTests: XCTestCase {
    private let tlsKey = SoftwareKey(try! P256.Signing.PrivateKey(rawRepresentation: F.deviceKey))
    private let enclaveKey = SoftwareKey(try! P256.Signing.PrivateKey(rawRepresentation: F.otherDeviceKey))

    private func spki(_ key: SoftwareKey) throws -> Data { try XCTUnwrap(MeshMemberID.p256SPKI(x963: key.publicKeyX963())) }

    func testGivenTheExtensionTheMemberIDShouldDeriveFromTheEnclaveKey() throws {
        XCTAssertEqual(try XCTUnwrap(X509(der: F.b2DeviceCert)).enclave, .present(try spki(enclaveKey)))
        XCTAssertEqual(try XCTUnwrap(X509(der: F.deviceCert)).enclave, .absent)
        let member = try MeshCertificates.verifySessionMember(root: F.root, member: F.b2DeviceCert, meshID: F.meshId, now: fixtureNow).get()
        XCTAssertEqual(member.memberID, F.otherDevice, "the Secure Enclave key's ID, not the TLS key's")
        XCTAssertEqual(member.spki, try spki(tlsKey))
        XCTAssertEqual(member.enclaveSPKI, try spki(enclaveKey))
        XCTAssertNil(try MeshCertificates.verifySessionMember(root: F.root, member: F.deviceCert, meshID: F.meshId, now: fixtureNow)
            .get().enclaveSPKI)
    }

    func testGivenTheExtensionOnAComputerOrMalformedShouldRefuse() {
        XCTAssertEqual(MeshCertificates.verifySessionMember(root: F.root, member: F.b2ComputerCert, meshID: F.meshId, now: fixtureNow)
            .map(\.memberID), .failure(.keyMismatch), "only a device carries a Secure Enclave key")
        XCTAssertEqual(trust().verifyComputer(chain: [F.b2ComputerCert], computer: "m-llvpyfvlix2oh4bq", now: fixtureNow).map(\.memberID),
                       .failure(.keyMismatch))
        XCTAssertEqual(MeshCertificates.verifySessionMember(root: F.root, member: F.b2MalformedCert, meshID: F.meshId, now: fixtureNow)
            .map(\.memberID), .failure(.malformed))
    }

    /// The approval of a B2 request: the certificate is over the TLS key and names the Secure
    /// Enclave key the request did.
    func testGivenB2TheApprovalShouldCarryTheRequestsEnclaveKey() throws {
        let invite = MeshInvite(meshID: F.meshId, rootSHA256: MeshCertificates.hexSHA256(F.root), computer: F.computer, name: "studio",
                                endpoints: ["192.168.1.20:47950"], hub: [], token: "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8",
                                expiresAt: fixtureNow + 120)
        let b2 = try MeshEnclaveProofJoinSigner(tlsKey: tlsKey, enclaveKey: enclaveKey)
            .signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        XCTAssertEqual(b2.memberID, F.otherDevice)
        func bundle(_ cert: Data, device: String) throws -> MeshJoinBundle {
            MeshJoinBundle(memberCertPEM: pem(cert), rootCertPEM: pem(F.root), policyEnvelope: try envelope(device: device, cert: cert))
        }
        let approved = MeshCertificates.verifyBundle(try bundle(F.b2DeviceCert, device: F.otherDevice), invite: invite, request: b2, now: fixtureNow)
        XCTAssertEqual(approved.map(\.memberID), .success(F.otherDevice))
        // A certificate without the extension isn't this B2 device's.
        XCTAssertEqual(MeshCertificates.verifyBundle(try bundle(F.deviceCert, device: F.device), invite: invite, request: b2, now: fixtureNow)
            .map(\.memberID), .failure(.wrongDevice))
        // An outcome A request (TLS key only) isn't approved by a certificate naming another enclave key.
        let a = try MeshKeyJoinSigner(key: tlsKey).signedJoinRequest(name: "iphone", issuedAt: fixtureNow, nonce: Data(count: 16))
        XCTAssertEqual(MeshCertificates.verifyBundle(try bundle(F.b2DeviceCert, device: F.otherDevice), invite: invite, request: a, now: fixtureNow)
            .map(\.memberID), .failure(.wrongDevice))
    }
}

/// Ruling 34's shared vector, made by pu-core (the mesh lane): a B2 certificate with the Secure
/// Enclave extension, the exporter and the proof. The phone reads it as the daemon does.
final class MeshDeviceProofFixtureTests: XCTestCase {
    private static let fixtureURL = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("docs/reference/fixtures/mesh-device/device-proof.json")

    private func data(_ object: [String: Any], _ key: String) throws -> Data {
        try XCTUnwrap((object[key] as? String).flatMap { Data(base64Encoded: $0) }, key)
    }

    /// The proof holds when the certificate chains to the root, its extension is the Secure Enclave
    /// key the member ID derives from, and the signature over the exporter is that key's.
    private func holds(root: Data, cert: Data, meshID: String, memberID: String, enclave: Data, exporter: Data,
                       sig: Data) -> Bool {
        guard let at = X509(der: cert)?.notBefore,
              case let .success(member) = MeshCertificates.verifySessionMember(root: root, member: cert, meshID: meshID, now: at),
              member.kind == .device, member.memberID == memberID, member.enclaveSPKI == enclave,
              exporter.count == MeshDeviceProof.exporterLength,
              let key = try? P256.Signing.PublicKey(derRepresentation: enclave),
              let signature = try? P256.Signing.ECDSASignature(derRepresentation: sig)
        else { return false }
        return key.isValidSignature(signature, for: exporter)
    }

    func testGivenTheSharedVectorTheProofShouldHoldAndEachRefusalFail() throws {
        // Read from the source tree, which a test run on a device cannot see.
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixtureURL.path),
                          "the shared vector is only readable from the source tree")
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: Self.fixtureURL)) as? [String: Any])
        let root = try data(object, "root_cert_der_b64"), cert = try data(object, "member_cert_der_b64")
        let meshID = try XCTUnwrap(object["mesh_id"] as? String), memberID = try XCTUnwrap(object["member_id"] as? String)
        let enclave = try data(object, "se_spki_der_b64"), exporter = try data(object, "exporter_b64"), sig = try data(object, "sig_b64")
        XCTAssertEqual(MeshMemberID.derive(.device, spki: enclave), memberID)
        XCTAssertNotEqual(try XCTUnwrap(X509(der: cert)).spki, enclave, "B2: the TLS key is another key")
        XCTAssertTrue(holds(root: root, cert: cert, meshID: meshID, memberID: memberID, enclave: enclave, exporter: exporter, sig: sig))
        let refused = try XCTUnwrap(object["refused"] as? [[String: Any]])
        XCTAssertFalse(refused.isEmpty)
        for row in refused {
            let name = row["name"] as? String ?? "?"
            let rowCert = try (row["member_cert_der_b64"] as? String).map { _ in try data(row, "member_cert_der_b64") } ?? cert
            let rowSig = try (row["sig_b64"] as? String).map { _ in try data(row, "sig_b64") } ?? sig
            let rowExporter = try (row["exporter_b64"] as? String).map { _ in try data(row, "exporter_b64") } ?? exporter
            XCTAssertFalse(holds(root: root, cert: rowCert, meshID: meshID, memberID: memberID, enclave: enclave,
                                 exporter: rowExporter, sig: rowSig), name)
        }
    }
}

// MARK: - The upgrade

final class MeshDeviceUpgradeTests: XCTestCase {
    /// RFC 6455 §1.3's example.
    private let key = "dGhlIHNhbXBsZSBub25jZQ=="
    private let accept = "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="

    func testGivenTheRFCsKeyTheAcceptShouldMatch() {
        XCTAssertEqual(MeshDeviceUpgrade.accept(key: key), accept)
    }

    func testTheRequestNamesTheDeviceAndCarriesNoBearer() {
        let request = String(decoding: MeshDeviceUpgrade.request(host: "\(F.computer).mesh.pu", memberID: F.device, key: key), as: UTF8.self)
        XCTAssertTrue(request.hasPrefix("GET /v1 HTTP/1.1\r\n"))
        XCTAssertTrue(request.contains("\r\nX-PointGuard-Client-ID: \(F.device)\r\n"))
        XCTAssertTrue(request.contains("\r\nSec-WebSocket-Key: \(key)\r\n"))
        XCTAssertFalse(request.lowercased().contains("authorization"), "the certificate is the device (C45)")
        XCTAssertFalse(request.lowercased().contains("origin"), "the bridge refuses an Origin")
        XCTAssertTrue(request.hasSuffix("\r\n\r\n"))
    }

    func testGivenA101TheRestIsFrames() throws {
        let head = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: \(accept)\r\n\r\n"
        XCTAssertEqual(try MeshDeviceUpgrade.parse(Data(head.utf8) + Data([0x81, 0x00]), key: key), .upgraded(rest: Data([0x81, 0x00])))
        XCTAssertNil(try MeshDeviceUpgrade.parse(Data(head.dropLast(2).utf8), key: key), "not yet the whole head")
        let wrong = head.replacingOccurrences(of: accept, with: "AAAA")
        XCTAssertThrowsError(try MeshDeviceUpgrade.parse(Data(wrong.utf8), key: key)) {
            XCTAssertEqual($0 as? MeshDeviceUpgrade.Failure, .badAccept)
        }
        let noUpgrade = head.replacingOccurrences(of: "Upgrade: websocket\r\n", with: "")
        XCTAssertThrowsError(try MeshDeviceUpgrade.parse(Data(noUpgrade.utf8), key: key))
    }

    /// Ruling 24: the hand-off's 503 before any upgrade.
    func testGivenA503PeerBusyTheDeviceShouldTryLater() throws {
        let body = #"{"code":"PEER_BUSY"}"#
        let busy = "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: \(body.utf8.count)\r\n\r\n"
        XCTAssertNil(try MeshDeviceUpgrade.parse(Data((busy + body.prefix(5)).utf8), key: key), "waits for the whole body")
        XCTAssertEqual(try MeshDeviceUpgrade.parse(Data((busy + body).utf8), key: key), .busy)
        let other = #"{"code":"OTHER"}"#
        XCTAssertEqual(try MeshDeviceUpgrade.parse(Data(("HTTP/1.1 503 x\r\nContent-Length: \(other.utf8.count)\r\n\r\n" + other).utf8), key: key),
                       .refused(status: 503))
        XCTAssertEqual(try MeshDeviceUpgrade.parse(Data("HTTP/1.1 403 Forbidden\r\n\r\n".utf8), key: key), .refused(status: 403))
    }

    func testGivenGarbageOrAnEndlessHeadShouldFail() {
        XCTAssertThrowsError(try MeshDeviceUpgrade.parse(Data("SSH-2.0-x\r\n\r\n".utf8), key: key))
        XCTAssertThrowsError(try MeshDeviceUpgrade.parse(Data("HTTP/1.1 101 ok\r\nno colon\r\n\r\n".utf8), key: key))
        XCTAssertThrowsError(try MeshDeviceUpgrade.parse(Data(repeating: 0x41, count: MeshDeviceUpgrade.maxHead + 1), key: key)) {
            XCTAssertEqual($0 as? MeshDeviceUpgrade.Failure, .tooLong)
        }
    }
}

// MARK: - Frames

/// What a server reads from the device's frame: the payload, unmasked.
private nonisolated func unmask(_ frame: Data) -> (opcode: UInt8, payload: Data)? {
    let bytes = [UInt8](frame)
    guard bytes.count >= 6, bytes[0] & 0x80 != 0, bytes[1] & 0x80 != 0 else { return nil }
    var length = Int(bytes[1] & 0x7F), offset = 2
    if length == 126 { length = Int(bytes[2]) << 8 | Int(bytes[3]); offset = 4 }
    else if length == 127 { length = bytes[2..<10].reduce(0) { $0 << 8 | Int($1) }; offset = 10 }
    let mask = Array(bytes[offset..<(offset + 4)])
    let body = bytes[(offset + 4)...]
    guard body.count == length else { return nil }
    return (bytes[0] & 0x0F, Data(body.enumerated().map { $0.element ^ mask[$0.offset % 4] }))
}

/// A server frame (never masked).
private nonisolated func serverFrame(_ opcode: UInt8, _ payload: Data, final: Bool = true) -> Data {
    var frame = Data([(final ? 0x80 : 0) | opcode])
    switch payload.count {
    case ..<126: frame.append(UInt8(payload.count))
    case ..<65536: frame.append(contentsOf: [126, UInt8(payload.count >> 8), UInt8(payload.count & 0xFF)])
    default: frame.append(127); frame.append(contentsOf: (0..<8).reversed().map { UInt8((payload.count >> (8 * $0)) & 0xFF) })
    }
    return frame + payload
}

final class MeshWebSocketFrameTests: XCTestCase {
    func testGivenEachLengthEncodingTheClientFrameIsMaskedAndFinal() throws {
        for count in [0, 125, 126, 65_535, 65_536] {
            let payload = Data((0..<count).map { UInt8($0 % 251) })
            let frame = MeshWebSocketFrame.encode(.text, payload, mask: [1, 2, 3, 4])
            let read = try XCTUnwrap(unmask(frame), "\(count)")
            XCTAssertEqual(read.opcode, 1)
            XCTAssertEqual(read.payload, payload, "\(count)")
        }
    }

    func testGivenServerFramesSplitAnywhereTheReaderShouldJoinThem() throws {
        let stream = serverFrame(1, Data("hello".utf8)) + serverFrame(9, Data("p".utf8))
            + serverFrame(1, Data("par".utf8), final: false) + serverFrame(10, Data()) + serverFrame(0, Data("ts".utf8))
            + serverFrame(2, Data([1, 2])) + serverFrame(1, Data(String(repeating: "x", count: 70_000).utf8))
            + serverFrame(8, Data([0x03, 0xE8]))
        var reader = MeshWebSocketReader()
        var events: [MeshWebSocketReader.Event] = []
        for byte in stream { events += try reader.feed(Data([byte])) }
        XCTAssertEqual(events, [.text("hello"), .ping(Data("p".utf8)), .text("parts"), .binary(Data([1, 2])),
                                .text(String(repeating: "x", count: 70_000)), .close(code: 1000)])
        var whole = MeshWebSocketReader()
        XCTAssertEqual(try whole.feed(stream), events, "one read gives the same events")
    }

    func testGivenAViolationTheReaderShouldFail() {
        let cases: [(String, Data)] = [
            // Masked, empty and otherwise whole: only the mask bit is wrong.
            ("masked", Data([0x81, 0x80])),
            ("reserved bit", Data([0xC1, 0x00])),
            ("unknown opcode", Data([0x83, 0x00])),
            ("long ping", serverFrame(9, Data(count: 126))),
            ("fragmented ping", serverFrame(9, Data(), final: false)),
            ("lone continuation", serverFrame(0, Data("x".utf8))),
            ("message inside a fragment", serverFrame(1, Data("a".utf8), final: false) + serverFrame(1, Data("b".utf8))),
            ("not UTF-8", serverFrame(1, Data([0xFF, 0xFE]))),
            ("one-byte close", serverFrame(8, Data([0x03]))),
            ("63-bit length", Data([0x82, 127, 0x80, 0, 0, 0, 0, 0, 0, 0])),
        ]
        for (name, bytes) in cases {
            var reader = MeshWebSocketReader()
            XCTAssertThrowsError(try reader.feed(bytes), name)
        }
        var small = MeshWebSocketReader(maxMessage: 10)
        XCTAssertThrowsError(try small.feed(serverFrame(1, Data(count: 11)))) { XCTAssertEqual($0 as? MeshWebSocketReader.Failure, .tooLarge) }
        var fragmented = MeshWebSocketReader(maxMessage: 10)
        XCTAssertThrowsError(try fragmented.feed(serverFrame(1, Data(count: 6), final: false) + serverFrame(0, Data(count: 6)))) {
            XCTAssertEqual($0 as? MeshWebSocketReader.Failure, .tooLarge)
        }
    }
}

// MARK: - device_hello

final class MeshDeviceHelloTests: XCTestCase {
    private func hello(_ changes: [String: Any] = [:], drop: String? = nil) throws -> String {
        var object: [String: Any] = ["type": "device_hello", "versions": [1], "features": ["terminals"], "member_id": F.device,
                                     "mesh_id": F.meshId, "admin_epoch": 1, "policy_version": 8, "computer": F.computer]
        object.merge(changes) { $1 }
        if let drop { object[drop] = nil }
        return String(decoding: try JSONSerialization.data(withJSONObject: object), as: UTF8.self)
    }

    func testGivenAHelloThatEchoesThePeerShouldAccept() throws {
        XCTAssertEqual(try MeshDeviceHello.parse(try hello(), trust: trust(), computer: F.computer),
                       MeshDeviceHello(features: ["terminals"], policy: MeshPolicyRank(adminEpoch: 1, version: 8)))
    }

    func testGivenAHelloForAnotherPeerShouldRefuse() throws {
        let cases: [(String, [String: Any], String?, MeshDeviceHello.Failure)] = [
            ("another device", ["member_id": F.otherDevice], nil, .wrong("member_id")),
            ("another mesh", ["mesh_id": F.otherMeshId], nil, .wrong("mesh_id")),
            ("another computer", ["computer": "m-aaaaaaaaaaaaaaaa"], nil, .wrong("computer")),
            ("no version 1", ["versions": [2]], nil, .unsupportedVersion),
            ("a string version", ["versions": ["1"]], nil, .unsupportedVersion),
            ("no policy version", [:], "policy_version", .wrong("policy_version")),
            // The admin epoch ranks the policy before its version (MESH-ISSUE.23).
            ("no admin epoch", [:], "admin_epoch", .wrong("admin_epoch")),
            ("admin epoch 0", ["admin_epoch": 0], nil, .wrong("admin_epoch")),
            ("a string admin epoch", ["admin_epoch": "2"], nil, .wrong("admin_epoch")),
            ("another event", ["type": "terminal.output"], nil, .notHello),
        ]
        for (name, changes, drop, failure) in cases {
            XCTAssertThrowsError(try MeshDeviceHello.parse(try hello(changes, drop: drop), trust: trust(), computer: F.computer), name) {
                XCTAssertEqual($0 as? MeshDeviceHello.Failure, failure, name)
            }
        }
    }
}

// MARK: - Over loopback

private nonisolated func importIdentity(_ p12: Data) throws -> (SecIdentity, [SecCertificate]) {
    var options: [String: Any] = [kSecImportExportPassphrase as String: "pu"]
    if #available(iOS 18, macOS 15, *) { options[kSecImportToMemoryOnly as String] = true }
    var items: CFArray?
    let status = SecPKCS12Import(p12 as CFData, options as CFDictionary, &items)
    guard status == errSecSuccess, let first = (items as? [[String: Any]])?.first,
          let identity = first[kSecImportItemIdentity as String],
          let chain = first[kSecImportItemCertChain as String] as? [SecCertificate]
    else { throw NSError(domain: "p12", code: Int(status)) }
    return (identity as! SecIdentity, chain)
}

private nonisolated final class Recorded: @unchecked Sendable {
    private let lock = NSLock()
    private var stored: Data?
    var value: Data? { lock.withLock { stored } }
    func set(_ data: Data?) { lock.withLock { stored = data } }
}

private nonisolated final class Once: @unchecked Sendable {
    private let lock = NSLock()
    private var taken = false
    func take() -> Bool { lock.withLock { defer { taken = true }; return !taken } }
}

/// A computer's `pu-device/1` edge and bridge in one, as small as the device needs: TLS 1.3 with the
/// given identity, ALPN as given, the client's certificate required. It records the device's
/// certificate, its `device_proof` (checked against this session's exporter) and its upgrade
/// request, then answers as `respond` says.
private nonisolated final class LoopbackDeviceServer: @unchecked Sendable {
    enum Respond: Sendable {
        /// 101, the hello (from `hello(memberID:)`), then echoes each text message back.
        case session(hello: String)
        case busy
        case silent
    }

    private let listener: NWListener
    private let queue = DispatchQueue(label: "pu.test.device.server")
    private let respond: Respond
    private let expectProof: Bool
    private let lock = NSLock()
    private var state: (proof: Data?, exporter: Data?, request: String?) = (nil, nil, nil)
    private let recorded: Recorded
    var clientCertificate: Data? { recorded.value }
    var proofSignature: Data? { lock.withLock { state.proof } }
    var exporter: Data? { lock.withLock { state.exporter } }
    var request: String? { lock.withLock { state.request } }

    /// Off: the server never answers the device's close frame, as a bridge that is slow or gone.
    private let answersClose: Bool

    init(identity p12: Data = F.computerIdentity, alpn: String = MeshDeviceUpgrade.alpn, expectProof: Bool = false,
         answersClose: Bool = true, respond: Respond) throws {
        self.answersClose = answersClose
        self.respond = respond
        self.expectProof = expectProof
        let (identity, chain) = try importIdentity(p12)
        let tls = NWProtocolTLS.Options()
        let options = tls.securityProtocolOptions
        sec_protocol_options_set_min_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_add_tls_application_protocol(options, alpn)
        sec_protocol_options_set_peer_authentication_required(options, true)
        var leaf: SecCertificate?
        SecIdentityCopyCertificate(identity, &leaf)
        let extra = chain.filter { SecCertificateCopyData($0) as Data != leaf.map { SecCertificateCopyData($0) as Data } }
        sec_protocol_options_set_local_identity(options, sec_identity_create_with_certificates(identity, extra as CFArray)!)
        let recorded = Recorded()
        self.recorded = recorded
        sec_protocol_options_set_verify_block(options, { _, trust, complete in
            let chain = SecTrustCopyCertificateChain(sec_trust_copy_ref(trust).takeRetainedValue()) as? [SecCertificate] ?? []
            recorded.set(chain.first.map { SecCertificateCopyData($0) as Data })
            complete(true)
        }, queue)
        listener = try NWListener(using: NWParameters(tls: tls), on: .any)
    }

    func start() async throws -> UInt16 {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<UInt16, Error>) in
            let once = Once()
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

    func stop() { listener.cancel() }

    private func serve(_ connection: NWConnection) {
        var buffer = Data()
        var proofRead = !expectProof
        var upgraded = false
        connection.stateUpdateHandler = { [self] state in
            guard case .ready = state else { return }
            let metadata = connection.metadata(definition: NWProtocolTLS.definition) as? NWProtocolTLS.Metadata
            let secret = metadata.flatMap { metadata in
                MeshDeviceProof.exporterLabel.withCString {
                    sec_protocol_metadata_create_secret(metadata.securityProtocolMetadata, MeshDeviceProof.exporterLabel.utf8.count, $0, 32)
                }
            }
            lock.withLock { self.state.exporter = secret.map { Data($0 as DispatchData) } }
        }
        func read() {
            connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { [self] content, _, done, error in
                if let content { buffer.append(content) }
                if !proofRead, let newline = buffer.firstIndex(of: 0x0A) {
                    let line = buffer[buffer.startIndex..<newline]
                    buffer = Data(buffer[(newline + 1)...])
                    let object = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any]
                    lock.withLock { self.state.proof = (object?["sig"] as? String).flatMap { Data(base64Encoded: $0) } }
                    proofRead = true
                }
                if proofRead, !upgraded, let end = buffer.firstRange(of: Data("\r\n\r\n".utf8)) {
                    let head = String(decoding: buffer[buffer.startIndex..<end.lowerBound], as: UTF8.self)
                    buffer = Data(buffer[end.upperBound...])
                    lock.withLock { self.state.request = head }
                    upgraded = true
                    answer(head, on: connection)
                } else if upgraded, case .session = respond {
                    echo(&buffer, on: connection)
                }
                if error == nil && !done { read() }
            }
        }
        connection.start(queue: queue)
        read()
    }

    private func answer(_ head: String, on connection: NWConnection) {
        switch respond {
        case .silent: return
        case .busy:
            let body = #"{"code":"PEER_BUSY"}"#
            let response = "HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/json\r\nContent-Length: \(body.utf8.count)\r\nConnection: close\r\n\r\n\(body)"
            connection.send(content: Data(response.utf8), completion: .contentProcessed { _ in connection.cancel() })
        case let .session(hello):
            let key = head.components(separatedBy: "\r\n").first { $0.lowercased().hasPrefix("sec-websocket-key:") }
                .map { String($0.dropFirst("sec-websocket-key:".count)).trimmingCharacters(in: .whitespaces) } ?? ""
            let response = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                + "Sec-WebSocket-Accept: \(MeshDeviceUpgrade.accept(key: key))\r\n\r\n"
            // The hello and a ping arrive in the same read as the head.
            connection.send(content: Data(response.utf8) + serverFrame(1, Data(hello.utf8)) + serverFrame(9, Data("hi".utf8)),
                            completion: .contentProcessed { _ in })
        }
    }

    /// Echoes each whole client text frame back as two server frames, so one read completes two messages.
    private func echo(_ buffer: inout Data, on connection: NWConnection) {
        while let frame = Self.clientFrame(&buffer) {
            switch frame.opcode {
            case 1:
                connection.send(content: serverFrame(1, frame.payload) + serverFrame(1, Data("again".utf8)), completion: .contentProcessed { _ in })
            case 8:
                guard answersClose else { continue }
                connection.send(content: serverFrame(8, frame.payload), completion: .contentProcessed { _ in connection.cancel() })
            default: break
            }
        }
    }

    private static func clientFrame(_ buffer: inout Data) -> (opcode: UInt8, payload: Data)? {
        let bytes = [UInt8](buffer)
        guard bytes.count >= 2 else { return nil }
        var length = Int(bytes[1] & 0x7F), offset = 2
        if length == 126 { guard bytes.count >= 4 else { return nil }; length = Int(bytes[2]) << 8 | Int(bytes[3]); offset = 4 }
        guard bytes.count >= offset + 4 + length else { return nil }
        let frame = unmask(Data(bytes[0..<(offset + 4 + length)]))
        buffer = Data(bytes[(offset + 4 + length)...])
        return frame
    }
}

/// A TCP server that answers a ClientHello with one plaintext fatal alert.
private nonisolated final class RefusingServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "pu.test.device.refusing")
    private let alert: UInt8

    init(alert: UInt8) throws {
        self.alert = alert
        listener = try NWListener(using: .tcp, on: .any)
    }

    func start() async throws -> UInt16 {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<UInt16, Error>) in
            let once = Once()
            listener.stateUpdateHandler = { [listener] state in
                switch state {
                case .ready: if once.take() { continuation.resume(returning: listener.port!.rawValue) }
                case let .failed(error): if once.take() { continuation.resume(throwing: error) }
                default: break
                }
            }
            listener.newConnectionHandler = { [alert, queue] connection in
                connection.start(queue: queue)
                connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { _, _, _, _ in
                    connection.send(content: Data([0x15, 0x03, 0x03, 0x00, 0x02, 0x02, alert]),
                                    completion: .contentProcessed { _ in connection.cancel() })
                }
            }
            listener.start(queue: queue)
        }
    }

    func stop() { listener.cancel() }
}

private struct TimedOut: Error {}

/// Polls `condition` every 10 ms for up to 5 s.
private nonisolated func waitFor(_ condition: @escaping @Sendable () -> Bool) async throws {
    for _ in 0..<500 {
        if condition() { return }
        try await Task.sleep(nanoseconds: 10_000_000)
    }
    throw TimedOut()
}

/// `body`, or `TimedOut` after `seconds`: the loser is cancelled, and a session's receive ends
/// when its task is cancelled, so a missing message fails the test instead of hanging it.
private nonisolated func bounded<T: Sendable>(_ seconds: Double = 10, _ body: @escaping @Sendable () async throws -> T) async throws -> T {
    try await withThrowingTaskGroup(of: T?.self) { group in
        group.addTask { try await body() }
        group.addTask {
            try await Task.sleep(nanoseconds: UInt64(seconds * 1_000_000_000))
            return nil
        }
        defer { group.cancelAll() }
        guard let first = try await group.next(), let value = first else { throw TimedOut() }
        return value
    }
}

/// A byte stream whose pending read fails when it is cancelled (or told to fail).
private nonisolated final class CancellingStream: MeshByteStream, @unchecked Sendable {
    private let lock = NSLock()
    private var pending: CheckedContinuation<Data?, Error>?
    private var state = (reading: false, cancelled: false)
    var reading: Bool { lock.withLock { state.reading } }
    var cancelled: Bool { lock.withLock { state.cancelled } }

    func send(_ data: Data) async throws {}
    func receive() async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            lock.withLock {
                pending = continuation
                state.reading = true
            }
        }
    }
    func sendAndCancel(_ data: Data) { cancel() }
    func cancel() {
        lock.withLock { state.cancelled = true }
        fail()
    }
    func fail() {
        let continuation = lock.withLock { () -> CheckedContinuation<Data?, Error>? in
            defer { pending = nil }
            return pending
        }
        continuation?.resume(throwing: POSIXError(.ECANCELED))
    }
}

final class MeshDeviceSessionTests: XCTestCase {
    private func hello(computer: String = F.computer, member: String = F.device, adminEpoch: String = "1",
                       policyVersion: Int = 8) -> String {
        #"{"type":"device_hello","versions":[1],"features":["terminals"],"member_id":"\#(member)","mesh_id":"\#(F.meshId)","admin_epoch":\#(adminEpoch),"policy_version":\#(policyVersion),"computer":"\#(computer)"}"#
    }

    private static let enclaveKey = SoftwareKey(try! P256.Signing.PrivateKey(rawRepresentation: F.otherDeviceKey))

    /// The fixture device's credentials as the keychain gives them: outcome A's certificate, or B2's
    /// with the Secure Enclave key its extension names. `enclave` is offered either way; the
    /// certificate decides whether it signs.
    private func credentials(b2: Bool = false, enclave: (any MeshDeviceKey)? = nil) throws -> MeshDeviceCredentials {
        try MeshDeviceCredentials(identity: try importIdentity(b2 ? F.b2DeviceIdentity : F.deviceIdentity).0,
                                  certificateDER: b2 ? F.b2DeviceCert : F.deviceCert, enclaveKey: enclave)
    }

    private func open(_ port: UInt16, credentials: MeshDeviceCredentials? = nil, helloTimeout: Double = 15,
                      trust: MeshDeviceTrust = trust()) async throws -> MeshDeviceSession {
        var dialer = MeshDeviceDialer()
        dialer.helloTimeout = helloTimeout
        return try await dialer.open(computer: F.computer, direct: ["127.0.0.1:\(port)"], hub: [], trust: trust,
                                     credentials: try credentials ?? self.credentials(), now: fixtureNow)
    }

    private func failure(_ body: () async throws -> MeshDeviceSession) async -> MeshDeviceDialer.Failure? {
        do {
            let session = try await body()
            session.close()
            return nil
        } catch {
            return error as? MeshDeviceDialer.Failure
        }
    }

    /// Outcome A: the handshake is the proof, the upgrade names the device, the hello checks out,
    /// and the v1 wire runs as text messages (a ping answered on the way).
    func testGivenOutcomeATheDeviceShouldReachTheBridgeWithItsCertificate() async throws {
        let server = try LoopbackDeviceServer(respond: .session(hello: hello()))
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        defer { session.close() }
        XCTAssertEqual(session.hello, MeshDeviceHello(features: ["terminals"], policy: MeshPolicyRank(adminEpoch: 1, version: 8)))
        XCTAssertEqual(session.policyNotice, .newer(ours: MeshPolicyRank(adminEpoch: 1, version: 7), theirs: MeshPolicyRank(adminEpoch: 1, version: 8)), "the hello's policy 8 is newer than the cached 7")
        XCTAssertEqual(session.route, "127.0.0.1:\(port)")
        XCTAssertEqual(server.clientCertificate, F.deviceCert, "the device presents its member certificate")
        XCTAssertNil(server.proofSignature)
        let request = try XCTUnwrap(server.request)
        XCTAssertTrue(request.hasPrefix("GET /v1 HTTP/1.1"), request)
        XCTAssertTrue(request.contains("X-PointGuard-Client-ID: \(F.device)"))
        XCTAssertTrue(request.contains("Host: \(F.computer).mesh.pu"))
        try await session.send(#"{"op":"ping"}"#)
        let first = try await bounded { try await session.receive() }
        let second = try await bounded { try await session.receive() }
        XCTAssertEqual(first, #"{"op":"ping"}"#)
        XCTAssertEqual(second, "again", "two messages from one read are both delivered")
    }

    func testGivenTheReadersTaskIsCancelledTheSessionShouldClose() async throws {
        let server = try LoopbackDeviceServer(respond: .session(hello: hello()))
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        let reader = Task { try await session.receive() }
        try await Task.sleep(nanoseconds: 100_000_000)
        reader.cancel()
        let ended = try await bounded(5) { try await reader.value }
        XCTAssertNil(ended, "a cancelled read ends the session")
        let after = try await bounded(5) { try await session.receive() }
        XCTAssertNil(after)
    }

    /// B2: the first line is the signature, by the Secure Enclave key the certificate names, over
    /// this session's exporter.
    func testGivenB2TheDeviceShouldProveItsEnclaveKeyOverTheSessionsExporter() async throws {
        let server = try LoopbackDeviceServer(expectProof: true, respond: .session(hello: hello(member: F.otherDevice)))
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port, credentials: try credentials(b2: true, enclave: Self.enclaveKey),
                                     trust: trust(member: F.otherDevice))
        defer { session.close() }
        XCTAssertEqual(server.clientCertificate, F.b2DeviceCert)
        guard case let .present(spki)? = X509(der: try XCTUnwrap(server.clientCertificate))?.enclave else {
            return XCTFail("the B2 certificate names its Secure Enclave key")
        }
        let exporter = try XCTUnwrap(server.exporter)
        XCTAssertEqual(exporter.count, 32)
        let signature = try P256.Signing.ECDSASignature(derRepresentation: try XCTUnwrap(server.proofSignature))
        XCTAssertTrue(try P256.Signing.PublicKey(derRepresentation: spki).isValidSignature(signature, for: exporter),
                      "checked as the computer does: against the key in the certificate, over its own exporter")
        XCTAssertNotNil(server.request, "the upgrade follows the proof")
    }

    /// Review 1: an outcome A certificate sends no proof, whatever key or setting is around: the
    /// device that enrolled under A and then had `mesh.keyProvider` set to b2 still reaches the bridge.
    func testGivenAnOutcomeACertificateNoProofIsSentEvenWithAnEnclaveKeyAtHand() async throws {
        let server = try LoopbackDeviceServer(respond: .session(hello: hello()))
        let port = try await server.start()
        defer { server.stop() }
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "pu.test.\(UUID().uuidString)"))
        MeshKeyProvider.set(.enclaveProof, defaults)
        let session = try await open(port, credentials: try credentials(b2: false, enclave: Self.enclaveKey))
        defer { session.close() }
        XCTAssertNil(server.proofSignature)
        XCTAssertTrue(try XCTUnwrap(server.request).hasPrefix("GET /v1 HTTP/1.1"), "nothing ahead of the upgrade")
        XCTAssertEqual(session.policyNotice, .newer(ours: MeshPolicyRank(adminEpoch: 1, version: 7), theirs: MeshPolicyRank(adminEpoch: 1, version: 8)))
    }

    /// Review 1, the other way: a B2 certificate never dials without its proof, and never with
    /// another Secure Enclave key.
    func testGivenAB2CertificateTheCredentialsNeedItsOwnEnclaveKey() throws {
        XCTAssertNil(try credentials().proofKey)
        XCTAssertNil(try credentials(enclave: Self.enclaveKey).proofKey)
        XCTAssertNotNil(try credentials(b2: true, enclave: Self.enclaveKey).proofKey)
        XCTAssertThrowsError(try credentials(b2: true)) {
            XCTAssertEqual($0 as? MeshDeviceCredentials.Failure, .noEnclaveKey)
        }
        XCTAssertThrowsError(try credentials(b2: true, enclave: SoftwareKey())) {
            XCTAssertEqual($0 as? MeshDeviceCredentials.Failure, .enclaveMismatch)
        }
        let identity = try importIdentity(F.deviceIdentity).0
        XCTAssertThrowsError(try MeshDeviceCredentials(identity: identity, certificateDER: F.b2MalformedCert, enclaveKey: Self.enclaveKey)) {
            XCTAssertEqual($0 as? MeshDeviceCredentials.Failure, .malformedCertificate)
        }
    }

    /// Review 2: cancelling a dial after the handshake (waiting for the 101 here) is a cancellation,
    /// not a failed route.
    func testGivenADialCancelledDuringTheUpgradeShouldThrowCancellation() async throws {
        let server = try LoopbackDeviceServer(respond: .silent)
        let port = try await server.start()
        defer { server.stop() }
        let dial = Task { try await open(port) }
        try await waitFor { server.request != nil }
        dial.cancel()
        do {
            let session = try await bounded(5) { try await dial.value }
            session.close()
            XCTFail("a cancelled dial opened a session")
        } catch is CancellationError {
        } catch {
            XCTFail("a cancelled dial reported \(error)")
        }
    }

    /// Review 3, over a transport whose cancelled read fails (as `NWConnection` can over a real
    /// network with ECANCELED): the cancelled read still ends with nil, not that error.
    func testGivenACancelledReadWhoseTransportFailsShouldReturnNil() async throws {
        let bytes = CancellingStream()
        let session = MeshDeviceSession(bytes: bytes, route: "test")
        let reader = Task { try await session.receive() }
        try await waitFor { bytes.reading }
        reader.cancel()
        do {
            let ended = try await bounded(5) { try await reader.value }
            XCTAssertNil(ended)
        } catch {
            XCTFail("a cancelled read threw \(error)")
        }
        XCTAssertTrue(bytes.cancelled)
        // A transport error on a session nobody closed is still an error.
        let failing = CancellingStream()
        let open = MeshDeviceSession(bytes: failing, route: "test")
        let pending = Task { try await open.receive() }
        try await waitFor { failing.reading }
        failing.fail()
        do {
            _ = try await bounded(5) { try await pending.value }
            XCTFail("a transport error on an open session was swallowed")
        } catch is TimedOut {
            XCTFail("timed out")
        } catch {}
    }

    /// Review 3: a cancelled read ends with nil even when the bridge never answers the close, so the
    /// read under it is cut off by the connection's own cancel.
    func testGivenACancelledReadAndASilentBridgeShouldReturnNil() async throws {
        let server = try LoopbackDeviceServer(answersClose: false, respond: .session(hello: hello()))
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        let reader = Task { try await session.receive() }
        try await Task.sleep(nanoseconds: 100_000_000)
        reader.cancel()
        do {
            let ended = try await bounded(5) { try await reader.value }
            XCTAssertNil(ended, "a cancelled read ends the session")
        } catch {
            XCTFail("a cancelled read threw \(error)")
        }
        let after = try await bounded(5) { try await session.receive() }
        XCTAssertNil(after)
    }

    func testGivenTheBridgeIsBusyTheDeviceShouldBeToldToTryLater() async throws {
        let server = try LoopbackDeviceServer(respond: .busy)
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port) }
        XCTAssertEqual(result, .busy)
    }

    func testGivenTheCachedPolicyIsCurrentNoRefreshIsAsked() async throws {
        let server = try LoopbackDeviceServer(respond: .session(hello: hello(policyVersion: 7)))
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        defer { session.close() }
        XCTAssertNil(session.policyNotice)
    }

    func testGivenAHelloForAnotherComputerTheSessionShouldEnd() async throws {
        let server = try LoopbackDeviceServer(respond: .session(hello: hello(computer: "m-aaaaaaaaaaaaaaaa")))
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port) }
        XCTAssertEqual(result, .hello(.wrong("computer")))
    }

    func testGivenNoHelloInTimeTheDialShouldTimeOut() async throws {
        let server = try LoopbackDeviceServer(respond: .silent)
        let port = try await server.start()
        defer { server.stop() }
        let started = Date()
        let result = await failure { try await open(port, helloTimeout: 0.5) }
        XCTAssertEqual(result, .timedOut)
        XCTAssertLessThan(Date().timeIntervalSince(started), 5)
    }

    func testGivenAnotherMembersCertificateTheDeviceShouldRefuseIt() async throws {
        let server = try LoopbackDeviceServer(identity: F.deviceServerIdentity, respond: .session(hello: hello()))
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port) }
        XCTAssertEqual(result, .route(.refusedIdentity(.wrongComputer)))
        XCTAssertNil(server.request, "nothing is sent to a computer the device didn't verify")
    }

    func testGivenARevokedComputerTheDeviceShouldRefuseIt() async throws {
        let server = try LoopbackDeviceServer(respond: .session(hello: hello()))
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port, trust: trust(revokedMembers: [F.computer])) }
        XCTAssertEqual(result, .route(.refusedIdentity(.policy("this computer is revoked"))))
    }

    /// Ruling 26: a computer that can't run the bridge answers `no_application_protocol` (alert
    /// 120) before its ServerHello, as rustls does; every route leads to it, so the dial ends.
    func testGivenAComputerThatDoesntOfferDeviceSessionsTheDialShouldSaySo() async throws {
        let server = try RefusingServer(alert: 120)
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port) }
        XCTAssertEqual(result, .route(.notOffered))
        // Another alert is a failed route, not "not offered".
        let other = try RefusingServer(alert: 80)
        let otherPort = try await other.start()
        defer { other.stop() }
        guard case .route(.failed)? = await failure({ try await open(otherPort) }) else { return XCTFail("alert 80") }
    }

    func testGivenNoRouteTheDialShouldFailAtOnce() async throws {
        let result = await failure {
            try await MeshDeviceDialer().open(computer: F.computer, direct: ["not an address"], hub: [], trust: trust(),
                                              credentials: try credentials(), now: fixtureNow)
        }
        XCTAssertEqual(result, .route(.noRoute))
    }
}
