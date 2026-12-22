import Combine
import Foundation

// One `pu-device/2` session at a time from an iPhone or iPad to a machine in its mesh (C45; C2.1):
// opening it over the membership's routes, keeping it open while the app is in front, its state and
// this device's grants for the screens, and the newer-policy notice. What runs over the session is
// the agent model's (`apps/shared/AgentControl`). The iPhone and the iPad both compile this.

@MainActor final class MeshDeviceConnection: ObservableObject {
    enum Status: Equatable {
        case idle
        case connecting
        case connected
        case failed(String)
    }

    let membership: MeshMembershipModel
    @Published private(set) var computer: MeshComputer?
    @Published private(set) var status = Status.idle
    /// The machine holds a newer signed policy than this device (deferred nit from #591).
    @Published private(set) var policyNotice: MeshPolicyNotice?
    /// The route the session came over.
    @Published private(set) var route: String?

    /// A session opened over the mesh `host` names.
    var onOpen: (_ session: MeshDeviceSession, _ host: String) -> Void = { _, _ in }
    /// The open session's machine said what this device may do there, first and on every change.
    var onGrants: (_ grants: DeviceGrants) -> Void = { _ in }
    /// The session ended, from either side.
    var onEnd: (_ host: String) -> Void = { _ in }
    /// Opens the session; tests replace it.
    var dial: (MeshComputer) async throws -> MeshDeviceSession
    /// Waits between tries; tests replace it.
    var sleep: @Sendable (Double) async throws -> Void = { try await Task.sleep(for: .seconds($0)) }

    /// Seconds before each try to reopen a session that dropped.
    nonisolated static let reconnectDelays: [Double] = [1, 2, 4, 8, 15]
    /// A session that lasted this long starts the delays over.
    private static let settled: Duration = .seconds(30)
    /// Tries in a row a machine may hang up on before its hello until the device stops dialling.
    nonisolated static let turnedAwayLimit = 5

    private var session: MeshDeviceSession?
    private var openTask: Task<Void, Never>?
    private var watcher: Task<Void, Never>?
    private var foreground = true
    private var attempt = 0
    private var host: String?
    private var opened: ContinuousClock.Instant?
    private var drops = 0
    private var turnedAway = 0
    /// Why this device can't come back by itself. Only the person's own Try again dials past it.
    private var refusal: MeshSessionEnd?
    private var watch: AnyCancellable?

    init(membership: MeshMembershipModel) {
        self.membership = membership
        dial = { [membership] in try await membership.open($0) }
        // Leaving the mesh, or a policy that drops the machine, ends what was open on it.
        watch = membership.$membership.dropFirst().sink { [weak self] next in
            Task { @MainActor [weak self] in self?.membershipChanged(next) }
        }
    }

    var isOpen: Bool { session?.mux.isOpen ?? false }

    /// Opens a session to `computer`, closing any other first.
    func open(_ computer: MeshComputer) {
        close()
        self.computer = computer
        connect()
    }

    /// Ends the session and forgets the machine.
    func close() {
        end(reason: nil)
        computer = nil
        status = .idle
        turnedAway = 0
        refusal = nil
    }

    /// Reopens the chosen machine's session now, after it failed or ended.
    func retry() {
        guard computer != nil, session == nil else { return }
        drops = 0
        connect()
    }

    /// A session doesn't outlive the app in the background: iOS stops its sockets there.
    func setForeground(_ active: Bool) {
        guard foreground != active else { return }
        foreground = active
        guard active else { end(reason: nil); return }
        if let refusal { status = .failed(refusal.message) } else { retry() }
    }

    private func membershipChanged(_ next: MeshMembership?) {
        guard let computer else { return }
        guard let current = Self.follow(computer, in: next) else { close(); return }
        if current != computer { self.computer = current }
    }

    /// Names a mesh's sessions, whichever of its machines answers: they all serve the same machines.
    nonisolated static func host(mesh: String) -> String { "mesh:\(mesh)" }

    /// The open machine as `next` lists it, or nil when it left the mesh. A machine is its member
    /// ID: a renamed one keeps its session and shows the new name.
    nonisolated static func follow(_ computer: MeshComputer, in next: MeshMembership?) -> MeshComputer? {
        next?.computers.first { $0.id == computer.id }
    }

    /// `delay` first waits: a drop's own retry, which leaves the reason it dropped on screen.
    private func connect(after delay: Double? = nil) {
        guard foreground, let computer, let mesh = membership.membership else { return }
        openTask?.cancel()
        attempt += 1
        let token = attempt
        if delay == nil { status = .connecting }
        policyNotice = nil
        openTask = Task { [weak self, dial, sleep] in
            do {
                if let delay { try await sleep(delay) }
                let session = try await dial(computer)
                guard let self, token == attempt, !Task.isCancelled else { session.close(); return }
                openTask = nil
                adopt(session, mesh: mesh, token: token)
            } catch {
                guard let self, token == attempt, !Task.isCancelled else { return }
                openTask = nil
                if case MeshDeviceDialer.Failure.closed = error {
                    turnedAway += 1
                    fail(refusal ?? (turnedAway >= Self.turnedAwayLimit ? .turnedAway : .closed))
                } else {
                    fail(MeshSessionEnd(error))
                }
            }
        }
    }

