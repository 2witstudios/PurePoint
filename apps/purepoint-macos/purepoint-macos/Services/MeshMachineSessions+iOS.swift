#if os(iOS)
import Foundation

/// The iPad's one mesh session, as anything reaching a mesh machine sees it, from any actor.
/// `TabletMesh` keeps it current; every mesh machine is reached through whichever session is open.
nonisolated final class MeshMachineSessions: @unchecked Sendable {
    static let shared = MeshMachineSessions()

    enum State: Sendable {
        /// None is wanted: outside a mesh, or the app is in the background.
        case none
        case connecting
        case open(MeshDeviceSession)
        /// No machine of the mesh took one, and why the last didn't.
        case failed(String)
        /// Outside a mesh, trying the demo: its machines answer in memory.
        case demo(DemoMachines)

        /// Whether machines can be asked now.
        var isOpen: Bool {
            switch self {
            case .open, .demo: true
            case .none, .connecting, .failed: false
            }
        }
    }

    private let lock = NSLock()
    private var current = State.none
    private var observers: [UUID: @Sendable () -> Void] = [:]

    var state: State { lock.withLock { current } }

    /// Whether the open session is to `member` itself, and not through another machine.
    func isOpen(to member: String) -> Bool {
        if case .open(let session) = state { session.hello.machine == member } else { false }
    }

    func set(_ state: State) {
        let observers = lock.withLock { () -> [@Sendable () -> Void] in
            current = state
            return Array(self.observers.values)
        }
        for changed in observers { changed() }
    }

    /// Calls `changed` after every change, until the returned ID is removed.
    func observe(_ changed: @escaping @Sendable () -> Void) -> UUID {
        let id = UUID()
        lock.withLock { observers[id] = changed }
        return id
    }

    func remove(_ observer: UUID) {
        lock.withLock { observers[observer] = nil }
    }
}

/// A mesh machine's daemon over the session open now: a channel of its own per connection, straight
/// to the session's machine or through it to any other. With no session, none is running.
nonisolated struct MeshMachineTransport: DaemonTransport {
    let machineId: UUID
    var sessions = MeshMachineSessions.shared

    /// Whether another machine is in between now: the session is with that one.
    var isRelayed: Bool {
        guard case .open(let session) = sessions.state else { return false }
        return MeshMachines.uuid(memberId: session.hello.machine) != machineId
    }

    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        guard let member = MeshMachines.memberId(for: machineId) else { throw DaemonClientError.notRunning }
        switch sessions.state {
        case .open(let session): return try await session.client(for: member).transport.openStream(cancellable: cancellable)
        case .demo(let machines): return try await machines.transport(for: member).openStream(cancellable: cancellable)
        case .none, .connecting, .failed: throw DaemonClientError.notRunning
        }
    }
}
#endif
