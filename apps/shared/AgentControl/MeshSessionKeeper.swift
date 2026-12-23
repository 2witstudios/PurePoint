import Combine
import Foundation

/// Keeps the one `pu-device/3` session of an iPhone or iPad to its mesh open, with nobody choosing a
/// machine: any machine reaches all the others, so this opens the last one used and moves on to the
/// next when that one can't be reached or goes away.
@MainActor final class MeshSessionKeeper: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    /// Why no machine took a session, once each was tried; until one does, or trying starts over.
    @Published private(set) var failure: String?
    /// Why each machine tried since then took none.
    @Published private(set) var reasons: [String: String] = [:]
    /// The connection's status changed, and what this says about it is current.
    var onStatus: (MeshDeviceConnection.Status) -> Void = { _ in }
    /// The mesh's machines may have changed: joined, left, or a newer policy.
    var onMembership: () -> Void = {}

    private let defaults: UserDefaults
    private var rotation = MeshRotation()
    private var opened: ContinuousClock.Instant?
    private var started = false
    private var watches: Set<AnyCancellable> = []
    private static let lastMachineKey = "PP_mesh_last_machine"
    /// A session that ended sooner doesn't start the round over, so machines that take one and drop
    /// it aren't opened in turn without a pause.
    private static let settled: Duration = .seconds(30)

    init(membership: MeshMembershipModel, connection: MeshDeviceConnection, defaults: UserDefaults) {
        self.membership = membership
        self.connection = connection
        self.defaults = defaults
        connection.alternate = { [weak self] computer, end in self?.alternate(to: computer, after: end) }
        connection.$status.dropFirst().sink { [weak self] in self?.show($0) }.store(in: &watches)
        membership.$membership.dropFirst().sink { next in
            Task { @MainActor [weak self] in self?.membershipChanged(next) }
        }.store(in: &watches)
    }

    /// Opens the mesh's session, now and whenever this device joins one.
    func start() {
        guard !started else { return }
        started = true
        membershipChanged(membership.membership)
    }

    /// iOS stops a suspended app's sockets, so the session ends with the app's time in the background.
    func setForeground(_ active: Bool) {
        guard connection.foreground != active else { return }
        if active, !connection.isRefused { startOver() }
        connection.setForeground(active)
    }

    /// The network changed, or the person asked: try again now rather than at the next delay.
    func retry(byPerson: Bool = false) {
        if byPerson, failure != nil, connection.status == .connecting {
            // A machine is being tried already: only say so.
            startOver()
            onStatus(.connecting)
            return
        }
        guard case .failed = connection.status, byPerson || !connection.isRefused else { return }
        startOver()
        connection.retry()
    }

    /// Reaches `member` itself when the open session can't: its machine may be off the hub.
    func reach(_ member: String) {
        // Already the one being opened: at most, try it now rather than at the next delay.
        guard connection.computer?.id != member else { return retry() }
        guard let computer = membership.membership?.computers.first(where: { $0.id == member })
        else { return }
        startOver()
        connection.open(computer)
    }

    private func startOver() {
        failure = nil
        reasons = [:]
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
        onMembership()
    }

    private func alternate(to computer: MeshComputer, after end: MeshSessionEnd) -> (computer: MeshComputer, now: Bool)? {
        if let opened, opened.duration(to: .now) >= Self.settled { rotation = MeshRotation() }
        opened = nil
        reasons[computer.id] = end.message
        let order = order
        guard let next = rotation.next(after: computer.id, retries: end.retries, among: order.map(\.id)),
            let machine = order.first(where: { $0.id == next.id })
        else { return nil }
        return (machine, next.now)
    }

    private func show(_ status: MeshDeviceConnection.Status) {
        switch status {
        case .idle, .connecting: break
        case .connected:
            failure = nil
            reasons = [:]
            opened = .now
            defaults.set(connection.computer?.id, forKey: Self.lastMachineKey)
        case .failed(let message): failure = message
        }
        onStatus(status)
    }
}

/// Which machine to open next, when one can't be: each once, at once; when none could, the first
/// that trying again could help, after the connection's delay, and round again.
nonisolated struct MeshRotation: Equatable, Sendable {
    /// The machines tried this round, and whether trying again could help.
    private var tried: [String: Bool] = [:]

    mutating func next(after id: String, retries: Bool, among order: [String]) -> (id: String, now: Bool)? {
        tried[id] = retries
        if let untried = order.first(where: { tried[$0] == nil }) { return (untried, true) }
        guard let again = order.first(where: { tried[$0] == true }) else { return nil }
        tried = tried.filter { !$0.value }
        return (again, false)
    }
}
