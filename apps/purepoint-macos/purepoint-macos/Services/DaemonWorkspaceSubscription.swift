import Foundation

/// Receives workspace commands agents send through the daemon (`workspace_event`), applies
/// each to WorkspaceRegistry and writes the registry's answer back on the same connection.
/// Every event is answered: the agent's command waits for it. Actor isolation serializes writes.
actor DaemonWorkspaceSubscription {
    let projectRoot: String
    /// The registry's key for this project (its root locally, `machine:…` remotely).
    let projectId: String
    private let client: DaemonClient
    private weak var registry: WorkspaceRegistry?
    private var connection: (any DaemonByteStream)?
    private var stopped = false

    init(projectRoot: String, projectId: String? = nil, registry: WorkspaceRegistry, client: DaemonClient = DaemonEndpoint.local.makeClient()) {
        self.projectRoot = projectRoot
        self.projectId = projectId ?? projectRoot
        self.registry = registry
        self.client = client
    }

    /// Start the subscription loop with reconnection.
    func start() async {
        guard !stopped else { return }

        var backoff: UInt64 = 500_000_000  // 0.5s
        let maxBackoff: UInt64 = 5_000_000_000  // 5s
        var retries = 0
        let maxRetries = 20

        while !stopped {
            do {
                try await runSubscriptionLoop()
                break  // Normal exit
            } catch is CancellationError {
                break
            } catch {
                #if os(iOS)
                // A suspended app loses its streams: reconnect when it returns to the foreground,
                // without spending retries while it is in the background.
                if await AppActivity.shared.isInBackground {
                    await AppActivity.shared.untilForeground()
                    retries = 0
                    backoff = 500_000_000
                    continue
                }
                #endif
                // A remote machine that is down: only its supervisor reconnects. Resubscribe
                // once it is back, without spending retries (MACH-014).
                if let machineId = client.machineId, MachineConnectivity.shared.shouldWait(forMachine: machineId) {
                    guard await waitForMachine(machineId) else { break }
                    retries = 0
                    backoff = 500_000_000
                    continue
                }
                retries += 1
                guard !stopped, retries <= maxRetries else { break }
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

    private func runSubscriptionLoop() async throws {
        let reg = self.registry

        let (conn, reader) = try await client.connect()
        self.connection?.close()
        self.connection = conn

        try await DaemonClient.write(.subscribeWorkspace(projectRoot: projectRoot), to: conn)

        let firstLine = try await reader.readLine()
        let firstResponse = DaemonClient.parse(firstLine)
        guard case .workspaceSubscribed = firstResponse else {
            if case .error(_, let msg, _) = firstResponse {
                throw WorkspaceSubscriptionError.subscribeFailed(msg)
            }
            throw WorkspaceSubscriptionError.unexpectedResponse
        }

        /// Whether this daemon can read a simulator tab; asked when there is one to name.
        var knowsSimulators: Bool?
        while !stopped {
            let line = try await reader.readLine()
            let response = DaemonClient.parse(line)

            switch response {
            case .workspaceEvent(let event):
                let projectId = self.projectId
                var answer = await MainActor.run {
                    reg?.answer(event, projectId: projectId)
                        ?? WorkspaceAnswer(outcome: .notFound, message: "This project is not open in PurePoint.")
                }
                if answer.namesSimulator {
                    if knowsSimulators == nil { knowsSimulators = try await daemonKnowsSimulators() }
                    if knowsSimulators == false { answer = answer.withoutSimulators }
                }
                try await DaemonClient.write(
                    .answerWorkspace(projectRoot: projectRoot, requestId: event.requestId, answer: answer), to: conn)
            case .error(_, let message, _):
                throw WorkspaceSubscriptionError.subscribeFailed(message)
            case .unknown:
                // A command this app cannot read still gets an answer, so the agent is not left
                // waiting for the daemon's timeout.
                if let requestId = Self.unreadableRequestId(line) {
                    try await DaemonClient.write(
                        .answerWorkspace(projectRoot: projectRoot, requestId: requestId, answer: Self.notUnderstood),
                        to: conn)
                }
            default:
                break
            }
        }
    }

    private func daemonKnowsSimulators() async throws -> Bool {
        guard case .healthReport(_, _, let version, _) = try await client.send(.health) else { return false }
        return version >= WorkspaceAnswer.simulatorProtocol
    }

    /// The answer to a workspace command this app cannot decode.
    nonisolated static var notUnderstood: WorkspaceAnswer {
        WorkspaceAnswer(
            outcome: .notFound, message: "This PurePoint app does not understand that command; update the app.")
    }

    /// The request id of a `workspace_event` line whose command this app cannot decode.
    nonisolated static func unreadableRequestId(_ line: Data) -> String? {
        guard let object = try? JSONSerialization.jsonObject(with: line) as? [String: Any],
            object["type"] as? String == "workspace_event"
        else { return nil }
        return object["request_id"] as? String
    }
}

enum WorkspaceSubscriptionError: Error, LocalizedError {
    case subscribeFailed(String)
    case unexpectedResponse

    var errorDescription: String? {
        switch self {
        case .subscribeFailed(let msg): "Workspace subscribe failed: \(msg)"
        case .unexpectedResponse: "Unexpected response during workspace subscribe"
        }
    }
}
