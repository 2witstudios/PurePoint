import Foundation
import Testing
@testable import PurePoint

/// Conversation events are buffered and handed on in batches, so a streaming
/// chat costs one main-actor hop per flush instead of one per token.
struct ConversationEventCoalescerTests {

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
    }

    private func delta(_ text: String) -> ConversationEvent {
        .textDelta(itemId: "msg", text: text)
    }

    private func coalescer(
        _ recorder: Recorder, interval: Duration = .milliseconds(50), cap: Int = 256
    ) -> ConversationEventCoalescer {
        ConversationEventCoalescer(interval: interval, cap: cap) { events, revision in
            await recorder.record(events, revision)
        }
    }

    @Test func givenEventsWithinOneWindowShouldDeliverOneOrderedBatchWithTheLatestRevision() async throws {
        let recorder = Recorder()
        let coalescer = coalescer(recorder)

        await coalescer.add(delta("a"), revision: 1)
        await coalescer.add(delta("b"), revision: 2)
        await coalescer.add(delta("c"), revision: 3)
        try await Task.sleep(for: .milliseconds(400))

        #expect(await recorder.batches == [.init(texts: ["a", "b", "c"], revision: 3)])
    }

    @Test func givenAnEventShouldHoldItUntilTheWindowCloses() async throws {
        let recorder = Recorder()
        let coalescer = coalescer(recorder, interval: .seconds(5))

        await coalescer.add(delta("a"), revision: 1)
        try await Task.sleep(for: .milliseconds(100))

        #expect(await recorder.batches.isEmpty)
        await coalescer.cancel()
    }

    @Test func givenAnIdleBufferAfterItsLastEventShouldStillFlushTheTail() async throws {
        let recorder = Recorder()
        let coalescer = coalescer(recorder)

        await coalescer.add(delta("a"), revision: 1)
        try await Task.sleep(for: .milliseconds(400))
        await coalescer.add(delta("tail"), revision: 2)
        try await Task.sleep(for: .milliseconds(400))

        #expect(await recorder.batches == [
            .init(texts: ["a"], revision: 1),
            .init(texts: ["tail"], revision: 2),
        ])
    }

    @Test func givenAFloodBeyondTheCapShouldFlushEarlyInOrder() async {
        let recorder = Recorder()
        let coalescer = coalescer(recorder, interval: .seconds(5), cap: 4)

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
        let coalescer = coalescer(recorder, interval: .seconds(5))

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
        let coalescer = coalescer(recorder)

        await coalescer.add(delta("a"), revision: 1)
        await coalescer.cancel()
        try await Task.sleep(for: .milliseconds(300))

        #expect(await recorder.batches.isEmpty)
    }
}
