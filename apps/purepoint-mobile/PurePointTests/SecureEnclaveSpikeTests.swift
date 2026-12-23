import CryptoKit
import Foundation
import Network
import Security
import XCTest

// P5 Secure Enclave spike (Hub mesh plan §9, MESH-APP / MESH-PHONE block, Rev 2.8 ruling 5; C45).
//
// Question: can a P-256 key that lives in the Secure Enclave, and is never exported, back the
// client identity of a Network.framework TLS 1.3 connection on iOS, with ALPN `pu-device/3` and
// an ECDSA P-256 SHA-256 signature? If it can't, P5 stops for a ruling; it never falls back to an
// exportable key (D-H10).
//
// Runs on a real iPhone or iPad only: the simulator has no Secure Enclave, so these tests skip
// there. Steps for the owner are in the PR description (pu/se-spike).
//
// `testSecureEnclaveKeyIsTheTLSClientIdentityOverLoopback` is self-contained: an in-process
// NWListener on 127.0.0.1 requires a client certificate and checks that the one it was shown
// carries the Secure Enclave key. `testSecureEnclaveKeyAgainstAnExternalServer` dials a server
// you run yourself (an `openssl s_server` on a Mac), which prints the peer signature algorithm.

final class SecureEnclaveSpikeTests: XCTestCase {
    static let alpn = "pu-device/3"
    static let clientTag = Data("pu.spike.se-client".utf8)
    static let serverTag = Data("pu.spike.loopback-server".utf8)
    static let clientLabel = "PurePoint SE spike client"
    static let serverLabel = "PurePoint SE spike loopback server"

    override func setUpWithError() throws {
        #if targetEnvironment(simulator)
        throw XCTSkip("The simulator has no Secure Enclave. Run this on a real iPhone or iPad.")
        #else
        guard SecureEnclave.isAvailable else { throw XCTSkip("This device has no Secure Enclave.") }
        #endif
    }

    // MARK: - The tests

    /// 1. The key is made in the Secure Enclave, with the accessibility C45 names, and cannot be
    ///    exported. 2. A certificate over it plus the key form a keychain `SecIdentity`.
    ///    3. That identity is the client side of a TLS 1.3 handshake with ALPN `pu-device/3`
    ///    against a listener that requires a client certificate and checks it carries this key.
    func testSecureEnclaveKeyIsTheTLSClientIdentityOverLoopback() async throws {
        let client = try SpikeIdentity.make(secureEnclave: true, tag: Self.clientTag, label: Self.clientLabel,
                                            commonName: "pu-se-spike-device", clientAuth: true)
        defer { client.remove() }
        try assertSecureEnclaveKey(client.privateKey)

        let server = try SpikeIdentity.make(secureEnclave: false, tag: Self.serverTag, label: Self.serverLabel,
                                            commonName: "localhost", clientAuth: false)
        defer { server.remove() }

        let listener = try LoopbackServer(identity: server.secIdentity, expectedClientKey: client.publicKeyX963)
        defer { listener.cancel() }
        let port = try await listener.start()

        let result = try await SpikeClient.exchange(
            host: "127.0.0.1", port: port, identity: client.secIdentity, pinnedServerKey: server.publicKeyX963)
        let seen = try XCTUnwrap(listener.observed, "the server saw no completed handshake")

        report([
            "client member key SPKI SHA-256": client.spkiSHA256,
            "client: TLS version": result.version,
            "client: ALPN": result.alpn ?? "none",
            "client: cipher suite": result.cipherSuite,
            "server: TLS version": seen.version,
            "server: ALPN": seen.alpn ?? "none",
            "server: client certificate key == SE public key": String(seen.clientKeyMatched),
            "server: client certificate signed with": seen.clientCertificateSignature,
            // TLS 1.3 allows only ecdsa_secp256r1_sha256 in CertificateVerify for a P-256 key,
            // so a completed handshake with this key means the SE signed with ECDSA P-256 SHA-256.
            "CertificateVerify scheme (implied by TLS 1.3 + P-256)": "ecdsa_secp256r1_sha256",
            "echo": result.echo,
        ])
        XCTAssertEqual(result.version, "TLS 1.3")
        XCTAssertEqual(seen.version, "TLS 1.3")
        XCTAssertEqual(result.alpn, Self.alpn)
        XCTAssertEqual(seen.alpn, Self.alpn)
        XCTAssertTrue(seen.clientKeyMatched, "the client certificate must carry the Secure Enclave key")
        XCTAssertEqual(seen.clientCertificateSignature, "ecdsa-with-SHA256")
        XCTAssertEqual(result.echo, "pong:ping\n")

        // The same server refuses a client that presents no certificate (TLS 1.3 alert, no reply).
        do {
            _ = try await SpikeClient.exchange(host: "127.0.0.1", port: port, identity: nil, pinnedServerKey: server.publicKeyX963)
            XCTFail("the server must refuse a client without a certificate")
        } catch {
            report(["refused without a client certificate": "\(error)"])
        }
    }

