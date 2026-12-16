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

    /// New keys for a new enrolment under `provider`: whatever the device held before is removed
    /// first, so no enrolment reuses another's key and its member ID (C46: re-adding needs a new key).
    func freshKeys(_ provider: MeshKeyProvider) throws -> MeshDeviceKeys {
        guard SecureEnclave.isAvailable else { throw Failure.noSecureEnclave }
        remove()
        let enclave = MeshSecKeyDeviceKey(privateKey: try makeKey(tag: enclaveTag, enclave: true))
        switch provider {
        case .enclaveIdentity:
            return MeshDeviceKeys(provider: provider, tlsKey: enclave, enclaveKey: enclave)
        case .enclaveProof:
            let tls = MeshSecKeyDeviceKey(privateKey: try makeKey(tag: tlsTag, enclave: false))
            return MeshDeviceKeys(provider: provider, tlsKey: tls, enclaveKey: enclave)
        }
    }

    /// What a session presents, from the stored certificate: its identity, and the Secure Enclave
    /// key only when the certificate names one (ruling 34). The provider setting plays no part.
    func credentials(certificateDER: Data) throws -> MeshDeviceCredentials {
        let identity = try identity(certificateDER: certificateDER)
        var enclave: (any MeshDeviceKey)?
        if case .present = X509(der: certificateDER)?.enclave {
            enclave = try findKey(tag: enclaveTag, enclave: true).map { MeshSecKeyDeviceKey(privateKey: $0) }
        }
        return try MeshDeviceCredentials(identity: identity, certificateDER: certificateDER, enclaveKey: enclave)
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

    private func findKey(tag: String, enclave: Bool) throws -> SecKey? {
        var found: CFTypeRef?
        var query: [CFString: Any] = [
            kSecClass: kSecClassKey, kSecAttrApplicationTag: Data(tag.utf8), kSecAttrKeyClass: kSecAttrKeyClassPrivate,
            kSecReturnRef: true, kSecUseDataProtectionKeychain: true,
        ]
        if enclave { query[kSecAttrTokenID] = kSecAttrTokenIDSecureEnclave }
        let status = SecItemCopyMatching(query as CFDictionary, &found)
        if status == errSecSuccess, let found { return (found as! SecKey) }
        guard status == errSecItemNotFound else { throw Failure.status("SecItemCopyMatching(key)", status) }
        return nil
    }

    private func makeKey(tag: String, enclave: Bool) throws -> SecKey {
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

/// What the membership model needs of the device's keys: the keychain in the apps, memory in tests.
nonisolated protocol MeshDeviceKeyStore: Sendable {
    func freshKeys(_ provider: MeshKeyProvider) throws -> MeshDeviceKeys
    func credentials(certificateDER: Data) throws -> MeshDeviceCredentials
    func storeCertificate(_ der: Data) throws
    func remove()
}

extension MeshDeviceKeychain: MeshDeviceKeyStore {}

// MARK: - The dial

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
        } catch {
            bytes.cancel()
            // Cancelling ends the connection under the pending read or write, which then fails
            // with whatever the transport says; the caller asked for a cancellation, not a failure.
            if Task.isCancelled { throw CancellationError() }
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
            session.policyNotice = MeshPolicyNotice(ours: trust.policy, theirs: session.hello.policy)
            return session
        case nil: throw Failure.closed
        }
    }
}

/// An open `pu-device/1` session after its `device_hello`: the bridge's v1 wire as text messages.
/// One reader at a time; sends may come from anywhere.
nonisolated final class MeshDeviceSession: @unchecked Sendable {
    private let bytes: any MeshByteStream
    private let lock = NSLock()
    private var reader = MeshWebSocketReader()
    /// Events a read completed beyond the one returned.
    private var pending: [MeshWebSocketReader.Event] = []
    private var closed = false
    /// The bridge's hello, checked against the TLS peer and this device.
    fileprivate(set) var hello = MeshDeviceHello(features: [], policy: MeshPolicyRank(adminEpoch: 0, version: 0))
    /// The route that worked, to try first next time (C47).
    let route: String
    /// Set when the computer holds a newer signed policy than the device's cached one, whose
    /// revocations `verifyComputer` checked: a computer revoked since then still passed here. The
    /// device can't fetch the newer policy on a device session yet (#585 serves no `policy_get`),
    /// so the screens say so.
    fileprivate(set) var policyNotice: MeshPolicyNotice?

    /// `bytes` is past the upgrade; the first message read is the hello's. Tests drive it
    /// directly, and give the hello a dial would have read.
    init(bytes: any MeshByteStream, route: String, hello: MeshDeviceHello? = nil, policyNotice: MeshPolicyNotice? = nil) {
        self.bytes = bytes
        self.route = route
        if let hello { self.hello = hello }
        self.policyNotice = policyNotice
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
                let chunk: Data?
                do {
                    chunk = try await bytes.receive()
                } catch {
                    // A session closed here (a cancelled read, `close()`) cancels the connection under
                    // this read, which then fails: that is the end of the session, not an error.
                    if lock.withLock({ closed }) || Task.isCancelled { return nil }
                    close()
                    throw error
                }
                guard let chunk else {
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

/// A session's bytes. `receive` gives nil at the end of the stream; after `cancel` a pending
/// receive may end either way, nil or an error, depending on the transport.
nonisolated protocol MeshByteStream: AnyObject, Sendable {
    func send(_ data: Data) async throws
    func receive() async throws -> Data?
    /// Sends `data`, then cancels once it is written.
    func sendAndCancel(_ data: Data)
    func cancel()
}

/// An `NWConnection` read and written as bytes.
nonisolated final class MeshByteConnection: MeshByteStream, @unchecked Sendable {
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
