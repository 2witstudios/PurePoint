import Foundation
import Network
import Security

/// The device's `pu-enroll/1` client (C46; the daemon plan §2.3; rulings 20–23, 28 and 30). The
/// iPhone and the iPad both compile it.
///
/// One run takes a scanned invite to an outcome:
/// 1. Dial the invite's endpoints and then its hub (C47's race). TLS 1.3, ALPN `pu-enroll/1`, SNI
///    `<computer>.mesh.pu`, server authentication only. The computer's chain must hold the root the
///    invite pins and the invite's computer (`MeshCertificates.verifyServer`).
/// 2. Send one `enroll` line: the invite's token and the signed join request.
/// 3. Wait. `join_pending` arrives at once and every 30 s after. The computer closes the long poll
///    after 10 minutes, and a drop or 75 s of silence ends it too. The device then redials with the
///    same request bytes and no token (ruling 22), until the pending entry expires.
/// 4. End on `join_approved` (checked against the pin, `MeshCertificates.verifyBundle`),
///    `join_refused` or `join_expired`. An approval is handed to `store` first, and only once it is
///    stored does the device send `join_received` (ruling 30); a refusal is acknowledged the same
///    way. Until then the computer keeps the outcome, so a drop or a failed store loses nothing.
///
/// While it waits the person compares `Event.pending`'s fingerprint with the approving computer
/// (ruling 28).
///
/// **What survives a run.** The signed request and whether the token was spent live in
/// `MeshEnrollState`, saved through `stateStore` (the keychain, in the app) before anything is
/// sent. The token counts as spent the moment its line is handed to a connection, whatever the
/// send reports, since the computer may have read it. A later run (after a restart, a cancel, a
/// failed store or a dropped network) resumes from the saved state and redials with the same bytes
/// and no token; `resuming(...)` builds that client without the invite in hand. The state is
/// cleared once the enrolment ends: approved and stored, refused or expired.
nonisolated final class MeshEnrollClient: Sendable {
    enum Outcome: Equatable, Sendable {
        case approved(MeshEnrollment)
        case refused(MeshJoinRefusal)
        case expired
        /// A hinted redial found the computer holds no join for this device any more (ruling
        /// 32): it forgot it, or never had it. The kept state is gone; only a new invite helps.
        case notHeld

        /// What the device says when it ends this way.
        static let notHeldMessage = "This computer no longer has your request; ask for a new invite."
    }

    enum Event: Equatable, Sendable {
        /// Dialling the invite's routes; `redial` once the token is spent.
        case dialing(redial: Bool)
        /// The request is held for an admin's approval until `expiresAt`. Show `fingerprint`, the
        /// first 8 characters of the member ID, and ask the person to check the approving computer
        /// shows the same (ruling 28).
        case pending(expiresAt: Int64, fingerprint: String)
        /// The session ended without an answer; the next dial is in `seconds`.
        case waiting(seconds: Double)
    }

    enum Failure: Error, Equatable, Sendable {
        /// No route answered before the invite expired; the last reason.
        case unreachable(String)
        /// The computer broke `pu-enroll/1`.
        case protocolError(String)
        /// The approval failed the device's checks against the pin.
        case bundle(MeshCertificateFailure)
        /// The join request couldn't be built or signed.
        case request(String)
        /// The approval passed its checks but couldn't be stored; it was not acknowledged, so the
        /// computer still holds it for the next run's redial.
        case store(String)
        /// The enrolment state couldn't be read or saved, so nothing was sent.
        case state(String)
    }

    struct Timing: Sendable {
        /// Silence after which the long poll is taken as dropped: two and a half keep-alives.
        var keepAliveTimeout: Double = 75
        /// MACH-016's reconnect backoff, with equal jitter.
        var backoff: [Double] = [1, 2, 4, 8, 15]
        /// How long a pending entry lives when the computer hasn't said (C46: 24 h).
        var pendingLifetime: Int64 = 24 * 60 * 60
        /// Once the token is spent, dials start at least this far apart, which keeps the device
        /// inside C48's 5 attempts a minute however the backoff runs.
        var redialFloor: Double = 15
    }

    let invite: MeshInvite
    let name: String
    let signer: any MeshJoinSigner
    let stateStore: any MeshEnrollStateStore
    let transport: any MeshEnrollTransport
    let clock: any MeshEnrollClock
    let timing: Timing

    init(invite: MeshInvite, name: String, signer: any MeshJoinSigner, stateStore: any MeshEnrollStateStore,
         transport: any MeshEnrollTransport = NetworkEnrollTransport(), clock: any MeshEnrollClock = SystemEnrollClock(),
         timing: Timing = Timing()) {
        self.invite = invite
        self.name = name
        self.signer = signer
        self.stateStore = stateStore
        self.transport = transport
        self.clock = clock
        self.timing = timing
    }

    /// A client for the enrolment `stateStore` holds, or nil when it holds none (or one this build
    /// can't read). Its `run` redials without the token.
    static func resuming(signer: any MeshJoinSigner, stateStore: any MeshEnrollStateStore,
                         transport: any MeshEnrollTransport = NetworkEnrollTransport(),
                         clock: any MeshEnrollClock = SystemEnrollClock(), timing: Timing = Timing()) throws -> MeshEnrollClient? {
        let saved: MeshEnrollState?
        do { saved = try stateStore.load() } catch { throw Failure.state(String(describing: error)) }
        guard let saved, let invite = MeshInvite.restore(saved.invite) else { return nil }
        return MeshEnrollClient(invite: invite, name: saved.name, signer: signer, stateStore: stateStore,
                                transport: transport, clock: clock, timing: timing)
    }

    /// `store` keeps a checked approval (the keychain, in the app). It must not return until the
    /// enrolment is durable: its return is what the device acknowledges.
    func run(store: @Sendable (MeshEnrollment) async throws -> Void,
             onEvent: @escaping @Sendable (Event) -> Void = { _ in }) async throws -> Outcome {
        var state = try startOrResume()
        var failures = 0
        var lastError = "no route"
        var lastDial: Int64?
        while true {
            try Task.checkCancellation()
            if clock.now() >= state.deadline {
                try? stateStore.clear()
                if state.tokenSpent { return .expired }
                throw Failure.unreachable(lastError)
            }
            onEvent(.dialing(redial: state.tokenSpent))
            lastDial = clock.now()
            do {
                // A tokenless redial names its held join in the ClientHello (ruling 32).
                let hint = state.tokenSpent ? state.redialHint ?? MeshEnrollWire.redialHint(token: invite.token) : nil
                let stream: any MeshEnrollStream
                do {
                    stream = try await transport.open(invite: invite, now: clock.now(), redialHint: hint,
                                                      preferredRoute: state.lastRoute)
                } catch NetworkEnrollTransport.Failure.notHeld where hint != nil {
                    // Ruling 32: nothing is waiting there, so nothing is left to redial for.
                    try? stateStore.clear()
                    return .notHeld
                }
                defer { stream.close() }
                let redial = state.tokenSpent
                let line = MeshEnrollWire.enrollLine(token: redial ? nil : invite.token, request: state.request)
                if !redial {
                    // Spent from here on, whatever the send reports: the computer may have read it.
                    state.tokenSpent = true
                    state.redialHint = MeshEnrollWire.redialHint(token: invite.token)
                    state.deadline = clock.now().addingReportingOverflow(timing.pendingLifetime).partialValue
                    try save(state)
                }
                try await stream.send(line)
                while let line = try await receive(stream) {
                    let message: MeshEnrollWire.Message
                    do { message = try MeshEnrollWire.decode(line) } catch {
                        throw Failure.protocolError(String(describing: error))
                    }
                    switch message {
                    case let .pending(memberID, expiresAt):
                        guard memberID == state.request.memberID else {
                            throw Failure.protocolError("join_pending names \(memberID), not this device")
                        }
                        // This route worked: the next redial tries it first.
                        if expiresAt != state.deadline || (stream.route != nil && stream.route != state.lastRoute) {
                            state.deadline = expiresAt
                            if let route = stream.route { state.lastRoute = route }
                            try save(state)
                        }
                        failures = 0
                        onEvent(.pending(expiresAt: expiresAt, fingerprint: state.request.fingerprint))
                    case let .approved(bundle):
                        let enrollment: MeshEnrollment
                        switch MeshCertificates.verifyBundle(bundle, invite: invite, request: state.request, now: clock.now()) {
                        case let .success(checked): enrollment = checked
                        case let .failure(failure): throw Failure.bundle(failure)
                        }
                        do { try await store(enrollment) } catch { throw Failure.store(String(describing: error)) }
                        try? stateStore.clear()
                        // Best effort: the enrolment is stored either way. Unacknowledged, the
                        // computer drops the bundle when the pending entry expires.
                        try? await stream.send(MeshEnrollWire.receivedLine)
                        return .approved(enrollment)
                    case let .refused(refusal):
                        try? stateStore.clear()
                        try? await stream.send(MeshEnrollWire.receivedLine)
                        return .refused(MeshJoinRefusal(reason: refusal.reason, onRedial: redial))
                    case .expired:
                        try? stateStore.clear()
                        return .expired
                    }
                }
                lastError = "the computer closed the session"
            } catch let failure as Failure {
                throw failure
            } catch is CancellationError {
                throw CancellationError()
            } catch {
                lastError = String(describing: error)
            }
            let step = timing.backoff.isEmpty ? 1 : timing.backoff[min(failures, timing.backoff.count - 1)]
            var delay = step / 2 + Double.random(in: 0...(step / 2))
            if state.tokenSpent, let lastDial {
                // No more than one redial every `redialFloor` seconds, counted from the last dial.
                let since = Double(clock.now().subtractingReportingOverflow(lastDial).partialValue)
                delay = max(delay, timing.redialFloor - since)
            }
            failures += 1
            onEvent(.waiting(seconds: delay))
            try await clock.sleep(seconds: delay)
        }
    }

    /// The saved state when it is this invite's, else a new request for it, saved before any dial.
    private func startOrResume() throws -> MeshEnrollState {
        let saved: MeshEnrollState?
        do { saved = try stateStore.load() } catch { throw Failure.state(String(describing: error)) }
        let scanned = invite.encode()
        if let saved, saved.invite == scanned { return saved }
        var nonce = [UInt8](repeating: 0, count: 16)
        guard SecRandomCopyBytes(kSecRandomDefault, nonce.count, &nonce) == errSecSuccess else {
            throw Failure.request("no randomness")
        }
        let request: MeshSignedJoinRequest
        do {
            request = try signer.signedJoinRequest(name: name, issuedAt: clock.now(), nonce: Data(nonce))
        } catch {
            throw Failure.request(String(describing: error))
        }
        // A new invite replaces whatever enrolment was saved before it.
        let state = MeshEnrollState(invite: scanned, name: name, request: request, tokenSpent: false, redialHint: nil,
                                    lastRoute: nil, deadline: invite.expiresAt)
        try save(state)
        return state
    }

    private func save(_ state: MeshEnrollState) throws {
        do { try stateStore.save(state) } catch { throw Failure.state(String(describing: error)) }
    }

    /// The next line, or nil when the computer closed the stream or went quiet for longer than a
    /// keep-alive allows. Either way, and on cancellation, the stream is closed so the read ends
    /// at once.
    private func receive(_ stream: any MeshEnrollStream) async throws -> Data? {
        let timeout = timing.keepAliveTimeout, clock = clock
        return try await withTaskCancellationHandler {
            try await withThrowingTaskGroup(of: Data?.self) { group in
                group.addTask { try await stream.receiveLine() }
                group.addTask {
                    try await clock.sleep(seconds: timeout)
                    stream.close()
                    return nil
                }
                defer { group.cancelAll() }
                return try await group.next() ?? nil
            }
        } onCancel: {
            stream.close()
        }
    }
}