    /// Dials `PU_SE_SPIKE_HOST`:`PU_SE_SPIKE_PORT` (set in the scheme's Test environment) with the
    /// same Secure Enclave identity. The server certificate is not pinned here, so use it only
    /// against a server you run. Its output names the signature the client's CertificateVerify used.
    func testSecureEnclaveKeyAgainstAnExternalServer() async throws {
        let env = ProcessInfo.processInfo.environment
        guard let host = env["PU_SE_SPIKE_HOST"], !host.isEmpty,
              let port = env["PU_SE_SPIKE_PORT"].flatMap(UInt16.init).flatMap(NWEndpoint.Port.init(rawValue:))
        else { throw XCTSkip("Set PU_SE_SPIKE_HOST and PU_SE_SPIKE_PORT in the scheme's Test environment.") }

        let client = try SpikeIdentity.make(secureEnclave: true, tag: Self.clientTag, label: Self.clientLabel,
                                            commonName: "pu-se-spike-device", clientAuth: true)
        defer { client.remove() }
        try assertSecureEnclaveKey(client.privateKey)

        let result = try await SpikeClient.exchange(
            host: host, port: port, identity: client.secIdentity, pinnedServerKey: nil, awaitReply: false)
        report([
            "client member key SPKI SHA-256": client.spkiSHA256,
            "client: TLS version": result.version,
            "client: ALPN": result.alpn ?? "none",
            "client: cipher suite": result.cipherSuite,
            "server certificate SHA-256": result.serverCertificateSHA256 ?? "none",
            "echo": result.echo,
        ])
        XCTAssertEqual(result.version, "TLS 1.3")
        XCTAssertEqual(result.alpn, Self.alpn)
    }

    // MARK: - Checks and report

    private func assertSecureEnclaveKey(_ key: SecKey) throws {
        let attributes = try XCTUnwrap(SecKeyCopyAttributes(key) as? [CFString: Any])
        XCTAssertEqual(attributes[kSecAttrTokenID] as? String, kSecAttrTokenIDSecureEnclave as String,
                       "the private key must live in the Secure Enclave")
        XCTAssertEqual(attributes[kSecAttrKeyType] as? String, kSecAttrKeyTypeECSECPrimeRandom as String)
        XCTAssertEqual((attributes[kSecAttrKeySizeInBits] as? NSNumber)?.intValue, 256)
        var error: Unmanaged<CFError>?
        XCTAssertNil(SecKeyCopyExternalRepresentation(key, &error), "a Secure Enclave private key must not export")
        report(["private key export refused": error.map { String(describing: $0.takeRetainedValue()) } ?? "no error"])
    }

    private func report(_ lines: [String: String]) {
        let text = lines.sorted { $0.key < $1.key }.map { "\($0.key): \($0.value)" }.joined(separator: "\n")
        print("SE-SPIKE\n" + text)
        let attachment = XCTAttachment(string: text)
        attachment.name = "SE spike report"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}

// MARK: - Identity: a keychain key, a self-signed certificate over it, and the SecIdentity they form

struct SpikeIdentity {
    let privateKey: SecKey
    let certificate: SecCertificate
    let secIdentity: SecIdentity
    /// The public key as `04 || X || Y`.
    let publicKeyX963: Data
    let spkiSHA256: String
    let tag: Data
    let label: String

    enum Failure: Error, CustomStringConvertible {
        case step(String, OSStatus?, String?)
        var description: String {
            switch self {
            case let .step(step, status, detail):
                return [step, status.map { "OSStatus \($0)" }, detail].compactMap { $0 }.joined(separator: ": ")
            }
        }
    }

