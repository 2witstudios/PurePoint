import CryptoKit
import Network
import Security
import XCTest
@testable import PurePoint

// C45 on the device (MESH-PHONE; ruling 20): both Secure Enclave outcomes' keys and join requests,
// B2's per-session proof, the machine checked against the pinned root and cached policy,
// `device_hello`, and real `pu-device/3` sessions over loopback TLS 1.3 with the device's
// certificate. Software keys stand in for the Secure Enclave.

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
            .map(\.memberID), .failure(.policy("this machine is revoked")))
        XCTAssertEqual(trust(revokedMembers: [F.computer]).verifyComputer(chain: [F.computerCert], computer: F.computer, now: fixtureNow)
            .map(\.memberID), .failure(.policy("this machine is revoked")))
    }

    func testGivenAnEnrolmentTrustShouldReadItsPolicysRevocations() throws {
        let policy: [String: Any] = ["mesh_id": F.meshId, "version": 9,
                                     "revoked": [["id": "m-aaaaaaaaaaaaaaaa", "cert_serial": "0a", "at": 1, "reason": "lost"]]]
        let envelope = try JSONSerialization.data(withJSONObject: ["format": 2, "alg": "ES256", "policy": policy, "sig": ""])
        let enrollment = MeshEnrollment(meshID: F.meshId, memberID: F.device, memberCertDER: F.deviceCert, rootCertDER: F.root,
                                        policyEnvelope: envelope, policy: MeshPolicyRank(adminEpoch: 1, version: 9))
        let trust = MeshDeviceTrust(enrollment: enrollment, carried: [])
        XCTAssertEqual(trust, MeshDeviceTrust(meshID: F.meshId, memberID: F.device, rootCertDER: F.root,
                                              revokedMembers: ["m-aaaaaaaaaaaaaaaa"], revokedSerials: ["0a"], policy: MeshPolicyRank(adminEpoch: 1, version: 9)))
        // Revocations carried from an earlier admin set (delta review N1) are in force too.
        let carried = try MeshJSON.canonical(["id": "m-bbbbbbbbbbbbbbbb", "cert_serial": "0b", "at": 1, "reason": "lost"])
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

/// A machine's `pu-device/3` edge as small as the device needs: TLS 1.3 with the given identity, ALPN
/// as given, the client's certificate required. It records the device's certificate and its
/// `device_proof`, then runs the mux and answers `DeviceHello` with `hello`, or not at all.
private nonisolated final class LoopbackDeviceServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "pu.test.device.server")
    private let hello: MuxDaemon.Frame?
    private let expectProof: Bool
    private let lock = NSLock()
    private var state: (proof: Data?, exporter: Data?, daemon: MuxDaemon?) = (nil, nil, nil)
    private let recorded: Recorded
    var clientCertificate: Data? { recorded.value }
    var proofSignature: Data? { lock.withLock { state.proof } }
    var exporter: Data? { lock.withLock { state.exporter } }
    /// What the device asked over the mux, by kind.
    var asked: [String] { (lock.withLock { state.daemon }?.requests ?? []).compactMap { $0["type"] as? String } }

    init(identity p12: Data = F.computerIdentity, alpn: String = MeshDeviceDialer.alpn, expectProof: Bool = false,
         hello: MuxDaemon.Frame?) throws {
        self.hello = hello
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
        let daemon = MuxDaemon(out: { connection.send(content: $0, completion: .contentProcessed { _ in }) }) { [hello] request, channel in
            switch request["type"] as? String {
            case "device_hello": if let hello { channel.reply(hello) }
            case "health": channel.reply(["type": "health_report", "pid": 1, "uptime_seconds": 2, "protocol_version": DaemonProtocol.version, "agent_count": 3])
            default: break
            }
        }
        var buffer = Data()
        var proved = !expectProof
        connection.stateUpdateHandler = { [self] state in
            guard case .ready = state else { return }
            let metadata = connection.metadata(definition: NWProtocolTLS.definition) as? NWProtocolTLS.Metadata
            let secret = metadata.flatMap { metadata in
                MeshDeviceProof.exporterLabel.withCString {
                    sec_protocol_metadata_create_secret(metadata.securityProtocolMetadata, MeshDeviceProof.exporterLabel.utf8.count, $0, 32)
                }
            }
            lock.withLock {
                self.state.exporter = secret.map { Data($0 as DispatchData) }
                self.state.daemon = daemon
            }
            // The proof comes before the daemon's greeting.
            if proved { daemon.start() }
        }
        func read() {
            connection.receive(minimumIncompleteLength: 1, maximumLength: 65_536) { [self] content, _, done, error in
                buffer.append(content ?? Data())
                if !proved, let newline = buffer.firstIndex(of: 0x0A) {
                    let object = (try? JSONSerialization.jsonObject(with: buffer[..<newline])) as? [String: Any]
                    buffer = Data(buffer[(newline + 1)...])
                    lock.withLock { self.state.proof = (object?["sig"] as? String).flatMap { Data(base64Encoded: $0) } }
                    proved = true
                    daemon.start()
                }
                if proved, !buffer.isEmpty {
                    daemon.feed(buffer)
                    buffer = Data()
                }
                if error == nil && !done { read() }
            }
        }
        connection.start(queue: queue)
        read()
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

/// `body`, or `TimedOut` after `seconds`: the loser is cancelled, so a missing answer fails the test
/// instead of hanging it.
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

final class MeshDeviceSessionTests: XCTestCase {
    private func hello(machine: String = F.computer, member: String = F.device, mesh: String = F.meshId, adminEpoch: Any = 1,
                       policyVersion: Int = 8) -> MuxDaemon.Frame {
        MuxDaemon.hello(machine: machine, member: member, mesh: mesh, adminEpoch: adminEpoch, policyVersion: policyVersion)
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

    /// Outcome A: the handshake is the proof, the hello checks out, and the daemon answers over the mux.
    func testGivenOutcomeATheDeviceShouldReachTheDaemonWithItsCertificate() async throws {
        let server = try LoopbackDeviceServer(hello: hello())
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        defer { session.close() }
        XCTAssertEqual(session.hello.machine, F.computer)
        XCTAssertEqual(session.policyNotice, .newer(ours: MeshPolicyRank(adminEpoch: 1, version: 7), theirs: MeshPolicyRank(adminEpoch: 1, version: 8)), "the hello's policy 8 is newer than the cached 7")
        XCTAssertEqual(session.route, "127.0.0.1:\(port)")
        XCTAssertEqual(server.clientCertificate, F.deviceCert, "the device presents its member certificate")
        XCTAssertNil(server.proofSignature)
        let answer = try await bounded { try await session.client(for: F.computer).send(.health) }
        guard case .healthReport(_, _, DaemonProtocol.version, 3) = answer else { return XCTFail("\(answer)") }
        XCTAssertEqual(server.asked, ["device_hello", "health"])
    }

    func testGivenAClosedSessionItsRequestsShouldEndAndFail() async throws {
        let server = try LoopbackDeviceServer(hello: hello())
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        let client = session.client(for: F.computer)
        let waiting = Task { try await client.send(.meshPresence) }
        try await waitFor { server.asked.contains("mesh_presence") }
        session.close()
        for request in [waiting, Task { try await client.send(.health) }] {
            do {
                _ = try await bounded(5) { try await request.value }
                XCTFail("the session is closed")
            } catch is TimedOut {
                XCTFail("a request outlived its session")
            } catch {}
        }
        XCTAssertFalse(session.mux.isOpen)
    }

    /// B2: the first line is the signature, by the Secure Enclave key the certificate names, over
    /// this session's exporter.
    func testGivenB2TheDeviceShouldProveItsEnclaveKeyOverTheSessionsExporter() async throws {
        let server = try LoopbackDeviceServer(expectProof: true, hello: hello(member: F.otherDevice))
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
        XCTAssertEqual(server.asked, ["device_hello"], "the mux follows the proof")
    }

    /// Review 1: an outcome A certificate sends no proof, whatever key or setting is around: the
    /// device that enrolled under A and then had `mesh.keyProvider` set to b2 still reaches the daemon.
    func testGivenAnOutcomeACertificateNoProofIsSentEvenWithAnEnclaveKeyAtHand() async throws {
        let server = try LoopbackDeviceServer(hello: hello())
        let port = try await server.start()
        defer { server.stop() }
        let defaults = try XCTUnwrap(UserDefaults(suiteName: "pu.test.\(UUID().uuidString)"))
        MeshKeyProvider.set(.enclaveProof, defaults)
        let session = try await open(port, credentials: try credentials(b2: false, enclave: Self.enclaveKey))
        defer { session.close() }
        XCTAssertNil(server.proofSignature)
        XCTAssertEqual(server.asked, ["device_hello"], "nothing ahead of the mux")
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

    /// Review 2: cancelling a dial after the handshake (waiting for the hello here) is a cancellation,
    /// not a failed route.
    func testGivenADialCancelledDuringTheHelloShouldThrowCancellation() async throws {
        let server = try LoopbackDeviceServer(hello: nil)
        let port = try await server.start()
        defer { server.stop() }
        let dial = Task { try await open(port) }
        try await waitFor { !server.asked.isEmpty }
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

    /// The daemon's own reason, by code: the device says what to do about each (`MeshSessionEnd`).
    func testGivenTheDaemonRefusesTheHelloTheDialShouldGiveItsCode() async throws {
        for code in ["PROTOCOL_MISMATCH", "REVOKED", "PEER_BUSY"] {
            let server = try LoopbackDeviceServer(hello: ["type": "error", "code": code, "message": "why"])
            let port = try await server.start()
            defer { server.stop() }
            let result = await failure { try await open(port) }
            guard case .refused(code, _)? = result else { return XCTFail("\(code): \(String(describing: result))") }
        }
    }

    func testGivenTheCachedPolicyIsCurrentNoRefreshIsAsked() async throws {
        let server = try LoopbackDeviceServer(hello: hello(policyVersion: 7))
        let port = try await server.start()
        defer { server.stop() }
        let session = try await open(port)
        defer { session.close() }
        XCTAssertNil(session.policyNotice)
    }

    func testGivenAHelloForAnotherPeerTheSessionShouldEnd() async throws {
        let cases: [(MuxDaemon.Frame, String)] = [
            (hello(machine: "m-aaaaaaaaaaaaaaaa"), "machine"), (hello(member: F.otherDevice), "member_id"),
            (hello(mesh: F.otherMeshId), "mesh_id"), (hello(adminEpoch: 0), "admin_epoch"), (["type": "ok"], "type"),
        ]
        for (hello, field) in cases {
            let pipe = MemoryPipe()
            _ = MuxDaemon.machine(on: pipe, hello: hello)
            let mux = try await DeviceMux.start(pipe)
            let result = await failure { try await MeshDeviceSession.start(mux, machine: F.computer, trust: trust(), route: "r") }
            XCTAssertEqual(result, .hello(field))
            XCTAssertFalse(mux.isOpen, field)
        }
    }

    func testGivenNoHelloInTimeTheDialShouldTimeOut() async throws {
        let server = try LoopbackDeviceServer(hello: nil)
        let port = try await server.start()
        defer { server.stop() }
        let started = Date()
        let result = await failure { try await open(port, helloTimeout: 0.5) }
        XCTAssertEqual(result, .timedOut)
        XCTAssertLessThan(Date().timeIntervalSince(started), 5)
    }

    func testGivenAnotherMembersCertificateTheDeviceShouldRefuseIt() async throws {
        let server = try LoopbackDeviceServer(identity: F.deviceServerIdentity, hello: hello())
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port) }
        XCTAssertEqual(result, .route(.refusedIdentity(.wrongComputer)))
        XCTAssertEqual(server.asked, [], "nothing is sent to a machine the device didn't verify")
    }

    func testGivenARevokedComputerTheDeviceShouldRefuseIt() async throws {
        let server = try LoopbackDeviceServer(hello: hello())
        let port = try await server.start()
        defer { server.stop() }
        let result = await failure { try await open(port, trust: trust(revokedMembers: [F.computer])) }
        XCTAssertEqual(result, .route(.refusedIdentity(.policy("this machine is revoked"))))
    }

    /// Ruling 26: a machine that takes no device sessions answers `no_application_protocol` (alert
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
