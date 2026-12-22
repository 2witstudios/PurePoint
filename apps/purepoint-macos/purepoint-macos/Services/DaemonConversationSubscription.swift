import Foundation

/// Follows one chat agent's conversation: a full snapshot, then its changes in
/// batches. Modeled after `DaemonStatusSubscription`.
///
/// The daemon sends one update per streamed chunk. Changes are coalesced
/// (`ConversationEventCoalescer`, ~50 ms or 256 events) so a busy chat costs
/// one main-actor hop per batch, not one per token.
actor DaemonConversationSubscription {
    let agentId: String
    private let client: DaemonClient
    /// Only the newest this many items in each snapshot.
    private let limit: Int?
    private var connection: (any DaemonByteStream)?
    private var coalescer: ConversationEventCoalescer?
    private var stopped = false

    /// Codes that say nothing about the conversation. A chat on another machine ends with the code of
    /// the session between the two machines, which they open again.
    private static let passing: Set<String> = ["BUSY", "PEER_BUSY", "PEER_UNREACHABLE", "SHUTDOWN", "CERT_EXPIRED"]

    init(agentId: String, client: DaemonClient, limit: Int? = nil) {
        self.agentId = agentId
        self.client = client
        self.limit = limit
    }

    /// Run until stopped, reconnecting when the stream drops. `onSnapshot`
    /// replaces the whole conversation; `onEvents` is a batch of changes to
    /// apply to it, in order, with the revision after the last one.
    /// `onUnavailable` reports why the conversation cannot be followed.
    func start(
        onSnapshot: @escaping @MainActor @Sendable (ConversationSnapshot) -> Void,
        onEvents: @escaping @MainActor @Sendable ([ConversationEvent], Int) -> Void,
        onUnavailable: @escaping @MainActor @Sendable (String) -> Void
    ) async {
        let coalescer = ConversationEventCoalescer { events, revision in
            await onEvents(events, revision)
        }
        self.coalescer = coalescer
        var backoff: UInt64 = 500_000_000
        let maxBackoff: UInt64 = 5_000_000_000
        while !stopped {
            do {
                try await run(onSnapshot: onSnapshot, coalescer: coalescer)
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

    func stop() async {
        stopped = true
        connection?.close()
        connection = nil
        await coalescer?.cancel()
    }

    private func run(
        onSnapshot: @escaping @MainActor @Sendable (ConversationSnapshot) -> Void,
        coalescer: ConversationEventCoalescer
    ) async throws {
        let (conn, reader) = try await client.connect()
        connection?.close()
        connection = conn
        try await DaemonClient.write(.conversationSubscribe(agentId: agentId, limit: limit), to: conn)

        do {
            while !stopped {
                let line = try await reader.readLine()
                switch DaemonClient.parse(line) {
                case .conversationSubscribed(let snapshot):
                    // Changes read before this snapshot belong before it.
                    await coalescer.flush()
                    await onSnapshot(snapshot)
                case .conversationUpdate(_, let revision, let event):
                    await coalescer.add(event, revision: revision)
                case .error(let code, let message, _):
                    // At its limit, not answering for now, or the session between two machines ended: try again.
                    if Self.passing.contains(code) { throw DaemonClientError.busy }
                    throw ConversationSubscriptionError.refused(message)
                default:
                    break
                }
            }
        } catch {
            // Deliver what was read before the stream dropped, ahead of any reconnect snapshot.
            if !stopped { await coalescer.flush() }
            throw error
        }
    }
}

nonisolated enum ConversationSubscriptionError: Error {
    case refused(String)
}