    /// Makes a permanent P-256 key (in the Secure Enclave when asked), a self-signed certificate
    /// for it, adds the certificate to the keychain, and reads back the identity they form.
    static func make(secureEnclave: Bool, tag: Data, label: String, commonName: String, clientAuth: Bool) throws -> Self {
        removeItems(tag: tag, label: label)

        var accessError: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(
            nil, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
            secureEnclave ? .privateKeyUsage : [], &accessError)
        else { throw Failure.step("SecAccessControlCreateWithFlags", nil, accessError.map { "\($0.takeRetainedValue())" }) }

        var attributes: [CFString: Any] = [
            kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom,
            kSecAttrKeySizeInBits: 256,
            kSecPrivateKeyAttrs: [
                kSecAttrIsPermanent: true,
                kSecAttrApplicationTag: tag,
                kSecAttrLabel: label,
                kSecAttrAccessControl: access,
            ] as [CFString: Any],
        ]
        if secureEnclave { attributes[kSecAttrTokenID] = kSecAttrTokenIDSecureEnclave }

        var keyError: Unmanaged<CFError>?
        guard let privateKey = SecKeyCreateRandomKey(attributes as CFDictionary, &keyError) else {
            throw Failure.step("SecKeyCreateRandomKey(secureEnclave: \(secureEnclave))", nil, keyError.map { "\($0.takeRetainedValue())" })
        }
        guard let publicKey = SecKeyCopyPublicKey(privateKey),
              let point = SecKeyCopyExternalRepresentation(publicKey, nil) as Data?
        else { throw Failure.step("SecKeyCopyPublicKey", nil, nil) }

        let der = try Certificate.selfSigned(publicKeyX963: point, commonName: commonName, clientAuth: clientAuth) { tbs in
            var signError: Unmanaged<CFError>?
            guard let signature = SecKeyCreateSignature(privateKey, .ecdsaSignatureMessageX962SHA256, tbs as CFData, &signError) as Data?
            else { throw Failure.step("SecKeyCreateSignature", nil, signError.map { "\($0.takeRetainedValue())" }) }
            return signature
        }
        guard let certificate = SecCertificateCreateWithData(nil, der as CFData) else {
            throw Failure.step("SecCertificateCreateWithData (the hand-built DER did not parse)", nil, nil)
        }

        let addStatus = SecItemAdd([
            kSecClass: kSecClassCertificate,
            kSecValueRef: certificate,
            kSecAttrLabel: label,
        ] as CFDictionary, nil)
        guard addStatus == errSecSuccess else { throw Failure.step("SecItemAdd(certificate)", addStatus, nil) }

        // iOS has no SecIdentityCreateWithCertificate: the keychain pairs a certificate with the key
        // whose application label (SHA-1 of the public key) matches the certificate's key hash.
        var found: CFTypeRef?
        let queryStatus = SecItemCopyMatching([
            kSecClass: kSecClassIdentity,
            kSecMatchLimit: kSecMatchLimitAll,
            kSecReturnRef: true,
        ] as CFDictionary, &found)
        guard queryStatus == errSecSuccess, let identities = found as? [SecIdentity] else {
            throw Failure.step("SecItemCopyMatching(identity)", queryStatus, nil)
        }
        let identity = identities.first { candidate in
            var candidateCertificate: SecCertificate?
            SecIdentityCopyCertificate(candidate, &candidateCertificate)
            return candidateCertificate.map { SecCertificateCopyData($0) as Data } == der
        }
        guard let identity else { throw Failure.step("no SecIdentity pairs the certificate with its key", nil, nil) }

        let spki = Certificate.subjectPublicKeyInfo(publicKeyX963: point)
        return Self(privateKey: privateKey, certificate: certificate, secIdentity: identity, publicKeyX963: point,
                    spkiSHA256: SHA256.hash(data: spki).map { String(format: "%02x", $0) }.joined(),
                    tag: tag, label: label)
    }

    /// Deletes the key and the certificate. The certificate goes by reference as well as by label:
    /// a file-based keychain (macOS) labels it with its common name instead.
    func remove() {
        SecItemDelete([kSecClass: kSecClassCertificate, kSecValueRef: certificate] as CFDictionary)
        Self.removeItems(tag: tag, label: label)
    }