    private func adopt(_ session: MeshDeviceSession, mesh: MeshMembership, token: Int) {
        let host = Self.host(mesh: mesh.meshID)
        self.session = session
        self.host = host
        opened = .now
        turnedAway = 0
        refusal = nil
        route = session.route
        policyNotice = session.policyNotice
        status = .connected
        onOpen(session, host)
        watcher = Task { [weak self] in
            let end = await Self.watch(session) { grants in
                guard let self, token == self.attempt else { return }
                self.onGrants(grants)
            }
            guard let self, token == attempt else { return }
            self.end(reason: end)
        }
        if let notice = policyNotice { refreshPolicy(over: session, notice: notice, token: token) }
        learnPresence(over: session, token: token)
    }

    /// Follows this device's grants on the session's machine for as long as the session lasts, and
    /// says how it ended: the machine writes the reason on every open request before it hangs up.
    private static func watch(
        _ session: MeshDeviceSession, onGrants: @escaping @MainActor (DeviceGrants) -> Void
    ) async -> MeshSessionEnd {
        let client = session.client(for: session.hello.machine)
        let cause = MeshSessionCause()
        session.mux.onEnd { cause.set($0) }
        var wait = 0.5
        while session.mux.isOpen, !Task.isCancelled {
            do {
                let (stream, reader) = try await client.connect()
                defer { stream.close() }
                try await DaemonClient.write(.deviceGrants(subscribe: true), to: stream)
                while true {
                    switch DaemonClient.parse(try await reader.readLine()) {
                    case let .deviceGrants(grants):
                        wait = 0.5
                        onGrants(grants)
                    case let .error(code, message, _):
                        // This request is the session machine's own, so PEER_IDENTITY is about this device.
                        if MeshErrors.sessionCodes.contains(code) || code == "PEER_IDENTITY" { return MeshSessionEnd(code: code, message: message) }
                        throw DaemonClientError.busy
                    default:
                        break
                    }
                }
            } catch {
                guard session.mux.isOpen else { break }
                try? await Task.sleep(for: .seconds(wait))
                wait = min(wait * 2, 15)
            }
        }
        return cause.value.map(MeshSessionEnd.init) ?? .closed
    }

    /// Fetches the machine's newer policy and holds it when it passes C19 here; a policy that drops
    /// the open machine then closes its session through the membership watch.
    private func refreshPolicy(over session: MeshDeviceSession, notice: MeshPolicyNotice, token: Int) {
        Task { [weak self] in
            guard let data = try? await session.client(for: session.hello.machine).sendRaw(.meshPolicyGet),
                  let reply = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                  let envelope = reply["envelope"] as? [String: Any],
                  let bytes = try? JSONSerialization.data(withJSONObject: envelope, options: [.sortedKeys]),
                  let self, token == attempt
            else { return }
            guard case let .newer(ours, theirs) = notice else { return }
            if let failure = membership.adoptPolicy(bytes) {
                policyNotice = .refused(ours: ours, theirs: theirs, reason: Self.reason(failure))
            } else {
                policyNotice = nil
            }
        }
    }

    /// Learns the hub's addresses for the mesh's machines, for this and later sessions' direct routes.
    private func learnPresence(over session: MeshDeviceSession, token: Int) {
        Task { [weak self] in
            guard case let .meshPresence(members)? = try? await session.client(for: session.hello.machine).send(.meshPresence),
                  let self, token == attempt
            else { return }
            membership.learnPresence(members)
        }
    }

    nonisolated static func reason(_ failure: MeshCertificateFailure) -> String {
        switch failure {
        case let .policy(why): why
        case .wrongMesh: "another mesh's root"
        case .notAMember: "this device isn't in it"
        default: "\(failure)"
        }
    }

    /// Shows why there is no session, and tries again unless trying can't help.
    private func fail(_ end: MeshSessionEnd) {
        guard computer != nil else { return }
        if end == .removed || end == .turnedAway { refusal = end }
        status = .failed(end.message)
        guard end.retries, foreground else { return }
        let delay = Self.reconnectDelays[min(drops, Self.reconnectDelays.count - 1)]
        drops += 1
        connect(after: delay * Double.random(in: 0.5...1))
    }

