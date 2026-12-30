#if os(iOS)
import Combine
import Foundation

/// The iPad's mesh: its membership, and one `pu-device/3` session kept open for as long as the app
/// is in use (`MeshSessionKeeper`). The machines are the sidebar's (`AppState.meshMachines`), reached
/// through `MeshMachineSessions`.
@MainActor final class TabletMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    /// The mesh's machines may have changed: joined, left, or a newer policy.
    var onRoster: () -> Void = {}
    /// The demo's machines, while the person tries it. Only outside a mesh: a real one ends it.
    @Published private(set) var demo: DemoMachines?
    /// What this iPad may do somewhere may have changed.
    var onGrants: () -> Void = {}

    private let keeper: MeshSessionKeeper
    private let sessions: MeshMachineSessions
    private var watches: Set<AnyCancellable> = []

    init(
        membership: MeshMembershipModel? = nil, sessions: MeshMachineSessions = .shared,
        signingKeys: any SigningKeyStore = SigningKeychain(), defaults: UserDefaults = .standard
    ) {
        let membership = membership ?? MeshMembershipModel()
        self.membership = membership
        self.sessions = sessions
        connection = MeshDeviceConnection(membership: membership)
        keeper = MeshSessionKeeper(membership: membership, connection: connection, defaults: defaults)
        membership.onLeave = { try? signingKeys.removeAll() }
        connection.onOpen = { session, _ in sessions.set(.open(session)) }
        connection.onGrants = { [weak self] _ in self?.onGrants() }
        connection.onEnd = { _ in sessions.set(.connecting) }
        keeper.onStatus = { [weak self] in self?.show($0) }
        keeper.onMembership = { [weak self] in
            guard let self else { return }
            if self.membership.membership != nil {
                demo = nil
                // Joined in the background nothing is dialled yet, so nothing else replaces the demo's session.
                if case .demo = sessions.state { sessions.set(.none) }
            }
            onRoster()
        }
        show(connection.status)
        connection.objectWillChange.merge(with: keeper.objectWillChange)
            .sink { [weak self] in self?.objectWillChange.send() }.store(in: &watches)
    }

    /// The session, in words, for Settings.
    var statusText: String {
        switch connection.status {
        case .idle: "Not connected"
        case .connecting: keeper.failure ?? "Connecting over the mesh…"
        case .connected: "Connected through \(connection.computer?.name ?? "a machine")" + (connection.route.map { " via \($0)" } ?? "")
        case .failed(let message): message
        }
    }

    func start() { keeper.start() }

    func startDemo() {
        guard membership.membership == nil else { return }
        let machines = DemoMachines()
        demo = machines
        sessions.set(.demo(machines))
        onRoster()
    }

    func endDemo() {
        guard demo != nil else { return }
        demo = nil
        sessions.set(.none)
        onRoster()
    }

    func setForeground(_ active: Bool) { keeper.setForeground(active) }
    func retry(byPerson: Bool = false) { keeper.retry(byPerson: byPerson) }
    func reach(_ member: String) { keeper.reach(member) }

    private func show(_ status: MeshDeviceConnection.Status) {
        switch status {
        case .idle: sessions.set(demo.map { .demo($0) } ?? .none)
        // A later round doesn't hide why the last one failed.
        case .connecting: sessions.set(keeper.failure.map { .failed($0) } ?? .connecting)
        case .connected: break
        case .failed(let message): sessions.set(.failed(message))
        }
    }
}
#endif