    static func removeItems(tag: Data, label: String) {
        SecItemDelete([kSecClass: kSecClassKey, kSecAttrApplicationTag: tag] as CFDictionary)
        SecItemDelete([kSecClass: kSecClassCertificate, kSecAttrLabel: label] as CFDictionary)
    }
}

// MARK: - A minimal X.509 v3 certificate in DER (iOS has no API to create one)

enum Certificate {
    static let ecPublicKey: [UInt8] = [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]          // 1.2.840.10045.2.1
    static let prime256v1: [UInt8] = [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07]    // 1.2.840.10045.3.1.7
    static let ecdsaWithSHA256: [UInt8] = [0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02] // 1.2.840.10045.4.3.2
    static let commonNameOID: [UInt8] = [0x55, 0x04, 0x03]                                  // 2.5.4.3
    static let keyUsageOID: [UInt8] = [0x55, 0x1D, 0x0F]                                   // 2.5.29.15
    static let extKeyUsageOID: [UInt8] = [0x55, 0x1D, 0x25]                                // 2.5.29.37
    static let clientAuthOID: [UInt8] = [0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02]  // 1.3.6.1.5.5.7.3.2
    static let serverAuthOID: [UInt8] = [0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]  // 1.3.6.1.5.5.7.3.1

    static func subjectPublicKeyInfo(publicKeyX963: Data) -> Data {
        DER.sequence(DER.sequence(DER.oid(ecPublicKey) + DER.oid(prime256v1)) + DER.bitString(publicKeyX963))
    }

    static func selfSigned(
        publicKeyX963: Data, commonName: String, clientAuth: Bool, sign: (Data) throws -> Data
    ) throws -> Data {
        let algorithm = DER.sequence(DER.oid(ecdsaWithSHA256))
        let name = DER.sequence(DER.set(DER.sequence(DER.oid(commonNameOID) + DER.utf8String(commonName))))
        let now = Date()
        let validity = DER.sequence(DER.utcTime(now.addingTimeInterval(-3600)) + DER.utcTime(now.addingTimeInterval(86400 * 30)))
        var serial = [UInt8](repeating: 0, count: 16)
        _ = SecRandomCopyBytes(kSecRandomDefault, serial.count, &serial)
        serial[0] &= 0x7F
        serial[0] |= 0x01
        // keyUsage: critical, digitalSignature. extKeyUsage: clientAuth or serverAuth.
        let keyUsage = DER.sequence(DER.oid(keyUsageOID) + DER.boolean(true) + DER.octetString(DER.bitString(Data([0x80]), unused: 7)))
        let eku = DER.sequence(DER.oid(extKeyUsageOID) + DER.octetString(DER.sequence(DER.oid(clientAuth ? clientAuthOID : serverAuthOID))))
        let extensions = DER.tagged(3, DER.sequence(keyUsage + eku))
        let tbs = DER.sequence(
            DER.tagged(0, DER.integer(Data([0x02])))
                + DER.integer(Data(serial))
                + algorithm + name + validity + name
                + subjectPublicKeyInfo(publicKeyX963: publicKeyX963)
                + extensions)
        let signature = try sign(tbs)
        return DER.sequence(tbs + algorithm + DER.bitString(signature))
    }
}

enum DER {
    static func tlv(_ tag: UInt8, _ body: Data) -> Data {
        var out = Data([tag])
        if body.count < 0x80 {
            out.append(UInt8(body.count))
        } else {
            var length = body.count
            var bytes: [UInt8] = []
            while length > 0 { bytes.insert(UInt8(length & 0xFF), at: 0); length >>= 8 }
            out.append(0x80 | UInt8(bytes.count))
            out.append(contentsOf: bytes)
        }
        return out + body
    }
    static func sequence(_ body: Data) -> Data { tlv(0x30, body) }
    static func set(_ body: Data) -> Data { tlv(0x31, body) }
    static func oid(_ bytes: [UInt8]) -> Data { tlv(0x06, Data(bytes)) }
    static func integer(_ bytes: Data) -> Data { tlv(0x02, bytes) }
    static func boolean(_ value: Bool) -> Data { tlv(0x01, Data([value ? 0xFF : 0x00])) }
    static func octetString(_ body: Data) -> Data { tlv(0x04, body) }
    static func utf8String(_ text: String) -> Data { tlv(0x0C, Data(text.utf8)) }
    static func bitString(_ body: Data, unused: UInt8 = 0) -> Data { tlv(0x03, Data([unused]) + body) }
    static func tagged(_ number: UInt8, _ body: Data) -> Data { tlv(0xA0 | number, body) }
    static func utcTime(_ date: Date) -> Data {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = TimeZone(identifier: "UTC")
        formatter.dateFormat = "yyMMddHHmmss'Z'"
        return tlv(0x17, Data(formatter.string(from: date).utf8))
    }
}

// MARK: - TLS options shared by both ends

enum SpikeTLS {
    /// `identity` nil only for the refusal check: a client that presents no certificate.
    static func options(identity: SecIdentity?, server: Bool, verify: @escaping (SecTrust) -> Bool) throws -> NWProtocolTLS.Options {
        let tls = NWProtocolTLS.Options()
        let options = tls.securityProtocolOptions
        if let identity {
            guard let secIdentity = sec_identity_create(identity) else {
                throw SpikeIdentity.Failure.step("sec_identity_create", nil, nil)
            }
            sec_protocol_options_set_local_identity(options, secIdentity)
        }
        sec_protocol_options_set_min_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_set_max_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_add_tls_application_protocol(options, SecureEnclaveSpikeTests.alpn)
        if server { sec_protocol_options_set_peer_authentication_required(options, true) }
        sec_protocol_options_set_verify_block(options, { _, trust, complete in
            complete(verify(sec_trust_copy_ref(trust).takeRetainedValue()))
        }, DispatchQueue(label: "pu.spike.verify"))
        return tls
    }