// MARK: - Enrolment state

/// What a device keeps while a join is in flight, so any later run redials with the same request
/// and no token (ruling 22): the invite it scanned, the signed request exactly as sent, whether
/// the token was spent, and when the computer drops the entry.
nonisolated struct MeshEnrollState: Codable, Equatable, Sendable {
    /// The invite's payload (`MeshInvite.encode()`).
    var invite: String
    var name: String
    var request: MeshSignedJoinRequest
    /// The token's line was handed to a connection; every dial since carries no token.
    var tokenSpent: Bool
    /// Ruling 32's hint, computed when the token is spent and offered as ALPN
    /// `pu-redial/<hint>` on every redial so the holder offers `pu-enroll/1` after the invite
    /// is gone. Optional so state saved before it still reads.
    var redialHint: String?
    /// The invite address (endpoint or hub) the last answered session came over; dialled first.
    var lastRoute: String?
    /// Unix seconds: the invite's expiry until the token is spent, then the pending entry's.
    var deadline: Int64
}

/// Where `MeshEnrollState` lives between runs.
nonisolated protocol MeshEnrollStateStore: Sendable {
    func load() throws -> MeshEnrollState?
    func save(_ state: MeshEnrollState) throws
    func clear() throws
}

/// The enrolment state in the keychain: this device only, readable after the first unlock so a
/// redial can run in the background. It holds the invite's token, spent or not, so it never
/// syncs or leaves the device.
nonisolated struct KeychainEnrollStateStore: MeshEnrollStateStore {
    var record = MeshKeychainRecord(service: "dev.purepoint.mesh.enroll", account: "pending")

    func load() throws -> MeshEnrollState? { try record.load(MeshEnrollState.self) }
    func save(_ state: MeshEnrollState) throws { try record.save(state) }
    func clear() throws { try record.clear() }
}

