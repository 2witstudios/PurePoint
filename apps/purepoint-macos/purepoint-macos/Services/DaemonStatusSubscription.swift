import Foundation

/// Subscribes to status events from the daemon and delivers parsed models.
/// Modeled after DaemonWorkspaceSubscription — actor isolation serializes writes.
actor DaemonStatusSubscription {
    let projectRoot: String
    private var connection: (any DaemonByteStream)?
    private var stopped = false
    /// Set once a subscription is established. Losing an established stream
    /// means the daemon went away; even if the socket answers again it may be a
    /// replacement that has never initialized this project or resumed its agents.
    private var subscribed = false
    /// Whether this connection has delivered a status.
    private var delivered = false
    /// Consecutive failures (about 3.5 s of backoff) before a daemon that never
    /// answered is treated as gone rather than briefly starting.
    private static let retriesBeforeDaemonLost = 4
    /// The longest wait between tries at a daemon that can't be reached, and at one that
    /// answers but refuses the stream: the refusal may last.
    private static let maxBackoff: Duration = .seconds(5)
    private static let maxRefusedBackoff: Duration = .seconds(30)

    private let client: DaemonClient
    private let firstBackoff: Duration

    init(
        projectRoot: String, client: DaemonClient = DaemonEndpoint.local.makeClient(),
        firstBackoff: Duration = .milliseconds(500)
    ) {
        self.projectRoot = projectRoot
        self.client = client
        self.firstBackoff = firstBackoff
    }

    /// Follow the project's status until stopped, opening the stream again with backoff
    /// however it ends.
    ///
    /// An error reply, to the subscribe or in place of a status, comes from a daemon that is
    /// there (at its connection limit, or relaying for a machine it can't reach just now), so
    /// it is only ever retried; `onInterrupted` hears when it ended a stream that had delivered.
    ///
    /// If an established stream drops, or the daemon stays unreachable for a few
    /// attempts (it died, or exited with the app instance that launched it),
    /// `onDaemonLost` is called once and the loop ends: retrying the socket alone
    /// would never start a daemon, nor init and resume on a replacement.
    func start(
        onEvent: @escaping @MainActor ([WorktreeModel], [AgentModel]) -> Void,
        onInterrupted: @escaping @MainActor () -> Void,
        onDaemonLost: @escaping @MainActor () -> Void
    ) async {
        var backoff = firstBackoff
        var retries = 0

        while !stopped {
            delivered = false
            let refused: Bool
            do {
                try await runSubscriptionLoop(onEvent: onEvent)
                break
            } catch is CancellationError {
                break
            } catch let error as DaemonStatusError {
                DaemonLog.background(error, context: "following \(projectRoot)")
                refused = true
            } catch {
                refused = false
            }
            connection?.close()
            connection = nil
            guard !stopped else { break }
            #if os(iOS)
            // A suspended app loses its streams: reconnect when it returns to the foreground,
            // without spending retries or declaring the daemon lost while it is in the background.
            if await AppActivity.shared.isInBackground {
                await AppActivity.shared.untilForeground()
                retries = 0
                backoff = firstBackoff
                continue
            }
            #endif
            // A remote machine that is down: only its supervisor reconnects. Resubscribe
            // once it is back, instead of retrying or declaring its daemon lost (MACH-014).
            if let machineId = client.machineId, MachineConnectivity.shared.shouldWait(forMachine: machineId) {
                guard await waitForMachine(machineId) else { break }
                retries = 0
                backoff = firstBackoff
                continue
            }
            if delivered { backoff = firstBackoff }
            if refused {
                retries = 0
                if delivered { await onInterrupted() }
            } else {
                retries += 1
                if subscribed || retries == Self.retriesBeforeDaemonLost {
                    await onDaemonLost()
                    break
                }
            }
            do { try await Task.sleep(for: backoff) } catch { break }
            backoff = min(backoff * 2, refused ? Self.maxRefusedBackoff : Self.maxBackoff)
        }
    }

    /// Stop the subscription.
    func stop() {
        stopped = true
        connection?.close()
        connection = nil
    }

    // MARK: - Private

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

    private func runSubscriptionLoop(
        onEvent: @escaping @MainActor ([WorktreeModel], [AgentModel]) -> Void
    ) async throws {
        let (conn, reader) = try await client.connect()
        // Stopped while connecting: `stop` had no connection to close.
        guard !stopped else {
            conn.close()
            return
        }
        self.connection = conn

        try await DaemonClient.write(.subscribeStatus(projectRoot: projectRoot), to: conn)

        let firstLine = try await reader.readLine()
        let firstResp = DaemonClient.parse(firstLine)
        guard case .statusSubscribed = firstResp else {
            if case .error(_, let msg, _) = firstResp {
                throw DaemonStatusError.refused(msg)
            }
            throw DaemonStatusError.unexpectedResponse
        }
        subscribed = true

        while !stopped {
            let line = try await reader.readLine()
            switch DaemonClient.parse(line) {
            case .statusEvent(let worktrees, let agents):
                delivered = true
                let worktreeModels = DaemonWorkspaceService.parseWorktrees(worktrees)
                let agentModels = agents.map(AgentModel.init(from:))
                await onEvent(worktreeModels, agentModels)
            case .error(_, let msg, _):
                // The daemon ended the stream but leaves the connection open, so waiting for
                // the next line would wait forever.
                throw DaemonStatusError.refused(msg)
            default:
                break
            }
        }
    }
}

enum DaemonStatusError: Error, LocalizedError {
    case refused(String)
    case unexpectedResponse

    var errorDescription: String? {
        switch self {
        case .refused(let msg): "The daemon refused the status stream: \(msg)"
        case .unexpectedResponse: "Unexpected response during status subscribe"
        }
    }
}
