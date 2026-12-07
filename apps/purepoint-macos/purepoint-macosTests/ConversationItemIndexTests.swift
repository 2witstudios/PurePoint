import Foundation
import Testing
@testable import PurePoint

/// The snapshot finds an item by id through a maintained index instead of
/// scanning every item. Whatever changes `items`, the index must agree with
/// where each item actually is (the last one, when ids repeat).
struct ConversationItemIndexTests {

    private func expectIndexMatchesItems(_ snapshot: ConversationSnapshot, _ context: String) {
        let ids = Set(snapshot.items.map(\.id)).union(ConversationEventGenerator.ids)
        for id in ids {
            let actual = snapshot.items.lastIndex(where: { $0.id == id })
            #expect(snapshot.itemPosition(id: id) == actual, "\(context): \(id)")
        }
    }

    @Test func givenAnyMutationPathShouldKeepTheIndexInStepWithItemPositions() throws {
        for seed in 1...300 {
            var rng = ConversationEventGenerator(seed: UInt64(seed))
            var snapshot = try ConversationEventGenerator.baseSnapshot()
            for step in 0..<rng.int(1..<60) {
                let count = snapshot.items.count
                switch rng.int(0..<9) {
                case 0, 1:
                    snapshot.apply(events: rng.events(count: rng.int(1..<6)))
                case 2:
                    let id = rng.pick(ConversationEventGenerator.ids)
                    snapshot.items.insert(rng.item(id: id), at: rng.int(0..<(count + 1)))
                case 3 where count > 0:
                    snapshot.items.remove(at: rng.int(0..<count))
                case 4 where count > 0:
                    let id = rng.pick(ConversationEventGenerator.ids)
                    snapshot.items[rng.int(0..<count)] = rng.item(id: id)
                case 5 where count > 1:
                    snapshot.items.swapAt(rng.int(0..<count), rng.int(0..<count))
                case 6:
                    snapshot.items.reverse()
                case 7 where count > 0:
                    snapshot.items.removeLast(rng.int(1..<(count + 1)))
                default:
                    var older: [ConversationItem] = []
                    for index in 0..<rng.int(1..<4) { older.append(rng.item(id: "old-\(index)")) }
                    snapshot.items.insert(contentsOf: older, at: 0)
                }
                expectIndexMatchesItems(snapshot, "seed \(seed) step \(step)")
            }
        }
    }

    @Test func givenRepeatedIdsShouldSendDeltasToTheLastOfThem() throws {
        var snapshot = try ConversationEventGenerator.baseSnapshot()
        snapshot.items = [
            ConversationItem(id: "dup", turnId: "t0", status: .running, body: .assistantMessage(text: "first")),
            ConversationItem(id: "dup", turnId: "t0", status: .running, body: .assistantMessage(text: "second")),
        ]

        snapshot.apply(.textDelta(itemId: "dup", text: "!"))

        #expect(snapshot.items.map(\.body) == [
            .assistantMessage(text: "first"), .assistantMessage(text: "second!"),
        ])
    }

    @Test func givenAnOlderHistoryPageShouldFindItsItemsAfterPrepending() throws {
        func snapshot(omitted: Int, items: String) throws -> ConversationSnapshot {
            let json = """
                {"agent_id":"ag-1","revision":1,"omitted_items":\(omitted),
                 "thread":{"driver":"claude","native_session_id":"sess-1"},
                 "capabilities":{},"items":[\(items)],"requests":[]}
                """
            return try JSONDecoder().decode(ConversationSnapshot.self, from: Data(json.utf8))
        }
        func item(_ id: String, _ text: String) -> String {
            #"{"id":"\#(id)","status":"completed","type":"assistant_message","text":"\#(text)"}"#
        }
        var current = try snapshot(omitted: 2, items: item("c", "now"))
        let page = try snapshot(omitted: 0, items: [item("a", "one"), item("b", "two"), item("c", "now")].joined(separator: ","))

        let prepended = current.prependHistory(page, before: "c")
        #expect(prepended)
        current.apply(events: [.textDelta(itemId: "a", text: "+"), .textDelta(itemId: "c", text: "+")])

        #expect(current.items.map(\.body) == [
            .assistantMessage(text: "one+"), .assistantMessage(text: "two"), .assistantMessage(text: "now+"),
        ])
        #expect(current.itemPosition(id: "b") == 1)
    }

    @Test func givenANewItemShouldIndexItAtTheEnd() throws {
        var snapshot = try ConversationEventGenerator.baseSnapshot()

        snapshot.apply(.item(ConversationItem(id: "new", turnId: "t0", status: .running, body: .reasoning(text: ""))))
        snapshot.apply(.textDelta(itemId: "new", text: "think"))

        #expect(snapshot.itemPosition(id: "new") == 2)
        #expect(snapshot.items[2].body == .reasoning(text: "think"))
    }
}
