import Combine
import Foundation

// The iPhone's and the iPad's mesh membership (C45, C46; MESH-PHONE): joining from an invite,
// waiting for an admin with the fingerprint on screen, resuming that wait after a relaunch,
// leaving, and opening `pu-device/3` sessions to the mesh's machines. Both apps compile this.

@MainActor final class MeshMembershipModel: ObservableObject {
    enum Phase: Equatable {
        case idle
        /// Dialling the inviting computer; `redial` once the invite's token is spent.
        case dialing(redial: Bool)
        /// Held for an admin's approval until `expiresAt` (Unix seconds). The person checks the
        /// approving computer shows the same `fingerprint` (ruling 28).
        case pending(expiresAt: Int64, fingerprint: String)
        /// The last session ended without an answer; the next dial is after `seconds`.
        case waiting(seconds: Double, fingerprint: String?)
        case approved
        /// The join ended without membership; `message` says why and what to do.
        case ended(String)
    }

    @Published private(set) var membership: MeshMembership? { didSet { nameMembers() } }
    @Published private(set) var phase: Phase = .idle
    /// The roster name of the computer the current join is with.
    @Published private(set) var joiningComputer: String?
    @Published private(set) var error: String?
    /// Each machine's direct addresses as the hub last reported them (`mesh_presence`), checked
    /// against the address rule. Asked again each session, so kept for this run only.
    @Published private(set) var presence: [String: [String]] = [:]

    /// This device has left: what else it kept for that mesh's machines goes too.
    var onLeave: () -> Void = {}

    var isJoining: Bool { joinTask != nil }

    private let store: any MeshMembershipStore
    private let enrollStore: any MeshEnrollStateStore
    private let keychain: any MeshDeviceKeyStore
    private let transport: any MeshEnrollTransport
    private let clock: any MeshEnrollClock
    private let defaults: UserDefaults
    private let dialer: MeshDeviceDialer
    private var joinTask: Task<Void, Never>?
    private var eventTask: Task<Void, Never>?
    private var joinCommit: MeshJoinCommit?
    private var fingerprint: String?

    init(store: any MeshMembershipStore = KeychainMembershipStore(),
         enrollStore: any MeshEnrollStateStore = KeychainEnrollStateStore(),
         keychain: any MeshDeviceKeyStore = MeshDeviceKeychain(), defaults: UserDefaults = .standard,
         dialer: MeshDeviceDialer = MeshDeviceDialer(), transport: any MeshEnrollTransport = NetworkEnrollTransport(),
         clock: any MeshEnrollClock = SystemEnrollClock()) {
        self.store = store
        self.enrollStore = enrollStore
        self.keychain = keychain
        self.defaults = defaults
        self.dialer = dialer
        self.transport = transport
        self.clock = clock
        do { membership = try store.load() } catch { self.error = "Couldn't read this device's mesh membership: \(error)" }
        nameMembers()
    }

    /// A refusal then names the machine it is about.
    private func nameMembers() {
        for computer in membership?.computers ?? [] { MeshNames.register(computer.name, memberId: computer.id) }
    }

    /// The key mode a new join would use (ruling 20's setting); a member shows its certificate's.
    var keyMode: MeshKeyMode { membership?.keyMode ?? MeshKeyMode(provider: MeshKeyProvider.current(defaults)) }

    /// Picks up a join left waiting when the app last ran.
    func resumePendingJoin() {
        guard membership == nil, joinTask == nil else { return }
        let saved: MeshEnrollState?
        do { saved = try enrollStore.load() } catch { self.error = "Couldn't read the waiting join: \(error)"; return }
        guard let saved, let invite = MeshInvite.restore(saved.invite) else { return }
        let client: MeshEnrollClient?
        do {
            // The saved request is reused exactly as first sent; nothing is signed again.
            client = try MeshEnrollClient.resuming(signer: ResumedJoinSigner(), stateStore: enrollStore,
                                                   transport: transport, clock: clock)
        } catch {
            self.error = "Couldn't resume the waiting join: \(error)"
            return
        }
        guard let client else { return }
        run(client, invite: invite)
    }