    static func leaf(_ trust: SecTrust) -> SecCertificate? {
        (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first
    }

    static func keyBytes(_ certificate: SecCertificate) -> Data? {
        SecCertificateCopyKey(certificate).flatMap { SecKeyCopyExternalRepresentation($0, nil) as Data? }
    }

    struct Negotiated {
        let version: String
        let alpn: String?
        let cipherSuite: String
    }

    static func negotiated(_ connection: NWConnection) -> Negotiated? {
        guard let metadata = connection.metadata(definition: NWProtocolTLS.definition) as? NWProtocolTLS.Metadata else { return nil }
        let sec = metadata.securityProtocolMetadata
        let version: String
        switch sec_protocol_metadata_get_negotiated_tls_protocol_version(sec) {
        case .TLSv13: version = "TLS 1.3"
        case .TLSv12: version = "TLS 1.2"
        default: version = "other"
        }
        let alpn = sec_protocol_metadata_get_negotiated_protocol(sec).map { String(cString: $0) }
        let suite = sec_protocol_metadata_get_negotiated_tls_ciphersuite(sec)
        return Negotiated(version: version, alpn: alpn, cipherSuite: String(format: "0x%04X", suite.rawValue))
    }

    /// Reads the signature algorithm OID from the certificate's DER (its second element).
    static func signatureAlgorithm(_ certificate: SecCertificate) -> String {
        let der = SecCertificateCopyData(certificate) as Data
        let marker = Data([0x06, 0x08]) + Data(Certificate.ecdsaWithSHA256)
        return der.range(of: marker) != nil ? "ecdsa-with-SHA256" : "other"
    }
}

// MARK: - The in-process server: requires a client certificate and records what it saw

final class LoopbackServer {
    struct Observed {
        let version: String
        let alpn: String?
        let clientKeyMatched: Bool
        let clientCertificateSignature: String
    }

    private let listener: NWListener
    private let queue = DispatchQueue(label: "pu.spike.server")
    private let lock = NSLock()
    private var _observed: Observed?
    private var clientKeyMatched = false
    private var clientSignature = "none"
    var observed: Observed? { lock.lock(); defer { lock.unlock() }; return _observed }

    init(identity: SecIdentity, expectedClientKey: Data) throws {
        var tls: NWProtocolTLS.Options!
        weak var weakSelf: LoopbackServer?
        tls = try SpikeTLS.options(identity: identity, server: true) { trust in
            guard let leaf = SpikeTLS.leaf(trust) else { return false }
            let matched = SpikeTLS.keyBytes(leaf) == expectedClientKey
            if let server = weakSelf {
                server.lock.lock()
                server.clientKeyMatched = matched
                server.clientSignature = SpikeTLS.signatureAlgorithm(leaf)
                server.lock.unlock()
            }
            return matched
        }
        let parameters = NWParameters(tls: tls, tcp: NWProtocolTCP.Options())
        parameters.acceptLocalOnly = true
        parameters.requiredInterfaceType = .loopback
        listener = try NWListener(using: parameters, on: .any)
        weakSelf = self
    }

    func start() async throws -> NWEndpoint.Port {
        listener.newConnectionHandler = { [weak self] connection in self?.serve(connection) }
        return try await withCheckedThrowingContinuation { continuation in
            var resumed = false
            listener.stateUpdateHandler = { [listener] state in
                guard !resumed else { return }
                switch state {
                case .ready:
                    resumed = true
                    continuation.resume(returning: listener.port!)
                case .failed(let error):
                    resumed = true
                    continuation.resume(throwing: error)
                default: break
                }
            }
            listener.start(queue: queue)
        }
    }

