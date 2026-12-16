#if os(iOS)
// The iPad's LAN-paired Point Guard trust (IPAD-011). The iPhone no longer pairs this way (C47); the
// iPad moves onto its mesh device session next, and this file goes with it.
import Foundation
import Security
import CryptoKit

nonisolated struct TrustedHost: Codable, Sendable {
    let version: Int
    /// The address this host was paired at, and the Keychain account that stores this record.
    /// It stays the storage key on purpose: records written before LAN pairing are keyed by it,
    /// and re-keying would mean a delete-then-add across two Keychain items that can fail
    /// halfway and lose trust. Every address, this one included, is in `endpoints`.
    let endpoint: String
    let hostId: String
    let certificateSHA256: String
    let deviceId: String
    let clientId: String
    let credential: String
    /// Every address of this host (LANP-4). Records saved before LAN pairing have none stored
    /// and decode as `[endpoint]`, so they migrate in place without rewriting the Keychain item.
    var endpoints: [String] = []
    var allEndpoints: [String] { endpoints.isEmpty ? [endpoint] : endpoints }
    var valid: Bool {
        version == 1 && ConnectionAddress.url(endpoint)?.scheme == "wss" && ConnectionAddress.validEndpoints(allEndpoints, including: endpoint) && UUID(uuidString: hostId) != nil && UUID(uuidString: deviceId) != nil && clientId == deviceId && certificateSHA256.count == 64 && certificateSHA256.utf8.allSatisfy { (48...57).contains($0) || (97...102).contains($0) } && credential.utf8.count == 43 && credential.utf8.allSatisfy { (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 45 || $0 == 95 }
    }
    private enum CodingKeys: String, CodingKey { case version, endpoint, hostId, certificateSHA256, deviceId, clientId, credential, endpoints }
}
extension TrustedHost {
    // In an extension so the memberwise initializer stays available.
    nonisolated init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let endpoint = try c.decode(String.self, forKey: .endpoint)
        self.init(version: try c.decode(Int.self, forKey: .version), endpoint: endpoint, hostId: try c.decode(String.self, forKey: .hostId),
                  certificateSHA256: try c.decode(String.self, forKey: .certificateSHA256), deviceId: try c.decode(String.self, forKey: .deviceId),
                  clientId: try c.decode(String.self, forKey: .clientId), credential: try c.decode(String.self, forKey: .credential),
                  endpoints: try c.decodeIfPresent([String].self, forKey: .endpoints) ?? [endpoint])
    }
}