    /// Joins the invite's mesh as `name`, with new keys under the key-mode setting.
    func join(invite: MeshInvite, name: String) {
        guard membership == nil, joinTask == nil else { return }
        error = nil
        // New keys void any saved request, which a rescan of the same invite would otherwise reuse.
        try? enrollStore.clear()
        let keys: MeshDeviceKeys
        do { keys = try keychain.freshKeys(MeshKeyProvider.current(defaults)) } catch {
            phase = .ended(Self.keyMessage(error))
            return
        }
        run(MeshEnrollClient(invite: invite, name: name, signer: keys.joinSigner, stateStore: enrollStore,
                             transport: transport, clock: clock), invite: invite)
    }

    /// Stops waiting and forgets the join: the computer keeps it until it expires, but this
    /// device can't take its answer any more. An approval already stored is the membership, and
    /// keeps its keys (it is only its `join_received` that hadn't gone yet).
    func cancelJoin() {
        guard membership == nil else { return }
        let approved = joinCommit?.cancel() ?? false
        joinCommit = nil
        joinTask?.cancel()
        joinTask = nil
        eventTask?.cancel()
        eventTask = nil
        try? enrollStore.clear()
        joiningComputer = nil
        if approved {
            do { membership = try store.load() } catch { self.error = "Joined, but couldn't read the membership back: \(error)" }
            phase = .approved
            return
        }
        keychain.remove()
        phase = .idle
    }

    /// Dismisses a finished join's outcome.
    func acknowledge() {
        guard joinTask == nil else { return }
        phase = .idle
    }

    /// Leaves the mesh on this device: forgets the membership and removes its keys and
    /// certificate. An admin removes it from the roster on a computer; joining again needs a new
    /// invite and makes a new key (C46).
    func leave() {
        do { try store.clear() } catch { self.error = "Couldn't remove the membership: \(error)"; return }
        membership = nil
        presence = [:]
        onLeave()
        cancelJoin()
    }

    /// Opens a session to `computer` over the first route to answer. An expired certificate isn't
    /// dialled with: the machine would refuse it inside TLS, without saying why.
    func open(_ computer: MeshComputer) async throws -> MeshDeviceSession {
        guard let membership else { throw MeshDeviceDialer.Failure.notInMesh }
        let now = clock.now()
        if let certificate = X509(der: membership.memberCertDER), now >= certificate.notAfter {
            throw MeshDeviceDialer.Failure.refused(code: "CERT_EXPIRED", message: "")
        }
        let routes = membership.routes(to: computer.id, learned: presence[computer.id] ?? [])
        let credentials = try keychain.credentials(certificateDER: membership.memberCertDER)
        let session = try await dialer.open(computer: computer.id, direct: routes.direct, hub: routes.hub,
                                            preferredRoute: routes.preferred, trust: membership.trust,
                                            credentials: credentials, now: now)
        remember(route: session.route, for: computer.id)
        return session
    }

    /// Holds `envelope` as the mesh's policy when it passes C19 for this device, and saves it; the
    /// failure otherwise, leaving the held policy in place.
    func adoptPolicy(_ envelope: Data, now: Int64 = Int64(Date().timeIntervalSince1970)) -> MeshCertificateFailure? {
        guard let current = membership else { return .notAMember }
        switch current.adopting(policy: envelope, now: now) {
        case let .success(next):
            do { try store.save(next) } catch { return .policy("this device couldn't save it") }
            membership = next
            return nil
        case let .failure(failure):
            return failure
        }
    }

    /// Learns where the hub hears each machine (`mesh_presence`): every address the address rule
    /// allows.
    func learnPresence(_ members: [MeshPresenceEntry]) {
        var next: [String: [String]] = [:]
        for member in members {
            let addresses = member.addresses.filter {
                MeshInvite.host(of: $0).map { MeshAddressRule.hostClass($0.host) != nil } ?? false
            }
            if !addresses.isEmpty { next[member.memberID] = addresses }
        }
        presence = next
    }

    private func remember(route: String, for computer: String) {
        guard var current = membership, current.lastRoutes[computer] != route else { return }
        current.lastRoutes[computer] = route
        membership = current
        try? store.save(current)
    }