    private func serve(_ connection: NWConnection) {
        connection.stateUpdateHandler = { [weak self] state in
            guard let self, case .ready = state else { return }
            let negotiated = SpikeTLS.negotiated(connection)
            self.lock.lock()
            self._observed = Observed(version: negotiated?.version ?? "unknown", alpn: negotiated?.alpn,
                                      clientKeyMatched: self.clientKeyMatched,
                                      clientCertificateSignature: self.clientSignature)
            self.lock.unlock()
            connection.receive(minimumIncompleteLength: 1, maximumLength: 64) { data, _, _, _ in
                let reply = Data("pong:".utf8) + (data ?? Data())
                connection.send(content: reply, completion: .contentProcessed { _ in })
            }
        }
        connection.start(queue: queue)
    }

    func cancel() { listener.cancel() }
}

// MARK: - The client: the Secure Enclave identity, one round trip

enum SpikeClient {
    struct Result {
        let version: String
        let alpn: String?
        let cipherSuite: String
        let serverCertificateSHA256: String?
        let echo: String
    }

    enum Failure: Error, CustomStringConvertible {
        case connection(String)
        case timedOut
        var description: String {
            switch self {
            case .connection(let detail): return "connection failed: \(detail)"
            case .timedOut: return "timed out after 20 s"
            }
        }
    }

    /// `awaitReply` false against a server that doesn't answer (a plain `openssl s_server`): the
    /// handshake completing, then "ping" being sent, is the result.
    static func exchange(
        host: String, port: NWEndpoint.Port, identity: SecIdentity?, pinnedServerKey: Data?, awaitReply: Bool = true
    ) async throws -> Result {
        var serverCertificateHash: String?
        let tls = try SpikeTLS.options(identity: identity, server: false) { trust in
            guard let leaf = SpikeTLS.leaf(trust) else { return false }
            serverCertificateHash = SHA256.hash(data: SecCertificateCopyData(leaf) as Data).map { String(format: "%02x", $0) }.joined()
            guard let pinnedServerKey else { return true }
            return SpikeTLS.keyBytes(leaf) == pinnedServerKey
        }
        let connection = NWConnection(host: NWEndpoint.Host(host), port: port,
                                      using: NWParameters(tls: tls, tcp: NWProtocolTCP.Options()))
        let queue = DispatchQueue(label: "pu.spike.client")
        defer { connection.cancel() }

        return try await withThrowingTaskGroup(of: Result.self) { group in
            group.addTask {
                try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Result, Error>) in
                    var finished = false
                    func finish(_ outcome: Swift.Result<Result, Error>) {
                        guard !finished else { return }
                        finished = true
                        continuation.resume(with: outcome)
                    }
                    connection.stateUpdateHandler = { state in
                        switch state {
                        case .ready:
                            let negotiated = SpikeTLS.negotiated(connection)
                            connection.send(content: Data("ping\n".utf8), completion: .contentProcessed { error in
                                if let error { finish(.failure(Failure.connection("send: \(error)"))); return }
                                if !awaitReply {
                                    finish(.success(Result(
                                        version: negotiated?.version ?? "unknown", alpn: negotiated?.alpn,
                                        cipherSuite: negotiated?.cipherSuite ?? "unknown",
                                        serverCertificateSHA256: serverCertificateHash, echo: "(not awaited)")))
                                }
                            })
                            guard awaitReply else { return }
                            connection.receive(minimumIncompleteLength: 1, maximumLength: 64) { data, _, _, error in
                                if let error { finish(.failure(Failure.connection("receive: \(error)"))); return }
                                guard let data, !data.isEmpty else { finish(.failure(Failure.connection("closed with no reply"))); return }
                                finish(.success(Result(
                                    version: negotiated?.version ?? "unknown", alpn: negotiated?.alpn,
                                    cipherSuite: negotiated?.cipherSuite ?? "unknown",
                                    serverCertificateSHA256: serverCertificateHash,
                                    echo: String(decoding: data, as: UTF8.self))))
                            }
                        case .waiting(let error): finish(.failure(Failure.connection("waiting: \(error)")))
                        case .failed(let error): finish(.failure(Failure.connection("\(error)")))
                        default: break
                        }
                    }
                    connection.start(queue: queue)
                }
            }
            group.addTask {
                try await Task.sleep(nanoseconds: 20_000_000_000)
                throw Failure.timedOut
            }
            let result = try await group.next()!
            group.cancelAll()
            return result
        }
    }
}
