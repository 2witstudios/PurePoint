#if os(iOS)
import Combine
import Foundation

/// The iPad's mesh: its membership, and one `pu-device/3` session kept open for as long as the app
/// is in use. Any machine of the mesh reaches all the others, so this opens the last one used and
/// moves on to the next when that one can't be reached. The machines are the sidebar's
/// (`AppState.meshMachines`), reached through `MeshMachineSessions`.
@MainActor final class TabletMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    /// The mesh's machines may have changed: joined, left, or a newer policy.
    var onRoster: () -> Void = {}
    /// What this iPad may do somewhere may have changed.
    var onGrants: () -> Void = {}

    private let sessions: MeshMachineSessions
    private let defaults: UserDefaults
    private var rotation = MeshRotation()
    /// Why no machine took a session, once each was tried; until one does.
    private var failure: String?
    private var started = false
    private var watches: Set<AnyCancellable> = []
    private static let lastMachineKey = "PP_mesh_last_machine"

    init(
        membership: MeshMembershipModel? = nil, sessions: MeshMachineSessions = .shared, defaults: UserDefaults = .standard
    ) {
        let membership = membership ?? MeshMembershipModel()
        self.membership = membership
        self.sessions = sessions
        self.defaults = defaults
        connection = MeshDeviceConnection(membership: membership)
        connection.alternate = { [weak self] computer, end in self?.alternate(to: computer, after: end) }
        connection.onOpen = { [weak self] session, _ in self?.opened(session) }
        connection.onGrants = { [weak self] _ in self?.onGrants() }
        connection.onEnd = { [weak self] _ in self?.sessions.set(.connecting) }
        connection.$status.sink { [weak self] in self?.show($0) }.store(in: &watches)
        connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }.store(in: &watches)
        membership.$membership.dropFirst().sink { next in
            Task { @MainActor [weak self] in self?.membershipChanged(next) }
        }.store(in: &watches)
    }

    /// The session, in words, for Settings.
    var statusText: String {
        switch connection.status {
        case .idle: "Not connected"
        case .connecting: failure ?? "Connecting over the mesh…"
        case .connected: "Connected through \(connection.computer?.name ?? "a machine")" + (connection.route.map { " via \($0)" } ?? "")
        case .failed(let message): message
        }
    }

    /// Opens the mesh's session, now and whenever this iPad joins one.
    func start() {
        guard !started else { return }
        started = true
        membershipChanged(membership.membership)
    }

    /// iOS stops a suspended app's sockets, so the session ends with the app's time in the background.
    func setForeground(_ active: Bool) {
        if active, !connection.isRefused { startOver() }
        connection.setForeground(active)
    }

    /// The network changed, or the person asked: try again now rather than at the next delay.
    func retry(byPerson: Bool = false) {
        guard case .failed = connection.status, byPerson || !connection.isRefused else { return }
        startOver()
        connection.retry()
    }

    /// Reaches `member` itself when the open session can't: its machine may be off the hub.
    func reach(_ member: String) {
        guard connection.computer?.id != member,
            let computer = membership.membership?.computers.first(where: { $0.id == member })
        else { return }
        startOver()
        connection.open(computer)
    }

    private func startOver() {
        failure = nil
        rotation = MeshRotation()
    }

    /// The machines to open, the last one used first.
    private var order: [MeshComputer] {
        let computers = membership.membership?.computers ?? []
        let last = defaults.string(forKey: Self.lastMachineKey)
        return computers.filter { $0.id == last } + computers.filter { $0.id != last }
    }

    private func membershipChanged(_ next: MeshMembership?) {
        guard started else { return }
        let open = connection.computer.flatMap { MeshDeviceConnection.follow($0, in: next) }
        if open == nil {
            startOver()
            if let first = order.first { connection.open(first) } else { connection.close() }
        }
        onRoster()
    }

    private func alternate(to computer: MeshComputer, after end: MeshSessionEnd) -> (computer: MeshComputer, now: Bool)? {
        let order = order
        guard let next = rotation.next(after: computer.id, retries: end.retries, among: order.map(\.id)),
            let machine = order.first(where: { $0.id == next.id })
        else { return nil }
        return (machine, next.now)
    }

    private func opened(_ session: MeshDeviceSession) {
        startOver()
        defaults.set(session.hello.machine, forKey: Self.lastMachineKey)
        sessions.set(.open(session))
    }

    private func show(_ status: MeshDeviceConnection.Status) {
        switch status {
        case .idle: sessions.set(.none)
        // A later round doesn't hide why the last one failed.
        case .connecting: sessions.set(failure.map { .failed($0) } ?? .connecting)
        case .connected: break
        case .failed(let message):
            failure = message
            sessions.set(.failed(message))
        }
    }
}

/// Which machine to open next, when one can't be: each once, at once; when none could, the first
/// that trying again could help, after the connection's delay, and round again.
nonisolated struct MeshRotation: Equatable, Sendable {
    /// The machines tried since a session last opened, and whether trying again could help.
    private var tried: [String: Bool] = [:]

    mutating func next(after id: String, retries: Bool, among order: [String]) -> (id: String, now: Bool)? {
        tried[id] = retries
        if let untried = order.first(where: { tried[$0] == nil }) { return (untried, true) }
        guard let again = order.first(where: { tried[$0] == true }) else { return nil }
        tried = tried.filter { !$0.value }
        return (again, false)
    }
}
#endif
