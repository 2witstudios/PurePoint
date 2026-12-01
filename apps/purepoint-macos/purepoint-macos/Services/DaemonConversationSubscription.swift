import Foundation

/// Follows one chat agent's conversation: a full snapshot, then each change as
/// it happens. Modeled after `DaemonStatusSubscription`.
actor DaemonConversationSubscription {
    let agentId: String
    private let client: DaemonClient
    /// Only the newest this many items in each snapshot.
    private let limit: Int?
    private var connection: (any DaemonByteStream)?
    private var stopped = false

    init(agentId: String, client: DaemonClient, limit: Int? = nil) {
        self.agentId = agentId
        self.client = client
        self.limit = limit
    }

    /// Run until stopped, reconnecting when the stream drops. `onSnapshot`
    /// replaces the whole conversation; `onEvent` is one change to apply to it.
    /// `onUnavailable` reports why the conversation cannot be followed.
    func start(
        onSnapshot: @escaping @MainActor (ConversationSnapshot) -> Void,
        onEvent: @escaping @MainActor (ConversationEvent, Int) -> Void,
        onUnavailable: @escaping @MainActor (String) -> Void
    ) async {
        var backoff: UInt64 = 500_000_000
        let maxBackoff: UInt64 = 5_000_000_000
        while !stopped {
            do {
                try await run(onSnapshot: onSnapshot, onEvent: onEvent)
            } catch is CancellationError {
                break
            } catch ConversationSubscriptionError.refused(let message) {
                // The daemon answered and said no (not a chat agent, or gone): retrying cannot help.
                await onUnavailable(message)
                break
            } catch {
                if stopped { break }
            }
            guard !stopped else { break }
            do {
                try await Task.sleep(nanoseconds: backoff)
            } catch {
                break
            }
            backoff = min(backoff * 2, maxBackoff)
        }
    }

    func stop() {
        stopped = true
        connection?.close()
        connection = nil
    }

    private func run(
        onSnapshot: @escaping @MainActor (ConversationSnapshot) -> Void,
        onEvent: @escaping @MainActor (ConversationEvent, Int) -> Void
    ) async throws {
        let (conn, reader) = try await client.connect()
        connection?.close()
        connection = conn
        try await DaemonClient.write(.conversationSubscribe(agentId: agentId, limit: limit), to: conn)

        while !stopped {
            let line = try await reader.readLine()
            switch DaemonClient.parse(line) {
            case .conversationSubscribed(let snapshot):
                await onSnapshot(snapshot)
            case .conversationUpdate(_, let revision, let event):
                await onEvent(event, revision)
            case .error(let code, let message):
                if code == "BUSY" { throw DaemonClientError.busy }
                throw ConversationSubscriptionError.refused(message)
            default:
                break
            }
        }
    }
}

nonisolated enum ConversationSubscriptionError: Error {
    case refused(String)
}
