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
    /// Consecutive failures (about 3.5 s of backoff) before a daemon that never
    /// answered is treated as gone rather than briefly busy or starting.
    private static let retriesBeforeDaemonLost = 4

    private let client: DaemonClient

    init(projectRoot: String, client: DaemonClient = DaemonEndpoint.local.makeClient()) {
        self.projectRoot = projectRoot
        self.client = client
    }

    /// Start the subscription loop with reconnection on failure.
    ///
    /// If an established stream drops, or the daemon stays unreachable for a few
    /// attempts (it died, or exited with the app instance that launched it),
    /// `onDaemonLost` is called once and the loop ends: retrying the socket alone
    /// would never start a daemon, nor init and resume on a replacement.
    func start(
        onEvent: @escaping @MainActor ([WorktreeModel], [AgentModel]) -> Void,
        onDaemonLost: (@MainActor () -> Void)? = nil
    ) async {
        guard !stopped else { return }

        var backoff: UInt64 = 500_000_000  // 0.5s
        let maxBackoff: UInt64 = 5_000_000_000  // 5s
        var retries = 0
        let maxRetries = 20

        while !stopped {
            do {
                try await runSubscriptionLoop(onEvent: onEvent)
                break
            } catch is CancellationError {
                break
            } catch is DaemonStatusError {
                break
            } catch {
                #if os(iOS)
                // A suspended app loses its streams: reconnect when it returns to the foreground,
                // without spending retries or declaring the daemon lost while it is in the background.
                if await AppActivity.shared.isInBackground {
                    await AppActivity.shared.untilForeground()
                    retries = 0
                    backoff = 500_000_000
                    continue
                }
                #endif
                // A remote machine that is down: only its supervisor reconnects. Resubscribe
                // once it is back, instead of retrying or declaring its daemon lost (MACH-014).
                if let machineId = client.machineId, MachineConnectivity.shared.shouldWait(forMachine: machineId) {
                    guard await waitForMachine(machineId) else { break }
                    retries = 0
                    backoff = 500_000_000
                    continue
                }
                retries += 1
                guard !stopped, retries <= maxRetries else { break }
                if subscribed || retries == Self.retriesBeforeDaemonLost, let onDaemonLost {
                    await onDaemonLost()
                    break
                }
                do {
                    try await Task.sleep(nanoseconds: backoff)
                } catch {
                    break
                }
                backoff = min(backoff * 2, maxBackoff)
            }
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
        self.connection?.close()
        self.connection = conn

        try await DaemonClient.write(.subscribeStatus(projectRoot: projectRoot), to: conn)

        let firstLine = try await reader.readLine()
        let firstResp = DaemonClient.parse(firstLine)
        guard case .statusSubscribed = firstResp else {
            // At its connection limit the daemon is alive: retry, don't give up.
            if case .error(let code, _, _) = firstResp, code == "BUSY" {
                throw DaemonClientError.busy
            }
            if case .error(_, let msg, _) = firstResp {
                throw DaemonStatusError.subscribeFailed(msg)
            }
            throw DaemonStatusError.unexpectedResponse
        }
        subscribed = true

        while !stopped {
            let line = try await reader.readLine()
            let resp = DaemonClient.parse(line)
            if case .statusEvent(let worktrees, let agents) = resp {
                let worktreeModels = DaemonWorkspaceService.parseWorktrees(worktrees)
                let agentModels = agents.map { report in
                    var model = AgentModel(
                        id: report.id,
                        name: report.name,
                        agentType: report.agentType,
                        status: AgentStatus(rawValue: report.status) ?? .lost,
                        prompt: report.prompt ?? "",
                        startedAt: report.startedAt ?? "",
                        sessionId: report.sessionId,
                        suspended: report.suspended,
                        signal: report.signal.flatMap { $0.identity.worktree_id == nil ? $0 : nil },
                        placement: report.placement
                    )
                    model.isChat = report.mode == "chat"
                    model.exitCode = report.exitCode
                    return model
                }
                await onEvent(worktreeModels, agentModels)
            }
        }
    }
}

enum DaemonStatusError: Error, LocalizedError {
    case subscribeFailed(String)
    case unexpectedResponse

    var errorDescription: String? {
        switch self {
        case .subscribeFailed(let msg): "Status subscribe failed: \(msg)"
        case .unexpectedResponse: "Unexpected response during status subscribe"
        }
    }
}