/// The membership in the keychain, beside the enrolment state and under the same rules.
nonisolated struct KeychainMembershipStore: MeshMembershipStore {
    var record = MeshKeychainRecord(service: "dev.purepoint.mesh.membership", account: "current")

    func load() throws -> MeshMembership? { try record.load(MeshMembership.self) }
    func save(_ membership: MeshMembership) throws { try record.save(membership) }
    func clear() throws { try record.clear() }
}

/// One JSON value in a generic-password keychain item: this device only, readable after the
/// first unlock, never synchronised.
nonisolated struct MeshKeychainRecord: Sendable {
    let service: String
    let account: String

    enum Failure: Error, Equatable { case status(OSStatus), unreadable }

    private var query: [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
         kSecAttrAccount as String: account, kSecUseDataProtectionKeychain as String: true]
    }

    func load<Value: Decodable>(_ type: Value.Type) throws -> Value? {
        var query = query
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess else { throw Failure.status(status) }
        guard let data = item as? Data else { throw Failure.unreadable }
        return try JSONDecoder().decode(type, from: data)
    }

    func save<Value: Encodable>(_ value: Value) throws {
        let data = try JSONEncoder().encode(value)
        let update = SecItemUpdate(query as CFDictionary, [kSecValueData as String: data] as CFDictionary)
        if update == errSecSuccess { return }
        guard update == errSecItemNotFound else { throw Failure.status(update) }
        var add = query
        add[kSecValueData as String] = data
        add[kSecAttrAccessible as String] = kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly
        let status = SecItemAdd(add as CFDictionary, nil)
        guard status == errSecSuccess else { throw Failure.status(status) }
    }

    func clear() throws {
        let status = SecItemDelete(query as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw Failure.status(status) }
    }
}

