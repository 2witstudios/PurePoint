import Foundation
import Testing
@testable import PurePoint

/// A flushed batch of conversation events folds into the snapshot in one pass,
/// and must land exactly where applying them one at a time would.
struct ConversationBatchApplyTests {

    @Test func givenGeneratedEventSequencesShouldFoldInABatchExactlyAsOneAtATime() throws {
        for seed in 1...400 {
            var rng = ConversationEventGenerator(seed: UInt64(seed))
            let base = try ConversationEventGenerator.baseSnapshot()
            let events = rng.events(count: rng.int(0..<80))

            var sequential = base
            for event in events { sequential.apply(event) }
            var batched = base
            batched.apply(events: events)

            #expect(batched == sequential, "seed \(seed)")
        }
    }

    @Test func givenAnEmptyBatchShouldLeaveTheSnapshotUnchanged() throws {
        let base = try ConversationEventGenerator.baseSnapshot()
        var snapshot = base

        snapshot.apply(events: [])

        #expect(snapshot == base)
    }

    @Test func givenInterleavedDeltasShouldAppendEachRunToTheItemItNames() throws {
        var snapshot = try ConversationEventGenerator.baseSnapshot()

        snapshot.apply(events: [
            .textDelta(itemId: "i0", text: "a"),
            .textDelta(itemId: "i0", text: "b"),
            .textDelta(itemId: "i1", text: "out"),
            .textDelta(itemId: "i0", text: "c"),
            .textDelta(itemId: "missing", text: "lost"),
        ])

        #expect(snapshot.items[0].body == .assistantMessage(text: "hiabc"))
        #expect(snapshot.items[1].body == .command(command: "ls", output: "out", exitCode: nil))
    }
}

/// Deterministic conversation event sequences for property tests: deltas
/// (often in runs on one item), item upserts and replacements, turn
/// boundaries, requests, queue changes and session updates.
struct ConversationEventGenerator {
    private var state: UInt64

    init(seed: UInt64) { state = seed }

    static let ids = ["i0", "i1", "i2", "i3", "i4", "missing"]

    static func baseSnapshot() throws -> ConversationSnapshot {
        let json = """
            {"agent_id":"ag-1","revision":1,
             "thread":{"driver":"claude","native_session_id":"sess-1"},
             "capabilities":{"streaming":true},
             "turn":{"id":"t0","status":"running","started_at_ms":1},
             "items":[
               {"id":"i0","turn_id":"t0","status":"running","type":"assistant_message","text":"hi"},
               {"id":"i1","turn_id":"t0","status":"running","type":"command","command":"ls","output":""}
             ],
             "requests":[]}
            """
        return try JSONDecoder().decode(ConversationSnapshot.self, from: Data(json.utf8))
    }

    /// SplitMix64.
    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }

    mutating func int(_ range: Range<Int>) -> Int {
        range.lowerBound + Int(next() % UInt64(range.count))
    }

    mutating func pick<T>(_ values: [T]) -> T { values[int(0..<values.count)] }

    mutating func events(count: Int) -> [ConversationEvent] {
        var events: [ConversationEvent] = []
        var lastDeltaId: String?
        for _ in 0..<count {
            let event = self.event(continuing: lastDeltaId)
            if case .textDelta(let id, _) = event { lastDeltaId = id } else { lastDeltaId = nil }
            events.append(event)
        }
        return events
    }

    mutating func item(id: String) -> ConversationItem {
        let status: ConversationItemStatus = pick([.running, .running, .completed])
        let body: ConversationItemBody = pick([
            .assistantMessage(text: "m"),
            .reasoning(text: ""),
            .command(command: "make", output: "", exitCode: nil),
            .tool(name: "Read", category: "read", title: "Read", input: "{}", output: ""),
            .notice(level: "info", text: "n"),
            .plan(entries: []),
        ])
        let started: Int64? = int(0..<2) == 0 ? nil : Int64(int(1..<100))
        let ended: Int64? = int(0..<2) == 0 ? nil : Int64(int(100..<200))
        return ConversationItem(
            id: id, turnId: "t0", status: status, startedAtMs: started, endedAtMs: ended, body: body)
    }

    private mutating func event(continuing lastDeltaId: String?) -> ConversationEvent {
        let text = pick(["a", "bc", " ", "\n", "é", "🙂"])
        if let lastDeltaId, int(0..<3) > 0 {
            return .textDelta(itemId: lastDeltaId, text: text)
        }
        switch int(0..<12) {
        case 0..<5:
            return .textDelta(itemId: pick(Self.ids), text: text)
        case 5, 6:
            return .item(item(id: pick(Self.ids + ["new-\(int(0..<4))"])))
        case 7:
            return .turnStarted(turnId: pick(["t0", "t1"]), startedAtMs: Int64(int(1..<50)))
        case 8:
            return .turnEnded(
                turnId: pick(["t0", "t1"]), status: pick(["completed", "cancelled"]), error: nil, failure: nil,
                retryAtMs: nil, endedAtMs: Int64(int(50..<300)))
        case 9:
            return .request(request(id: pick(["r0", "r1"]), pending: int(0..<2) == 0))
        case 10:
            return int(0..<2) == 0
                ? .queued(ConversationQueuedMessage(id: pick(["q0", "q1"]), text: text, state: "queued"))
                : .unqueued(id: pick(["q0", "q1"]))
        default:
            var update = ConversationSessionInfoUpdate()
            update.title = text
            return .sessionInfo(update)
        }
    }

    private func request(id: String, pending: Bool) -> ConversationRequest {
        let json = """
            {"id":"\(id)","turn_id":"t0","kind":"command","title":"Run","detail":"ls",
             "options":[],"status":"\(pending ? "pending" : "resolved")"}
            """
        // Fixed JSON shaped like the daemon's; decoding it cannot fail.
        return try! JSONDecoder().decode(ConversationRequest.self, from: Data(json.utf8))
    }
}
