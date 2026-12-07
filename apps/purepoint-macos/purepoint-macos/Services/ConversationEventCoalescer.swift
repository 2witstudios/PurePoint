import Foundation

/// Buffers one conversation's events and hands them on in batches, so a
/// streaming chat costs one main-actor hop per flush instead of one per token.
///
/// A batch goes out when `interval` has passed since its first event, or as
/// soon as `cap` events are waiting. Batches keep arrival order, never
/// overtake one another, and carry the newest revision. The cadence mirrors
/// `StreamAccumulator`'s 50 ms throttled flush.
actor ConversationEventCoalescer {
    typealias Deliver = @Sendable ([ConversationEvent], Int) async -> Void
    /// Waits out the window. Tests inject one they fire by hand.
    typealias Sleep = @Sendable (Duration) async -> Void

    nonisolated static let defaultInterval: Duration = .milliseconds(50)
    nonisolated static let defaultCap = 256

    private let interval: Duration
    private let cap: Int
    private let deliver: Deliver
    private let sleep: Sleep
    private var pending: [ConversationEvent] = []
    private var revision = 0
    private var pendingFlush: Task<Void, Never>?
    /// The newest batch handed on. Each batch waits for the one before it.
    private var lastDelivery: Task<Void, Never>?

    init(
        interval: Duration = defaultInterval, cap: Int = defaultCap,
        sleep: @escaping Sleep = { try? await Task.sleep(for: $0) },
        deliver: @escaping Deliver
    ) {
        self.interval = interval
        self.cap = max(1, cap)
        self.sleep = sleep
        self.deliver = deliver
    }

    /// Buffer `event`. At the cap this waits for the batch to be delivered,
    /// which holds back the reader while the main actor catches up.
    func add(_ event: ConversationEvent, revision: Int) async {
        pending.append(event)
        self.revision = revision
        if pending.count >= cap {
            await flush()
        } else if pendingFlush == nil {
            pendingFlush = Task { [weak self, interval, sleep] in
                await sleep(interval)
                guard !Task.isCancelled else { return }
                await self?.flushOnTimer()
            }
        }
    }

    /// Hand on everything buffered and wait until it, and every earlier
    /// batch, has been delivered.
    func flush() async {
        await handOn()?.value
    }

    /// Drop buffered events and stop the timer. Batches already handed on
    /// still arrive.
    func cancel() {
        pendingFlush?.cancel()
        pendingFlush = nil
        pending.removeAll()
    }

    private func flushOnTimer() {
        pendingFlush = nil
        handOn()
    }

    @discardableResult
    private func handOn() -> Task<Void, Never>? {
        pendingFlush?.cancel()
        pendingFlush = nil
        guard !pending.isEmpty else { return lastDelivery }
        let events = pending
        let revision = self.revision
        pending.removeAll(keepingCapacity: true)
        let previous = lastDelivery
        let deliver = self.deliver
        let delivery = Task {
            await previous?.value
            await deliver(events, revision)
        }
        lastDelivery = delivery
        return delivery
    }
}
