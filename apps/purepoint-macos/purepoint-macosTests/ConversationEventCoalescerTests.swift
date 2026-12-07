import Foundation
import Testing
@testable import PurePoint

/// Conversation events are buffered and handed on in batches, so a streaming
/// chat costs one main-actor hop per flush instead of one per token.
///
/// No assertion depends on the machine's speed: tests that are not about the
/// window use an interval no run reaches and flush explicitly, and the timer
/// tests fire the window by hand.
struct ConversationEventCoalescerTests {

    /// Never reached in a test run.
    private static let never: Duration = .seconds(3600)

    /// Collects what the coalescer delivers, in arrival order.
    private actor Recorder {
        private(set) var batches: [Batch] = []

        struct Batch: Equatable {
            let texts: [String]
            let revision: Int
        }

        func record(_ events: [ConversationEvent], _ revision: Int) {
            let texts = events.map { event -> String in
                if case .textDelta(_, let text) = event { return text }
                return "?"
            }
            batches.append(Batch(texts: texts, revision: revision))
        }

        /// The batches once at least `count` have arrived (or a generous
        /// deadline passes, which the exact assertions then report).
        func batches(atLeast count: Int) async -> [Batch] {
            let deadline = ContinuousClock.now + .seconds(30)
            while batches.count < count, ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(5))
            }
            return batches
        }
    }

    /// A window timer the test fires by hand.
    private actor ManualTimer {
        private var sleepers: [CheckedContinuation<Void, Never>] = []

        func sleep() async {
            await withCheckedContinuation { sleepers.append($0) }
        }

        /// End the current window, waiting until the coalescer has armed it.
        func fire() async {
            let deadline = ContinuousClock.now + .seconds(30)
            while sleepers.isEmpty, ContinuousClock.now < deadline {
                try? await Task.sleep(for: .milliseconds(5))
            }
            let woken = sleepers
            sleepers.removeAll()
            for sleeper in woken { sleeper.resume() }
        }
    }

    private func delta(_ text: String) -> ConversationEvent {
        .textDelta(itemId: "msg", text: text)
    }

    private func coalescer(
        _ recorder: Recorder, interval: Duration = never, cap: Int = 256, timer: ManualTimer? = nil
    ) -> ConversationEventCoalescer {
        let deliver: ConversationEventCoalescer.Deliver = { events, revision in
            await recorder.record(events, revision)
        }
        guard let timer else {
            return ConversationEventCoalescer(interval: interval, cap: cap, deliver: deliver)
        }
        return ConversationEventCoalescer(interval: interval, cap: cap, sleep: { _ in await timer.sleep() }, deliver: deliver)
    }

    @Test func givenEventsWithinOneWindowShouldDeliverOneOrderedBatchWithTheLatestRevision() async {
        let recorder = Recorder()
        let coalescer = coalescer(recorder)

        await coalescer.add(delta("a"), revision: 1)
        await coalescer.add(delta("b"), revision: 2)
        await coalescer.add(delta("c"), revision: 3)
        await coalescer.flush()

        #expect(await recorder.batches == [.init(texts: ["a", "b", "c"], revision: 3)])
    }

    @Test func givenAnEventShouldHoldItUntilTheWindowCloses() async throws {
        let recorder = Recorder()
        let coalescer = coalescer(recorder)

        await coalescer.add(delta("a"), revision: 1)
        try await Task.sleep(for: .milliseconds(100))

        #expect(await recorder.batches.isEmpty)
        await coalescer.cancel()
    }

    @Test func givenTheWindowClosingShouldDeliverEverythingBufferedInIt() async {
        let recorder = Recorder()
        let timer = ManualTimer()
        let coalescer = coalescer(recorder, timer: timer)

        await coalescer.add(delta("a"), revision: 1)
        await coalescer.add(delta("b"), revision: 2)
        await timer.fire()

        #expect(await recorder.batches(atLeast: 1) == [.init(texts: ["a", "b"], revision: 2)])
    }

    @Test func givenAnIdleBufferAfterItsLastEventShouldStillFlushTheTail() async {
        let recorder = Recorder()
        let timer = ManualTimer()
        let coalescer = coalescer(recorder, timer: timer)

        await coalescer.add(delta("a"), revision: 1)
        await timer.fire()
        _ = await recorder.batches(atLeast: 1)
        await coalescer.add(delta("tail"), revision: 2)
        await timer.fire()

        #expect(await recorder.batches(atLeast: 2) == [
            .init(texts: ["a"], revision: 1),
            .init(texts: ["tail"], revision: 2),
        ])
    }

    @Test func givenAFloodBeyondTheCapShouldFlushEarlyInOrder() async {
        let recorder = Recorder()
        let coalescer = coalescer(recorder, cap: 4)

        for index in 1...10 {
            await coalescer.add(delta("\(index)"), revision: index)
        }

        #expect(await recorder.batches == [
            .init(texts: ["1", "2", "3", "4"], revision: 4),
            .init(texts: ["5", "6", "7", "8"], revision: 8),
        ])
        await coalescer.flush()
        #expect(await recorder.batches.last == .init(texts: ["9", "10"], revision: 10))
    }

    @Test func givenAnExplicitFlushShouldDeliverPendingEventsBeforeReturning() async {
        let recorder = Recorder()
        let coalescer = coalescer(recorder)

        await coalescer.add(delta("a"), revision: 7)
        await coalescer.flush()

        #expect(await recorder.batches == [.init(texts: ["a"], revision: 7)])
    }

    @Test func givenAnEmptyBufferShouldDeliverNothingOnFlush() async {
        let recorder = Recorder()
        let coalescer = coalescer(recorder)

        await coalescer.flush()

        #expect(await recorder.batches.isEmpty)
    }

    @Test func givenACancelledCoalescerShouldDropPendingEvents() async throws {
        let recorder = Recorder()
        let timer = ManualTimer()
        let coalescer = coalescer(recorder, timer: timer)

        await coalescer.add(delta("a"), revision: 1)
        await coalescer.cancel()
        await timer.fire()
        await coalescer.flush()

        #expect(await recorder.batches.isEmpty)
    }
}
