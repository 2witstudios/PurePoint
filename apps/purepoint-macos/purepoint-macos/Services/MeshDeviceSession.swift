import CryptoKit
import Foundation
import Network
import Security

// The device's side of C45 `pu-device/1` over Network.framework (MESH-PHONE; #585, ruling 20): its
// keys in the keychain under either Secure Enclave outcome, C47's race over the computer's routes
// with the device's certificate and its own check of the computer's, B2's `device_proof`, the
// upgrade to the bridge's v1 WebSocket and `device_hello`. The wire's pure parts are in
// Models/MeshDeviceWire.swift. The iPhone and the iPad both compile this.

// MARK: - The keychain

/// The device's keys and certificate in the data-protection keychain, this device only and never
/// synchronised. The Secure Enclave key is made with `kSecAttrTokenIDSecureEnclave` and never
/// leaves it; without a Secure Enclave there is no device identity (D-H10: never a software key by
/// default). Under B2 the TLS key is a keychain P-256 key beside it.
nonisolated struct MeshDeviceKeychain: Sendable {
    var enclaveTag = "dev.purepoint.mesh.device.enclave"
    var tlsTag = "dev.purepoint.mesh.device.tls"
    var certificateLabel = "dev.purepoint.mesh.device"

    enum Failure: Error, Equatable {
        case noSecureEnclave
        case status(String, OSStatus)
        /// No keychain identity pairs the certificate with the device's TLS key.
        case noIdentity
    }

    /// The keys `provider` uses, made the first time when `create` is set; nil when they don't
    /// exist and `create` isn't.
    func keys(_ provider: MeshKeyProvider, create: Bool) throws -> MeshDeviceKeys? {
        guard SecureEnclave.isAvailable else { throw Failure.noSecureEnclave }
        guard let enclave = try key(tag: enclaveTag, enclave: true, create: create) else { return nil }
        switch provider {
        case .enclaveIdentity:
            return MeshDeviceKeys(provider: provider, tlsKey: MeshSecKeyDeviceKey(privateKey: enclave),
                                  enclaveKey: MeshSecKeyDeviceKey(privateKey: enclave))
        case .enclaveProof:
            guard let tls = try key(tag: tlsTag, enclave: false, create: create) else { return nil }
            return MeshDeviceKeys(provider: provider, tlsKey: MeshSecKeyDeviceKey(privateKey: tls),
                                  enclaveKey: MeshSecKeyDeviceKey(privateKey: enclave))
        }
    }

    /// Keeps the approved member certificate (C46) so the keychain pairs it with its key.
    func storeCertificate(_ der: Data) throws {
        guard let certificate = SecCertificateCreateWithData(nil, der as CFData) else {
            throw Failure.status("SecCertificateCreateWithData", errSecDecode)
        }
        SecItemDelete([kSecClass: kSecClassCertificate, kSecAttrLabel: certificateLabel,
                       kSecUseDataProtectionKeychain: true] as CFDictionary)
        let status = SecItemAdd([
            kSecClass: kSecClassCertificate, kSecValueRef: certificate, kSecAttrLabel: certificateLabel,
            kSecAttrAccessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly, kSecUseDataProtectionKeychain: true,
        ] as CFDictionary, nil)
        guard status == errSecSuccess else { throw Failure.status("SecItemAdd(certificate)", status) }
    }

    /// The TLS identity: the stored certificate with its key. iOS has no
    /// `SecIdentityCreateWithCertificate`; the keychain pairs a certificate with the key whose
    /// public key hash it carries, so the device's identity is the one holding its certificate.
    func identity(certificateDER: Data) throws -> SecIdentity {
        var found: CFTypeRef?
        let status = SecItemCopyMatching([
            kSecClass: kSecClassIdentity, kSecReturnRef: true, kSecMatchLimit: kSecMatchLimitAll,
            kSecUseDataProtectionKeychain: true,
        ] as CFDictionary, &found)
        guard status == errSecSuccess, let identities = found as? [SecIdentity] else {
            throw status == errSecItemNotFound ? Failure.noIdentity : Failure.status("SecItemCopyMatching(identity)", status)
        }
        for identity in identities {
            var certificate: SecCertificate?
            if SecIdentityCopyCertificate(identity, &certificate) == errSecSuccess, let certificate,
               SecCertificateCopyData(certificate) as Data == certificateDER {
                return identity
            }
        }
        throw Failure.noIdentity
    }

    /// Leaving the mesh, or a revoked device starting again: a new invite needs a new key (C46).
    func remove() {
        for tag in [enclaveTag, tlsTag] {
            SecItemDelete([kSecClass: kSecClassKey, kSecAttrApplicationTag: Data(tag.utf8),
                           kSecUseDataProtectionKeychain: true] as CFDictionary)
        }
        SecItemDelete([kSecClass: kSecClassCertificate, kSecAttrLabel: certificateLabel,
                       kSecUseDataProtectionKeychain: true] as CFDictionary)
    }

    private func key(tag: String, enclave: Bool, create: Bool) throws -> SecKey? {
        var found: CFTypeRef?
        var query: [CFString: Any] = [
            kSecClass: kSecClassKey, kSecAttrApplicationTag: Data(tag.utf8), kSecAttrKeyClass: kSecAttrKeyClassPrivate,
            kSecReturnRef: true, kSecUseDataProtectionKeychain: true,
        ]
        if enclave { query[kSecAttrTokenID] = kSecAttrTokenIDSecureEnclave }
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status == errSecSuccess, let found { return (found as! SecKey) }
        guard status == errSecItemNotFound else { throw Failure.status("SecItemCopyMatching(key)", status) }
        guard create else { return nil }
        var error: Unmanaged<CFError>?
        guard let access = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly,
                                                           enclave ? .privateKeyUsage : [], &error)
        else { throw error?.takeRetainedValue() as Error? ?? Failure.status("SecAccessControlCreateWithFlags", errSecParam) }
        var attributes: [CFString: Any] = [
            kSecAttrKeyType: kSecAttrKeyTypeECSECPrimeRandom, kSecAttrKeySizeInBits: 256,
            kSecUseDataProtectionKeychain: true, kSecAttrSynchronizable: false,
            kSecPrivateKeyAttrs: [
                kSecAttrIsPermanent: true, kSecAttrApplicationTag: Data(tag.utf8), kSecAttrAccessControl: access,
                kSecAttrIsExtractable: false,
            ] as [CFString: Any],
        ]
        if enclave { attributes[kSecAttrTokenID] = kSecAttrTokenIDSecureEnclave }
        guard let key = SecKeyCreateRandomKey(attributes as CFDictionary, &error) else {
            throw error?.takeRetainedValue() as Error? ?? Failure.status("SecKeyCreateRandomKey", errSecParam)
        }
        return key
    }
}

