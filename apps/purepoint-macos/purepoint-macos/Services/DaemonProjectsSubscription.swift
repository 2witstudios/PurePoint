import Foundation

/// Follows a daemon's registered projects (protocol 13). The daemon sends the full list of
/// roots when the stream opens and again after every add or remove, so a project added or
/// removed from any device, or with `pu projects`, shows up here without polling.
/// Modeled after DaemonStatusSubscription; unlike it, it never gives up while running: a
/// restarted daemon is simply subscribed to again.
actor DaemonProjectsSubscription {
    private var connection: (any DaemonByteStream)?
    private var stopped = false
    private let client: DaemonClient

    private static let initialBackoff: UInt64 = 500_000_000  // 0.5s

    init(client: DaemonClient) {
        self.client = client
    }

    /// Delivers each list of roots, with their git identities when the daemon sends them
    /// (MESH-PROJ.1), until `stop()`. Reconnects with backoff after a failure. `onConnection`
    /// hears true each time the subscription is up and false each time it is lost (the daemon
    /// stopped or restarted), so the Local checkouts can grey and recover with it.
    func start(
        onChange: @escaping @MainActor ([String], [String: ProjectIdentity]?) -> Void,
        onConnection: (@MainActor (Bool) -> Void)? = nil
    ) async {
        var backoff = Self.initialBackoff
        let maxBackoff: UInt64 = 10_000_000_000  // 10s
        while !stopped {
            do {
                try await run(onChange: onChange, onConnection: onConnection)
                backoff = Self.initialBackoff
            } catch is CancellationError {
                return
            } catch {
                if !stopped { await onConnection?(false) }
                #if os(iOS)
                if await AppActivity.shared.isInBackground {
                    await AppActivity.shared.untilForeground()
                    backoff = Self.initialBackoff
                    continue
                }
                #endif
                // A remote machine that is down: only its supervisor reconnects. Resubscribe
                // once it is back (MACH-014).
                if let machineId = client.machineId, MachineConnectivity.shared.shouldWait(forMachine: machineId) {
                    guard await waitForMachine(machineId) else { return }
                    backoff = Self.initialBackoff
                    continue
                }
            }
            guard !stopped else { return }
            do { try await Task.sleep(nanoseconds: backoff) } catch { return }
            backoff = min(backoff * 2, maxBackoff)
        }
    }

    func stop() {
        stopped = true
        connection?.close()
        connection = nil
    }

    /// Wait until the machine reports connected, then a random 0–1 s so its streams do not
    /// all resubscribe at once (MACH-014). False when stopped or cancelled meanwhile.
    private func waitForMachine(_ machineId: UUID) async -> Bool {
        while !stopped, !MachineConnectivity.shared.isConnected(machineId) {
            do { try await Task.sleep(for: MachineConnectivity.pollInterval) } catch { return false }
        }
        guard !stopped else { return false }
        do { try await Task.sleep(for: MachineConnectivity.resumeDelay()) } catch { return false }
        return !stopped
    }

    private func run(
        onChange: @escaping @MainActor ([String], [String: ProjectIdentity]?) -> Void,
        onConnection: (@MainActor (Bool) -> Void)?
    ) async throws {
        let (conn, reader) = try await client.connect()
        // Stopped while connecting: nothing else would ever close this connection.
        guard !stopped else {
            conn.close()
            return
        }
        connection?.close()
        connection = conn
        try await DaemonClient.write(.subscribeProjects, to: conn)
        guard case .projectsSubscribed = DaemonClient.parse(try await reader.readLine()) else {
            throw DaemonStatusError.unexpectedResponse
        }
        await onConnection?(true)
        while !stopped {
            if case .projectsChanged(let projects, let identities) = DaemonClient.parse(try await reader.readLine()) {
                await onChange(projects, identities)
            }
        }
    }
}