    private func run(_ client: MeshEnrollClient, invite: MeshInvite) {
        joiningComputer = invite.name
        phase = .dialing(redial: false)
        fingerprint = nil
        let store = store, keychain = keychain
        // The approval's storing and Stop waiting exclude each other (see `MeshJoinCommit`).
        let commit = MeshJoinCommit()
        joinCommit = commit
        // The client reports from its own task; its events reach the screen in order through this.
        let (events, sink) = AsyncStream.makeStream(of: MeshEnrollClient.Event.self)
        eventTask?.cancel()
        eventTask = Task { [weak self] in
            for await event in events { self?.apply(event) }
        }
        joinTask = Task { [weak self] in
            let outcome: Result<MeshEnrollClient.Outcome, Error>
            do {
                outcome = .success(try await client.run(store: { enrollment in
                    let membership = MeshMembership(enrollment: enrollment, invite: invite)
                    try commit.commit {
                        try keychain.storeCertificate(enrollment.memberCertDER)
                        try store.save(membership)
                    }
                }, onEvent: { sink.yield($0) }))
            } catch {
                outcome = .failure(error)
            }
            sink.finish()
            guard !Task.isCancelled else { return }
            self?.finish(outcome)
        }
    }

    private func apply(_ event: MeshEnrollClient.Event) {
        guard joinTask != nil else { return }
        switch event {
        case let .dialing(redial): phase = .dialing(redial: redial)
        case let .pending(expiresAt, fingerprint):
            self.fingerprint = fingerprint
            phase = .pending(expiresAt: expiresAt, fingerprint: fingerprint)
        case let .waiting(seconds): phase = .waiting(seconds: seconds, fingerprint: fingerprint)
        }
    }

    private func finish(_ outcome: Result<MeshEnrollClient.Outcome, Error>) {
        joinTask = nil
        joinCommit = nil
        switch outcome {
        case .success(.approved):
            do { membership = try store.load() } catch { self.error = "Joined, but couldn't read the membership back: \(error)" }
            phase = .approved
        case let .success(.refused(refusal)): phase = .ended(refusal.message)
        case .success(.expired): phase = .ended("No admin approved this device within 24 hours. Ask for a new invite.")
        case .success(.notHeld): phase = .ended(MeshEnrollClient.Outcome.notHeldMessage)
        case let .failure(error): phase = .ended(Self.joinMessage(error))
        }
    }

    static func joinMessage(_ error: Error) -> String {
        guard let failure = error as? MeshEnrollClient.Failure else { return String(describing: error) }
        switch failure {
        case let .unreachable(why): return "Couldn't reach the machine before the invite expired (\(why)). Ask for a new invite."
        case let .protocolError(why): return "The machine answered in a way this app can't read (\(why)). Update PurePoint on both."
        case let .bundle(why): return "The approval didn't pass this device's check (\(why)). Ask for a new invite."
        case let .request(why): return "Couldn't sign this device's request (\(why))."
        case let .store(why): return "Approved, but couldn't save the membership (\(why)). Open Devices again to collect it."
        case let .state(why): return "Couldn't keep the join's state (\(why))."
        }
    }

    static func keyMessage(_ error: Error) -> String {
        if error as? MeshDeviceKeychain.Failure == .noSecureEnclave {
            return "This device has no Secure Enclave, so it can't hold a mesh identity."
        }
        return "Couldn't make this device's keys: \(error)"
    }
}

/// When a join's approval becomes the membership, kept apart from Stop waiting. Either the approval
/// is stored whole (certificate, then membership) and stays, keys and all, or the join was
/// cancelled first and nothing is stored, so its keys can go. A cancel waits for a store under way.
nonisolated final class MeshJoinCommit: @unchecked Sendable {
    struct Cancelled: Error {}
    private let lock = NSLock()
    private var state = (committed: false, cancelled: false)

    /// Runs `store` unless the join was cancelled, and marks the approval stored once it returns.
    func commit(_ store: () throws -> Void) throws {
        try lock.withLock {
            guard !state.cancelled else { throw Cancelled() }
            try store()
            state.committed = true
        }
    }

    /// Cancels the join unless its approval is stored; true when it was.
    func cancel() -> Bool {
        lock.withLock {
            if state.committed { return true }
            state.cancelled = true
            return false
        }
    }
}

/// The signer a resumed join carries: a resumed join sends its saved request as first signed, so
/// a call to this means the state was lost between reading it and dialling.
private nonisolated struct ResumedJoinSigner: MeshJoinSigner {
    struct Unavailable: Error {}
    func signedJoinRequest(name: String, issuedAt: Int64, nonce: Data) throws -> MeshSignedJoinRequest { throw Unavailable() }
}