// MARK: - The dial

/// What the device presents on `pu-device/1`: its TLS identity (its member certificate with the
/// Secure Enclave key under A, the keychain TLS key under B2) and, under B2, the key that signs
/// `device_proof`.
nonisolated struct MeshDeviceCredentials: @unchecked Sendable {
    let identity: SecIdentity
    let proofKey: (any MeshDeviceKey)?
}

/// Opens `pu-device/1` sessions to one computer at a time (C45).
nonisolated struct MeshDeviceDialer: Sendable {
    var timing = MeshRaceTiming()
    /// From the handshake to `device_hello`: the computer's 5 s hand-off (ruling 24) and margin.
    var helloTimeout: Double = 15

    enum Failure: Error, Equatable {
        case route(MeshRouteFailure)
        /// Ruling 24: the computer's bridge didn't take the session in time. Try again later.
        case busy
        case refused(status: Int)
        case upgrade(MeshDeviceUpgrade.Failure)
        case frames(MeshWebSocketReader.Failure)
        case hello(MeshDeviceHello.Failure)
        /// B2 couldn't read the session's exporter.
        case exporter
        case closed
        case timedOut
        /// The connection failed after the handshake: under TLS 1.3 a computer that refuses the
        /// device's certificate says so only then.
        case connection(String)
    }

    /// A session to `computer` over the first of its routes to complete the handshake (C47),
    /// up to its `device_hello`.
    func open(computer: String, direct: [String], hub: [String], preferredRoute: String? = nil,
              trust: MeshDeviceTrust, credentials: MeshDeviceCredentials, now: Int64) async throws -> MeshDeviceSession {
        let direct = MeshRoute.parse(direct), hub = MeshRoute.parse(hub)
        guard !direct.isEmpty || !hub.isEmpty else { throw Failure.route(.noRoute) }
        let race = MeshRouteRace(timing: timing, alpn: MeshDeviceUpgrade.alpn, onFatalAlert: .notOffered) {
            parameters(computer: computer, trust: trust, credentials: credentials, now: now, refused: $0)
        }
        let won: MeshRouteRace.Won
        do {
            won = try await race.run(direct: direct, hub: hub, preferred: preferredRoute)
        } catch let failure as MeshRouteFailure {
            throw Failure.route(failure)
        }
        let bytes = MeshByteConnection(connection: won.connection, queue: won.queue)
        let timer = MeshDeadline(seconds: helloTimeout) { bytes.cancel() }
        defer { timer.cancel() }
        do {
            return try await withTaskCancellationHandler {
                try await Self.upgrade(bytes, computer: computer, trust: trust, credentials: credentials,
                                       route: won.route.address)
            } onCancel: {
                bytes.cancel()
            }
        } catch is CancellationError {
            bytes.cancel()
            throw CancellationError()
        } catch {
            bytes.cancel()
            if timer.fired { throw Failure.timedOut }
            throw error as? Failure ?? Failure.connection(String(describing: error))
        }
    }

    /// The TLS options for one candidate (C45): TLS 1.3 only, ALPN exactly `pu-device/1`, SNI
    /// `<computer>.mesh.pu` (the hub splices by it), the device's certificate, no resumption or
    /// tickets, and the computer checked against the pinned root and the cached policy only.
    func parameters(computer: String, trust: MeshDeviceTrust, credentials: MeshDeviceCredentials, now: Int64,
                    refused: @escaping @Sendable (MeshCertificateFailure) -> Void) -> NWParameters {
        let tls = NWProtocolTLS.Options()
        let options = tls.securityProtocolOptions
        sec_protocol_options_set_min_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_set_max_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_add_tls_application_protocol(options, MeshDeviceUpgrade.alpn)
        sec_protocol_options_set_tls_server_name(options, "\(computer).mesh.pu")
        sec_protocol_options_set_tls_tickets_enabled(options, false)
        sec_protocol_options_set_tls_resumption_enabled(options, false)
        if let identity = sec_identity_create(credentials.identity) {
            sec_protocol_options_set_local_identity(options, identity)
        }
        sec_protocol_options_set_verify_block(options, { _, secTrust, complete in
            let chain = (SecTrustCopyCertificateChain(sec_trust_copy_ref(secTrust).takeRetainedValue()) as? [SecCertificate] ?? [])
                .map { SecCertificateCopyData($0) as Data }
            switch trust.verifyComputer(chain: chain, computer: computer, now: now) {
            case .success: complete(true)
            case let .failure(failure):
                refused(failure)
                complete(false)
            }
        }, DispatchQueue.global(qos: .userInitiated))
        let tcp = NWProtocolTCP.Options()
        tcp.connectionTimeout = Int(timing.connectTimeout.rounded(.up))
        return NWParameters(tls: tls, tcp: tcp)
    }

    /// B2's proof, the upgrade and the hello, on a connection whose handshake completed.
    private static func upgrade(_ bytes: MeshByteConnection, computer: String, trust: MeshDeviceTrust,
                                credentials: MeshDeviceCredentials, route: String) async throws -> MeshDeviceSession {
        if let proofKey = credentials.proofKey {
            guard let exporter = bytes.exporter(label: MeshDeviceProof.exporterLabel, length: MeshDeviceProof.exporterLength)
            else { throw Failure.exporter }
            try await bytes.send(MeshDeviceProof.line(exporter: exporter, key: proofKey))
        }
        let key = MeshDeviceUpgrade.key(randomBytes(16))
        try await bytes.send(MeshDeviceUpgrade.request(host: "\(computer).mesh.pu", memberID: trust.memberID, key: key))
        var head = Data()
        var outcome: MeshDeviceUpgrade.Outcome?
        while outcome == nil {
            guard let chunk = try await bytes.receive() else { throw Failure.closed }
            head += chunk
            do { outcome = try MeshDeviceUpgrade.parse(head, key: key) } catch let failure as MeshDeviceUpgrade.Failure {
                throw Failure.upgrade(failure)
            }
        }
        switch outcome {
        case .busy: throw Failure.busy
        case let .refused(status): throw Failure.refused(status: status)
        case let .upgraded(rest)?:
            let session = MeshDeviceSession(bytes: bytes, route: route)
            guard let first = try await session.receive(seed: rest) else { throw Failure.closed }
            do { session.hello = try MeshDeviceHello.parse(first, trust: trust, computer: computer) } catch let failure as MeshDeviceHello.Failure {
                throw Failure.hello(failure)
            }
            return session
        case nil: throw Failure.closed
        }
    }
}

