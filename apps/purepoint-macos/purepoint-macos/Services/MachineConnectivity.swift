import Foundation

/// Whether the device has a usable network path, from `MachineNetworkWatcher`'s
/// `NWPathMonitor`. Machine supervisors read it before every SSH attempt: with no path they
/// report the machine as waiting for the network and make no attempt (MACH-016). It reads
/// satisfied until the monitor says otherwise.
nonisolated final class NetworkPathStatus: @unchecked Sendable {
    static let shared = NetworkPathStatus()

    private let lock = NSLock()
    private var satisfied = true

    var isSatisfied: Bool { lock.withLock { satisfied } }

    func update(satisfied value: Bool) {
        lock.withLock { satisfied = value }
    }
}

/// Which machines currently report a running daemon, readable from any actor. A remote
/// machine's streams (status, grid and project subscriptions, terminal attaches) that fail
/// while it is not connected wait here for it to come back instead of retrying on their own,
/// so only the machine's supervisor logs in over SSH during an outage (MACH-014, MACH-015).
/// `MachineState` keeps it current.
nonisolated final class MachineConnectivity: @unchecked Sendable {
    static let shared = MachineConnectivity()

    /// How often a waiting stream checks whether its machine is back.
    static let pollInterval: Duration = .milliseconds(200)
    /// The most a stream waits, once its machine is back, before reconnecting: each picks a
    /// uniformly random delay up to this, so a machine's streams do not all resubscribe at once.
    static let maxResumeDelayMilliseconds = 1000

    private let lock = NSLock()
    private var connected: Set<UUID> = []

    func isConnected(_ machineId: UUID) -> Bool {
        lock.withLock { connected.contains(machineId) }
    }

    func setConnected(_ isConnected: Bool, machineId: UUID) {
        lock.withLock {
            if isConnected {
                connected.insert(machineId)
            } else {
                connected.remove(machineId)
            }
        }
    }

    /// Whether a stream to `machineId` that just failed should wait for its machine rather
    /// than retry: it is remote and its machine is not connected. A local stream (nil) keeps
    /// its own retries.
    func shouldWait(forMachine machineId: UUID?) -> Bool {
        guard let machineId else { return false }
        return !isConnected(machineId)
    }

    /// The jitter before a waiting stream reconnects (0–1 s).
    static func resumeDelay() -> Duration {
        .milliseconds(Int.random(in: 0...maxResumeDelayMilliseconds))
    }
}