/// Why one address of a paired host was not used, ordered by what it tells the user: a
/// certificate that does not match the pin outranks lost or changed trust, which outranks an
/// address that could not be reached.
nonisolated enum EndpointFailureKind: Int, Comparable, Sendable {
    case unreachable, trust, pinMismatch
    static func < (lhs: Self, rhs: Self) -> Bool { lhs.rawValue < rhs.rawValue }
}
nonisolated struct EndpointFailure: LocalizedError {
    let kind: EndpointFailureKind
    let endpoint: String
    let underlying: Error
    var errorDescription: String? { underlying.localizedDescription }
    /// A pin mismatch is reported by the endpoint's pinned session; `TrustFailure` means the host
    /// answered but refused or changed this device's trust; anything else is reachability.
    static func classify(_ error: Error, endpoint: String, identityRejected: Bool) -> EndpointFailure {
        if let failure = error as? EndpointFailure { return failure }
        return EndpointFailure(kind: identityRejected ? .pinMismatch : error is TrustFailure ? .trust : .unreachable, endpoint: endpoint, underlying: error)
    }
}
/// Reconnects to a paired host over every address it was paired with (LANP-5). Each attempt
/// must complete the pinned TLS handshake and confirm the expected hostId on its own; the
/// first that does wins and the rest are cancelled. A failed attempt, including a pin
/// mismatch, never falls back to weaker checks: it only removes that address from the race.
nonisolated enum EndpointRace {
    static func first<Value: Sendable>(
        of endpoints: [String],
        pairedAt: String? = nil,
        attempt: @escaping @Sendable (String) async throws -> Value,
        discard: @escaping @Sendable (Value) -> Void = { _ in }
    ) async throws -> (endpoint: String, value: Value) {
        guard !endpoints.isEmpty else { throw EndpointFailure(kind: .trust, endpoint: "", underlying: TrustFailure("No saved address for this computer.")) }
        let outcome: Result<(endpoint: String, value: Value), EndpointFailure> = await withTaskGroup(of: (Int, Result<Value, Error>).self) { group in
            for (index, endpoint) in endpoints.enumerated() {
                group.addTask {
                    do { return (index, .success(try await attempt(endpoint))) } catch { return (index, .failure(error)) }
                }
            }
            var winner: (endpoint: String, value: Value)?
            var failures: [(index: Int, failure: EndpointFailure)] = []
            for await (index, result) in group {
                switch result {
                case .success(let value):
                    if winner == nil { winner = (endpoints[index], value); group.cancelAll() } else { discard(value) }
                case .failure(let error):
                    failures.append((index, reportable(EndpointFailure.classify(error, endpoint: endpoints[index], identityRejected: false), pairedAt: pairedAt)))
                }
            }
            if let winner { return .success(winner) }
            // The most informative failure; ties go to the earlier, preferred address.
            let reported = failures.min { $0.failure.kind != $1.failure.kind ? $0.failure.kind > $1.failure.kind : $0.index < $1.index }!
            return .failure(reported.failure)
        }
        return try outcome.get()
    }

    /// A private-network IP comes from DHCP and the bridge port is fixed, so another computer
    /// can hold an old LAN address of this one. A pin mismatch there says the address moved,
    /// not that the paired host changed: report it as unreachable so reconnect keeps retrying.
    /// A mismatch at the address the host was paired at, its tailnet address or its `.local`
    /// name stays a pin mismatch. Either way the endpoint has already lost the race.
    static func reportable(_ failure: EndpointFailure, pairedAt: String?) -> EndpointFailure {
        // The paired address is compared by canonical identity: `:443` or a different case
        // or IPv6 spelling is still the address the host was paired at.
        guard failure.kind == .pinMismatch, let pairedAt,
              (ConnectionAddress.identity(failure.endpoint) ?? failure.endpoint) != (ConnectionAddress.identity(pairedAt) ?? pairedAt),
              ConnectionAddress.hostClass(ofEndpoint: failure.endpoint) == .privateNetwork else { return failure }
        return EndpointFailure(kind: .unreachable, endpoint: failure.endpoint, underlying: failure.underlying)
    }
}
nonisolated enum PairingSecret {
    // The iPad app shares this file (PUREPOINT_IPAD); its messages name the iPad.
    #if PUREPOINT_IPAD
    static let device = "iPad"
    #else
    static let device = "phone"
    #endif
    private static func query(endpoint: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "PiMobile.TrustedHost.v1", kSecAttrAccount as String: endpoint]
    }
    private static func pendingQuery(endpoint: String) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "PiMobile.PendingTrust.v1", kSecAttrAccount as String: endpoint]
    }
    static func beginTrustChange(endpoint: String) throws {
        let identity = pendingQuery(endpoint: endpoint)
        let value: [String: Any] = [kSecValueData as String: Data("pending".utf8), kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
        var status = SecItemUpdate(identity as CFDictionary, value as CFDictionary)
        if status == errSecItemNotFound { status = SecItemAdd(identity.merging(value) { _, new in new } as CFDictionary, nil) }
        guard status == errSecSuccess else { throw MobileError("Could not begin safe trust storage for this computer. Unlock this \(device) and try again.") }
    }
    static func finishTrustChange(endpoint: String) throws {
        let status = SecItemDelete(pendingQuery(endpoint: endpoint) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw MobileError("Could not finalize trust for this computer. Unlock this \(device) and re-pair deliberately.") }
    }
    static func readTrust(endpoint: String) throws -> TrustedHost? {
        let status = SecItemCopyMatching(pendingQuery(endpoint: endpoint) as CFDictionary, nil)
        guard status == errSecItemNotFound else {
            if status == errSecSuccess { throw TrustFailure("Pairing was interrupted before trust finalized.") }
            throw MobileError("Unlock this \(device) to access its saved computer trust, then reconnect.")
        }
        return try readTrustRecord(endpoint: endpoint)
    }
    private static func readTrustRecord(endpoint: String) throws -> TrustedHost? {
        var attributes = query(endpoint: endpoint)
        attributes[kSecReturnData as String] = true; attributes[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(attributes as CFDictionary, &item)
        if status == errSecItemNotFound { return nil } // Legacy PiMobile.Pairing strings never become trust.
        guard status == errSecSuccess else { throw MobileError("Unlock this \(device) to access its saved computer trust, then reconnect.") }
        guard let data = item as? Data, let record = try? JSONDecoder().decode(TrustedHost.self, from: data), record.valid, record.endpoint == endpoint else { throw TrustFailure("Saved trust for this computer is invalid.") }
        return record
    }
    // Back up bytes and quarantine provenance without interpreting or authorizing them.
    // A deliberate enrollment can repair corrupt/unknown records; cancellation restores
    // exactly the prior fail-closed state, including a preexisting pending marker.
    static func backupTrust(endpoint: String) throws -> (@Sendable () throws -> Void) {
        var attributes = query(endpoint: endpoint); attributes[kSecReturnData as String] = true
        var item: CFTypeRef?
        let status = SecItemCopyMatching(attributes as CFDictionary, &item)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw MobileError("Unlock this \(device) to safely replace computer trust.") }
        let previous = item as? Data
        guard status == errSecItemNotFound || previous != nil else { throw MobileError("Could not preserve previous computer trust.") }
        let pending = SecItemCopyMatching(pendingQuery(endpoint: endpoint) as CFDictionary, nil)
        guard pending == errSecSuccess || pending == errSecItemNotFound else { throw MobileError("Unlock this \(device) to safely replace computer trust.") }
        let wasPending = pending == errSecSuccess
        return {
            if let previous { try writeTrustData(previous, endpoint: endpoint) } else { try removeTrust(endpoint: endpoint) }
            if wasPending { try beginTrustChange(endpoint: endpoint) } else { try finishTrustChange(endpoint: endpoint) }
        }
    }
    private static func writeTrustData(_ data: Data, endpoint: String) throws {
        let attributes: [String: Any] = [kSecValueData as String: data, kSecAttrAccessible as String: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly]
        let identity = query(endpoint: endpoint)
        var status = SecItemUpdate(identity as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound { status = SecItemAdd(identity.merging(attributes) { _, new in new } as CFDictionary, nil) }
        guard status == errSecSuccess else { throw MobileError("Could not save computer trust in Keychain (\(status)). Create a new pairing code and try again.") }
    }
    static func removeTrust(endpoint: String) throws {
        let status = SecItemDelete(query(endpoint: endpoint) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw MobileError("Could not discard canceled computer trust. Unlock this \(device) and try again.") }
    }
    static func saveTrust(_ record: TrustedHost) throws {
        guard record.valid else { throw TrustFailure("The computer returned invalid device trust.") }
        try writeTrustData(JSONEncoder().encode(record), endpoint: record.endpoint)
    }
}
// Invalidation is immediate. All writes and rollback run on one queue; a canceled
// enrollment cannot leave a credential behind or overwrite a subsequent enrollment.
nonisolated final class PairingTrustWriter: @unchecked Sendable {
    private let queue = DispatchQueue(label: "pointguard.trust.commit", qos: .utility)
    private let lock = NSLock()
    private var generation = 0
    private var rollback: (@Sendable () throws -> Void)?
    private var pendingEndpoint: String?
    private let backup: (@Sendable (String) throws -> (@Sendable () throws -> Void))?
    private let begin: @Sendable (String) throws -> Void
    private let finish: @Sendable (String) throws -> Void
    private let save: @Sendable (TrustedHost) throws -> Void
    private let load: @Sendable (String) throws -> TrustedHost?
    private let remove: @Sendable (String) throws -> Void
    init(save: @escaping @Sendable (TrustedHost) throws -> Void,
         load: @escaping @Sendable (String) throws -> TrustedHost? = { try PairingSecret.readTrust(endpoint: $0) },
         remove: @escaping @Sendable (String) throws -> Void = { try PairingSecret.removeTrust(endpoint: $0) },
         begin: @escaping @Sendable (String) throws -> Void = { _ in },
         finish: @escaping @Sendable (String) throws -> Void = { _ in },
         backup: (@Sendable (String) throws -> (@Sendable () throws -> Void))? = nil) {
        self.save = save; self.load = load; self.remove = remove; self.begin = begin; self.finish = finish; self.backup = backup
    }
    func advance(to generation: Int) {
        lock.lock(); self.generation = generation
        let undo = rollback; rollback = nil; pendingEndpoint = nil; lock.unlock()
        if let undo { queue.async { try? undo() } }
    }
    func accept(generation: Int) -> Bool {
        lock.lock(); defer { lock.unlock() }
        guard generation == self.generation, rollback != nil, let endpoint = pendingEndpoint else { return false }
        rollback = nil; pendingEndpoint = nil
        queue.async { try? self.finish(endpoint) } // failure leaves the persistent quarantine closed
        return true
    }
    func drain() async {
        await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in queue.async { continuation.resume() } }
    }
    private func current(_ generation: Int) -> Bool { lock.lock(); defer { lock.unlock() }; return self.generation == generation }
    func commit(_ record: TrustedHost, generation: Int) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            queue.async {
                guard self.current(generation) else { continuation.resume(throwing: CancellationError()); return }
                do {
                    let undo: @Sendable () throws -> Void
                    if let backup = self.backup { undo = try backup(record.endpoint) }
                    else {
                        let previous = try self.load(record.endpoint)
                        undo = {
                            if let previous { try self.save(previous) } else { try self.remove(record.endpoint) }
                            try self.finish(record.endpoint)
                        }
                    }
                    guard self.current(generation) else { throw CancellationError() }
                    try self.begin(record.endpoint)
                    do { try self.save(record) }
                    catch { try? undo(); throw error } // failed rollback leaves quarantine closed
                    self.lock.lock()
                    let valid = self.generation == generation
                    if valid { self.rollback = undo; self.pendingEndpoint = record.endpoint }
                    self.lock.unlock()
                    if !valid { try undo(); throw CancellationError() }
                    continuation.resume()
                } catch { continuation.resume(throwing: error) }
            }
        }
    }
}
nonisolated struct MobileError: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}
nonisolated struct TrustFailure: LocalizedError {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

// Dedicated session: no shared connection pool, redirects, cookies or challenge fallback.
nonisolated final class PinnedHostSession: NSObject, URLSessionDelegate, URLSessionTaskDelegate, @unchecked Sendable {
    private let pin: String
    private let host: String
    private let lock = NSLock()
    private var failedIdentity = false
    var identityRejected: Bool { lock.lock(); defer { lock.unlock() }; return failedIdentity }
    init(endpoint: String, certificateSHA256: String) {
        pin = certificateSHA256; host = URL(string: endpoint)?.host?.replacingOccurrences(of: "[", with: "").replacingOccurrences(of: "]", with: "") ?? ""
    }
    func makeSession() -> URLSession {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 10; config.timeoutIntervalForResource = 15
        config.httpShouldSetCookies = false; config.urlCache = nil
        return URLSession(configuration: config, delegate: self, delegateQueue: nil)
    }
    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge, completionHandler: @escaping @Sendable (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              challenge.protectionSpace.host == host,
              let trust = challenge.protectionSpace.serverTrust,
              let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let certificate = chain.first,
              SHA256.hash(data: SecCertificateCopyData(certificate) as Data).map({ String(format: "%02x", $0) }).joined() == pin else {
            lock.lock(); failedIdentity = true; lock.unlock()
            completionHandler(.cancelAuthenticationChallenge, nil); return
        }
        // The exact QR-pinned leaf is the anchor; its possession authenticates the host.
        SecTrustSetPolicies(trust, SecPolicyCreateBasicX509())
        SecTrustSetAnchorCertificates(trust, [certificate] as CFArray)
        SecTrustSetAnchorCertificatesOnly(trust, true)
        guard SecTrustEvaluateWithError(trust, nil) else {
            lock.lock(); failedIdentity = true; lock.unlock()
            completionHandler(.cancelAuthenticationChallenge, nil); return
        }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping @Sendable (URLRequest?) -> Void) { completionHandler(nil) }
}
#endif