/// An open `pu-device/1` session after its `device_hello`: the bridge's v1 wire as text messages.
/// One reader at a time; sends may come from anywhere.
nonisolated final class MeshDeviceSession: @unchecked Sendable {
    private let bytes: MeshByteConnection
    private let lock = NSLock()
    private var reader = MeshWebSocketReader()
    /// Events a read completed beyond the one returned.
    private var pending: [MeshWebSocketReader.Event] = []
    private var closed = false
    /// The bridge's hello, checked against the TLS peer and this device.
    fileprivate(set) var hello = MeshDeviceHello(features: [], policyVersion: 0)
    /// The route that worked, to try first next time (C47).
    let route: String

    fileprivate init(bytes: MeshByteConnection, route: String) {
        self.bytes = bytes
        self.route = route
    }

    func send(_ text: String) async throws {
        try await bytes.send(MeshWebSocketFrame.encode(.text, Data(text.utf8), mask: randomBytes(4)))
    }

    /// The next text message; nil once the bridge closes the session. Cancelling the calling task
    /// closes the session.
    func receive() async throws -> String? {
        try await withTaskCancellationHandler {
            try await receive(seed: Data())
        } onCancel: {
            close()
        }
    }

    fileprivate func receive(seed: Data) async throws -> String? {
        var incoming = seed
        while true {
            let event: MeshWebSocketReader.Event?
            do {
                event = try lock.withLock { () throws -> MeshWebSocketReader.Event? in
                    guard !closed else { return .close(code: nil) }
                    pending += try reader.feed(incoming)
                    return pending.isEmpty ? nil : pending.removeFirst()
                }
            } catch let failure as MeshWebSocketReader.Failure {
                close()
                throw MeshDeviceDialer.Failure.frames(failure)
            }
            incoming = Data()
            switch event {
            case let .text(text)?: return text
            case .binary?: continue
            case let .ping(payload)?:
                try? await bytes.send(MeshWebSocketFrame.encode(.pong, payload, mask: randomBytes(4)))
            case .close?:
                close()
                return nil
            case nil:
                guard let chunk = try await bytes.receive() else {
                    close()
                    return nil
                }
                incoming = chunk
            }
        }
    }

    func close() {
        let first = lock.withLock { () -> Bool in
            defer { closed = true }
            return !closed
        }
        guard first else { return }
        bytes.sendAndCancel(MeshWebSocketFrame.encode(.close, Data([0x03, 0xE8]), mask: randomBytes(4)))
    }
}