// MARK: - Seams

/// Opens a verified `pu-enroll/1` stream to the invite's computer.
nonisolated protocol MeshEnrollTransport: Sendable {
    /// `redialHint`, on a tokenless redial only, adds ALPN `pu-redial/<hint>` after
    /// `pu-enroll/1` (ruling 32); the computer refusing the protocol then means it no longer holds
    /// the join (`NetworkEnrollTransport.Failure.notHeld`). `preferredRoute`, one of the invite's
    /// addresses, is dialled first, ahead of the race over the rest.
    func open(invite: MeshInvite, now: Int64, redialHint: String?, preferredRoute: String?) async throws -> any MeshEnrollStream
}

/// One `pu-enroll/1` connection, read as JSON lines.
nonisolated protocol MeshEnrollStream: AnyObject, Sendable {
    func send(_ data: Data) async throws
    /// The next line without its newline, or nil once the computer has closed the stream.
    func receiveLine() async throws -> Data?
    /// Closes the connection; a pending `receiveLine` then ends.
    func close()
    /// The invite address (endpoint or hub) this stream was dialled on.
    var route: String? { get }
}

extension MeshEnrollStream {
    var route: String? { nil }
}

nonisolated protocol MeshEnrollClock: Sendable {
    /// Unix seconds.
    func now() -> Int64
    func sleep(seconds: Double) async throws
}