    /// Ends the session, keeping the machine chosen; `reason` is why when it wasn't asked for.
    private func end(reason: MeshSessionEnd?) {
        openTask?.cancel()
        openTask = nil
        watcher?.cancel()
        watcher = nil
        attempt += 1
        if let opened, opened.duration(to: .now) >= Self.settled { drops = 0 }
        opened = nil
        if let session {
            self.session = nil
            session.close()
        }
        route = nil
        if let host {
            self.host = nil
            onEnd(host)
        }
        guard computer != nil else { return }
        if let reason { fail(reason) } else { status = .idle }
    }
}

/// The first reason a session's stream gave for ending.
private nonisolated final class MeshSessionCause: @unchecked Sendable {
    private let lock = NSLock()
    private var error: Error?
    var value: Error? { lock.withLock { error } }
    func set(_ error: Error) { lock.withLock { self.error = self.error ?? error } }
}

/// Why a session couldn't open or ended, in the device's words, and whether opening it again could
/// help without the person doing something first.
nonisolated struct MeshSessionEnd: Equatable, Sendable {
    let message: String
    let retries: Bool

    static let closed = MeshSessionEnd(message: "That machine closed the session.", retries: true)

    private static let rejoin = "To add it again, choose Leave mesh on this device. Then, on one of your machines, open Settings › Devices, choose Add a phone or tablet and scan its code."
    static let removed = MeshSessionEnd(message: "This device was removed from the mesh. \(rejoin)", retries: false)
    /// The machine's policy neither lists this device nor revokes it: most often it was asleep when the
    /// device was approved. Not a removal, so it never suggests leaving the mesh.
    static let unknownDevice = MeshSessionEnd(
        message: "That machine doesn't know this device yet. It may not have the latest mesh settings. Open PurePoint on it, or wait for it to sync, then try again.",
        retries: false)
    /// A machine that hangs up on every try before its hello. It does that to a device removed while it
    /// was away, and gives no reason; it does the same for a moment when it has no room for a session.
    static let turnedAway = MeshSessionEnd(
        message: "That machine keeps turning this device away, most likely because the device was removed from the mesh. \(rejoin) If it wasn't removed, the machine may be busy: try again later.",
        retries: false)

    init(message: String, retries: Bool) {
        self.message = message
        self.retries = retries
    }

    init(code: String, message: String) {
        switch code {
        case "REVOKED":
            self = .removed
        case "PEER_IDENTITY":
            self = .unknownDevice
        case "CERT_EXPIRED":
            self.init(message: "This device's mesh certificate has expired. \(Self.rejoin)", retries: false)
        case "PROTOCOL_MISMATCH":
            self.init(message: "This device and that machine have different versions of PurePoint. Update PurePoint on both.", retries: false)
        case "NOT_IN_MESH":
            self.init(message: "That machine isn't in the mesh any more.", retries: false)
        case "SHUTDOWN":
            self.init(message: "PurePoint is restarting on that machine.", retries: true)
        case "PEER_BUSY", "TOO_MANY_CHANNELS":
            self.init(message: "That machine is busy.", retries: true)
        default:
            self.init(message: message.isEmpty ? "That machine refused the session (\(code))." : message, retries: true)
        }
    }

    init(_ error: Error) {
        switch error {
        case let failure as MeshDeviceDialer.Failure: self.init(failure)
        case let error as MuxError: self.init(.mux(error))
        case DaemonClientError.eof: self = .closed
        default: self.init(message: (error as? LocalizedError)?.errorDescription ?? String(describing: error), retries: true)
        }
    }

    private init(_ failure: MeshDeviceDialer.Failure) {
        switch failure {
        case .notInMesh:
            self.init(message: "This device isn't in a mesh.", retries: false)
        case .route(.noRoute):
            self.init(message: "This device knows no address for that machine. Join again from an invite it shows, or set up a hub.", retries: false)
        case .route(.notOffered):
            self.init(message: "That machine can't take device sessions right now. Update PurePoint on it; `pu mesh status` there says more.", retries: true)
        case let .route(.refusedIdentity(why)):
            self.init(message: "That machine's certificate didn't pass this device's check (\(why)).", retries: false)
        case .route(.timedOut):
            self.init(message: "No route to that machine answered. Check that it's on and on the same network or Tailscale.", retries: true)
        case let .route(route):
            self.init(message: "Couldn't reach that machine: \(route.description).", retries: true)
        case let .refused(code, message):
            self.init(code: code, message: message)
        case .mux(.notMux):
            self.init(message: "That machine answered in a way this app can't read. Update PurePoint on both.", retries: false)
        case let .mux(error):
            self.init(message: error.errorDescription ?? "The session failed.", retries: true)
        case .hello:
            self.init(message: "That machine's hello didn't match this device or the machine dialled.", retries: false)
        case .exporter:
            self.init(message: "Couldn't prove this device's Secure Enclave key on the session.", retries: false)
        case .closed:
            self = .closed
        case .timedOut:
            self.init(message: "That machine didn't finish opening the session in time.", retries: true)
        case let .connection(detail):
            self.init(message: "The session failed: \(detail)", retries: true)
        }
    }
}