// MARK: - Bytes over a connection

/// An `NWConnection` read and written as bytes.
nonisolated final class MeshByteConnection: @unchecked Sendable {
    private let connection: NWConnection
    private let queue: DispatchQueue

    init(connection: NWConnection, queue: DispatchQueue) {
        self.connection = connection
        self.queue = queue
    }

    func send(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            connection.send(content: data, completion: .contentProcessed { error in
                if let error { continuation.resume(throwing: error) } else { continuation.resume() }
            })
        }
    }

    /// The next bytes; nil at the end of the stream.
    func receive() async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            connection.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { content, _, isComplete, error in
                if let content, !content.isEmpty { return continuation.resume(returning: content) }
                if let error { return continuation.resume(throwing: error) }
                if isComplete { return continuation.resume(returning: nil) }
                continuation.resume(returning: Data())
            }
        }
    }

    /// RFC 8446 §7.5's exporter with an empty context, as rustls's `export_keying_material(.., None)`.
    func exporter(label: String, length: Int) -> Data? {
        guard let metadata = connection.metadata(definition: NWProtocolTLS.definition) as? NWProtocolTLS.Metadata
        else { return nil }
        let secret = label.withCString { pointer in
            sec_protocol_metadata_create_secret(metadata.securityProtocolMetadata, label.utf8.count, pointer, length)
        }
        guard let secret else { return nil }
        let data = Data(secret as DispatchData)
        return data.count == length ? data : nil
    }

    func sendAndCancel(_ data: Data) {
        connection.send(content: data, completion: .contentProcessed { [connection] _ in connection.cancel() })
    }

    func cancel() { connection.cancel() }
}

/// Runs `onFire` after `seconds` unless cancelled first.
private nonisolated final class MeshDeadline: @unchecked Sendable {
    private let lock = NSLock()
    private var state: (fired: Bool, cancelled: Bool) = (false, false)
    var fired: Bool { lock.withLock { state.fired } }

    init(seconds: Double, onFire: @escaping @Sendable () -> Void) {
        DispatchQueue.global().asyncAfter(deadline: .now() + seconds) { [self] in
            let fire = lock.withLock { () -> Bool in
                guard !state.cancelled else { return false }
                state.fired = true
                return true
            }
            if fire { onFire() }
        }
    }

    func cancel() { lock.withLock { state.cancelled = true } }
}

private nonisolated func randomBytes(_ count: Int) -> [UInt8] {
    var bytes = [UInt8](repeating: 0, count: count)
    if SecRandomCopyBytes(kSecRandomDefault, count, &bytes) != errSecSuccess {
        var generator = SystemRandomNumberGenerator()
        for index in bytes.indices { bytes[index] = UInt8.random(in: .min ... .max, using: &generator) }
    }
    return bytes
}