nonisolated struct SystemEnrollClock: MeshEnrollClock {
    func now() -> Int64 { Int64(Date().timeIntervalSince1970) }
    func sleep(seconds: Double) async throws {
        // Clamped to a day, so no value (NaN or a huge one) can trap in the conversion.
        let bounded = seconds.isFinite ? min(max(0, seconds), 86_400) : 0
        try await Task.sleep(nanoseconds: UInt64(bounded * 1_000_000_000))
    }
}

// MARK: - Network.framework

/// `pu-enroll/1` over Network.framework: C47's race over the invite's routes, TLS 1.3 with the
/// device's own verification against the invite's pin (never the system roots).
nonisolated struct NetworkEnrollTransport: MeshEnrollTransport {
    var timing = MeshRaceTiming()

    typealias Failure = MeshRouteFailure

    func open(invite: MeshInvite, now: Int64, redialHint: String? = nil,
              preferredRoute: String? = nil) async throws -> any MeshEnrollStream {
        let direct = MeshRoute.parse(invite.endpoints), hub = MeshRoute.parse(invite.hub)
        guard !direct.isEmpty || !hub.isEmpty else { throw Failure.noRoute }
        // Ruling 32: offered a held join's hint, the computer refused `pu-enroll/1` (alert 120). It
        // holds no join for this device any more, on any route: the race ends.
        let race = MeshRouteRace(timing: timing, alpn: MeshEnrollWire.alpn, onFatalAlert: redialHint == nil ? nil : .notHeld) {
            parameters(invite: invite, now: now, redialHint: redialHint, refused: $0)
        }
        let won = try await race.run(direct: direct, hub: hub, preferred: preferredRoute)
        return LineStream(connection: won.connection, queue: won.queue, route: won.route.address)
    }

    /// The TLS options for one candidate.
    func parameters(invite: MeshInvite, now: Int64, redialHint: String? = nil,
                    refused: @escaping @Sendable (MeshCertificateFailure) -> Void) -> NWParameters {
        let tls = NWProtocolTLS.Options()
        let options = tls.securityProtocolOptions
        sec_protocol_options_set_min_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_set_max_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_add_tls_application_protocol(options, MeshEnrollWire.alpn)
        // Offered, never chosen: the computer still answers `pu-enroll/1` (ruling 32).
        if let redialHint { sec_protocol_options_add_tls_application_protocol(options, MeshEnrollWire.redialALPN(hint: redialHint)) }
        sec_protocol_options_set_tls_server_name(options, invite.serverName)
        sec_protocol_options_set_tls_tickets_enabled(options, false)
        sec_protocol_options_set_tls_resumption_enabled(options, false)
        sec_protocol_options_set_verify_block(options, { _, trust, complete in
            let chain = (SecTrustCopyCertificateChain(sec_trust_copy_ref(trust).takeRetainedValue()) as? [SecCertificate] ?? [])
                .map { SecCertificateCopyData($0) as Data }
            switch MeshCertificates.verifyServer(chain: chain, invite: invite, now: now) {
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
}

/// C47's timing for a race over one computer's routes. Direct candidates start 250 ms apart, at
/// most 3 at once; the hub route starts 750 ms after the first direct one, or at once when there is
/// none (C38, C47).
nonisolated struct MeshRaceTiming: Sendable {
    var directSpacing: Double = 0.25
    var directInFlight = 3
    var hubDelay: Double = 0.75
    /// The whole setup (TCP and TLS) per candidate.
    var connectTimeout: Double = 10
    /// How long the route that last worked has on its own before the rest race it.
    var preferredHeadStart: Double = 1
}

/// Why a race over a computer's routes found no connection.
nonisolated enum MeshRouteFailure: Error, Equatable, CustomStringConvertible {
    case noRoute
    case refusedIdentity(MeshCertificateFailure)
    case wrongProtocol(String?)
    case failed(String)
    case timedOut
    /// A tokenless redial's computer refused `pu-enroll/1`: under ruling 32 it holds no join for
    /// this hint any more.
    case notHeld
    /// The computer refused `pu-device/1`: it can't run the bridge (ruling 26; `pu mesh status`
    /// there says why).
    case notOffered

    var description: String {
        switch self {
        case .notHeld: "the computer no longer holds this join"
        case .notOffered: "the computer doesn't offer device sessions"
        case .noRoute: "no route to the computer"
        case let .refusedIdentity(failure): "the computer's certificate was refused: \(failure)"
        case let .wrongProtocol(alpn): "the computer chose \(alpn ?? "no protocol")"
        case let .failed(reason): reason
        case .timedOut: "timed out"
        }
    }
}

/// One of a computer's addresses, as written in the invite or policy and as dialled.
nonisolated struct MeshRoute: Equatable, Sendable {
    let address: String
    let host: String
    let port: UInt16

    static func parse(_ addresses: [String]) -> [MeshRoute] {
        addresses.compactMap { address in MeshInvite.host(of: address).map { MeshRoute(address: address, host: $0.host, port: $0.port) } }
    }
}

/// One race over a computer's routes: the first connection whose handshake completes with `alpn`
/// wins, and the rest are cancelled. A preferred route (the one that last worked) goes first on its
/// own; the rest start when it fails or after `preferredHeadStart`. A bare fatal alert (how
/// Security reports `no_application_protocol`, alert 120) ends the race with `onFatalAlert` when
/// that is set: the computer refused the protocol, and every route leads to the same computer.
nonisolated final class MeshRouteRace: @unchecked Sendable {
    struct Won: @unchecked Sendable {
        let connection: NWConnection
        let queue: DispatchQueue
        let route: MeshRoute
    }

    private let timing: MeshRaceTiming
    private let alpn: String
    private let onFatalAlert: MeshRouteFailure?
    private let parameters: @Sendable (_ refused: @escaping @Sendable (MeshCertificateFailure) -> Void) -> NWParameters
    private let queue = DispatchQueue(label: "pu.mesh.route.race")
    // Everything below is touched on `queue` only.
    private var continuation: CheckedContinuation<Won, Error>?
    private var connections: [NWConnection] = []
    private var pendingDirect: [MeshRoute] = []
    private var pendingHub: [MeshRoute] = []
    private var directLive = 0
    private var hubLive = false
    private var hubStarted = false
    /// The preferred route's dial is out on its own; the race over the rest hasn't begun.
    private var preferredLive = false
    private var restStarted = false
    private var lastError: Error = MeshRouteFailure.noRoute
    private var finished = false
    /// The result when the race ended before `run` stored its continuation: a cancel that came
    /// first (an already-cancelled task runs `onCancel` before the operation).
    private var early: Result<Won, Error>?

    init(timing: MeshRaceTiming, alpn: String, onFatalAlert: MeshRouteFailure?,
         parameters: @escaping @Sendable (_ refused: @escaping @Sendable (MeshCertificateFailure) -> Void) -> NWParameters) {
        self.timing = timing
        self.alpn = alpn
        self.onFatalAlert = onFatalAlert
        self.parameters = parameters
    }

    /// The winner; cancelling the calling task cancels every dial.
    func run(direct: [MeshRoute], hub: [MeshRoute], preferred: String?) async throws -> Won {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                queue.async { [self] in
                    if finished {
                        return continuation.resume(with: early ?? .failure(CancellationError()))
                    }
                    self.continuation = continuation
                    pendingDirect = direct
                    pendingHub = hub
                    if let preferred, let index = pendingDirect.firstIndex(where: { $0.address == preferred }) {
                        first(pendingDirect.remove(at: index))
                    } else if let preferred, let index = pendingHub.firstIndex(where: { $0.address == preferred }) {
                        first(pendingHub.remove(at: index))
                    } else {
                        startRest()
                    }
                }
            }
        } onCancel: {
            queue.async { [self] in finish(.failure(CancellationError())) }
        }
    }

    /// The route that last worked, alone; the rest follow if it fails or is slow.
    private func first(_ route: MeshRoute) {
        preferredLive = true
        dial(route, kind: .preferred)
        queue.asyncAfter(deadline: .now() + timing.preferredHeadStart) { [self] in startRest() }
    }

    /// C47's race over the routes not yet tried.
    private func startRest() {
        guard !finished, !restStarted else { return }
        restStarted = true
        if pendingDirect.isEmpty {
            startHub()
        } else {
            startDirect()
            queue.asyncAfter(deadline: .now() + timing.hubDelay) { [self] in startHub() }
        }
    }

    private func startDirect() {
        guard !finished, directLive < timing.directInFlight, !pendingDirect.isEmpty else { return }
        let next = pendingDirect.removeFirst()
        directLive += 1
        dial(next, kind: .direct)
        if !pendingDirect.isEmpty {
            queue.asyncAfter(deadline: .now() + timing.directSpacing) { [self] in startDirect() }
        }
    }

    private func startHub() {
        hubStarted = true
        guard !finished, !hubLive, !pendingHub.isEmpty else { return finishIfExhausted() }
        hubLive = true
        dial(pendingHub.removeFirst(), kind: .hub)
    }

    private enum Kind { case preferred, direct, hub }

    private func dial(_ route: MeshRoute, kind: Kind) {
        let attempt = Attempt()
        let parameters = parameters { attempt.refuse($0) }
        guard let port = NWEndpoint.Port(rawValue: route.port) else {
            return lost(nil, kind: kind, error: MeshRouteFailure.failed("port \(route.port)"))
        }
        let connection = NWConnection(host: NWEndpoint.Host(route.host), port: port, using: parameters)
        connections.append(connection)
        queue.asyncAfter(deadline: .now() + timing.connectTimeout) { [self] in
            guard attempt.settle() else { return }
            lost(connection, kind: kind, error: MeshRouteFailure.timedOut)
        }
        connection.stateUpdateHandler = { [self] state in
            switch state {
            case .ready:
                guard attempt.settle() else { return }
                let metadata = connection.metadata(definition: NWProtocolTLS.definition) as? NWProtocolTLS.Metadata
                let negotiated = metadata.flatMap { Self.negotiatedProtocol($0.securityProtocolMetadata) }
                guard negotiated == alpn else {
                    return lost(connection, kind: kind, error: MeshRouteFailure.wrongProtocol(negotiated))
                }
                won(connection, route: route)
            case let .failed(error), let .waiting(error):
                guard attempt.settle() else { return }
                if let refusal = attempt.refusal {
                    return lost(connection, kind: kind, error: MeshRouteFailure.refusedIdentity(refusal))
                }
                if let onFatalAlert, case let .tls(status) = error, status == errSSLFatalAlert {
                    connection.cancel()
                    return finish(.failure(onFatalAlert))
                }
                lost(connection, kind: kind, error: MeshRouteFailure.failed(String(describing: error)))
            default: break
            }
        }
        connection.start(queue: queue)
    }

    private static func negotiatedProtocol(_ metadata: sec_protocol_metadata_t) -> String? {
        if #available(iOS 18.5, macOS 15.5, *) {
            guard let copied = sec_protocol_metadata_copy_negotiated_protocol(metadata) else { return nil }
            defer { free(UnsafeMutableRawPointer(mutating: copied)) }
            return String(cString: copied)
        }
        // The iPhone app still runs on iOS 17, before the copying variant. Called through a protocol
        // so targets past 18.5 don't warn about a branch they never take.
        return (LegacyALPN() as any NegotiatedProtocolReading).negotiatedProtocol(metadata)
    }

    private func won(_ connection: NWConnection, route: MeshRoute) {
        guard !finished else { return connection.cancel() }
        connections.removeAll { $0 === connection }
        // The winner is handed over: its state handler no longer belongs to the race.
        connection.stateUpdateHandler = nil
        finish(.success(Won(connection: connection, queue: queue, route: route)))
    }

    private func lost(_ connection: NWConnection?, kind: Kind, error: Error) {
        if let connection {
            connection.cancel()
            connections.removeAll { $0 === connection }
        }
        lastError = error
        switch kind {
        case .preferred:
            preferredLive = false
            startRest()
        case .hub:
            hubLive = false
            if hubStarted { startHub() }
        case .direct:
            directLive -= 1
            startDirect()
        }
        finishIfExhausted()
    }

    private func finishIfExhausted() {
        let hubDone = pendingHub.isEmpty && !hubLive
        if restStarted, !preferredLive, pendingDirect.isEmpty, directLive == 0, hubDone, hubStarted || pendingHub.isEmpty {
            finish(.failure(lastError))
        }
    }

    private func finish(_ result: Result<Won, Error>) {
        guard !finished else { return }
        finished = true
        connections.forEach { $0.cancel() }
        connections = []
        guard let continuation else {
            early = result
            return
        }
        continuation.resume(with: result)
        self.continuation = nil
    }
}

private nonisolated protocol NegotiatedProtocolReading {
    func negotiatedProtocol(_ metadata: sec_protocol_metadata_t) -> String?
}

private nonisolated struct LegacyALPN: NegotiatedProtocolReading {
    @available(iOS, deprecated: 18.5)
    @available(macOS, deprecated: 15.5)
    func negotiatedProtocol(_ metadata: sec_protocol_metadata_t) -> String? {
        sec_protocol_metadata_get_negotiated_protocol(metadata).map { String(cString: $0) }
    }
}

/// One candidate's dial: settled once (ready, failed or timed out), and why its certificate was
/// refused when the verify block did so.
private nonisolated final class Attempt: @unchecked Sendable {
    private let lock = NSLock()
    private var settled = false
    private var stored: MeshCertificateFailure?
    var refusal: MeshCertificateFailure? { lock.withLock { stored } }
    func refuse(_ failure: MeshCertificateFailure) { lock.withLock { stored = failure } }
    /// True the first time only.
    func settle() -> Bool {
        lock.withLock {
            defer { settled = true }
            return !settled
        }
    }
}

/// A `pu-enroll/1` connection read as newline-delimited lines.
private nonisolated final class LineStream: MeshEnrollStream, @unchecked Sendable {
    private let connection: NWConnection
    private let queue: DispatchQueue
    // Touched on `queue` only.
    private var buffer = Data()
    private var closed = false
    let route: String?

    enum Failure: Error { case lineTooLong }

    init(connection: NWConnection, queue: DispatchQueue, route: String) {
        self.connection = connection
        self.queue = queue
        self.route = route
    }

    func send(_ data: Data) async throws {
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            connection.send(content: data, completion: .contentProcessed { error in
                if let error { continuation.resume(throwing: error) } else { continuation.resume() }
            })
        }
    }

    func receiveLine() async throws -> Data? {
        try await withCheckedThrowingContinuation { continuation in
            queue.async { [self] in next(continuation) }
        }
    }

    private func next(_ continuation: CheckedContinuation<Data?, Error>) {
        if let newline = buffer.firstIndex(of: 0x0A) {
            let line = buffer[buffer.startIndex..<newline]
            buffer.removeSubrange(buffer.startIndex...newline)
            return continuation.resume(returning: Data(line))
        }
        guard buffer.count <= MeshEnrollWire.maxLine else { return continuation.resume(throwing: Failure.lineTooLong) }
        guard !closed else { return continuation.resume(returning: nil) }
        connection.receive(minimumIncompleteLength: 1, maximumLength: 64 * 1024) { [self] content, _, isComplete, error in
            if let content { buffer.append(content) }
            if let error {
                closed = true
                if buffer.firstIndex(of: 0x0A) == nil { return continuation.resume(throwing: error) }
            }
            if isComplete { closed = true }
            next(continuation)
        }
    }

    func close() {
        connection.cancel()
    }
}
