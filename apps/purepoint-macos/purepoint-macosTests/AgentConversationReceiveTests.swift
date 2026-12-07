import Foundation
import Observation
import Testing
@testable import PurePoint

/// A flushed batch reaches the chat as one snapshot change, so SwiftUI
/// re-evaluates once per batch instead of once per token.
@MainActor
struct AgentConversationReceiveTests {

    /// Counts every change to `snapshot`, re-arming tracking synchronously so
    /// back-to-back assignments in one main-actor turn are each counted.
    @MainActor
    private final class PublishCounter {
        private(set) var count = 0

        func watch(_ conversation: AgentConversation) {
            withObservationTracking {
                _ = conversation.snapshot
            } onChange: { [weak self] in
                MainActor.assumeIsolated {
                    guard let self else { return }
                    self.count += 1
                    self.watch(conversation)
                }
            }
        }
    }

    private func conversation() throws -> AgentConversation {
        let conversation = AgentConversation(agentId: "ag-1")
        conversation.receive(try ConversationEventGenerator.baseSnapshot())
        return conversation
    }

    @Test func givenANonEmptyBatchShouldPublishTheSnapshotOnce() throws {
        let conversation = try conversation()
        let counter = PublishCounter()
        counter.watch(conversation)

        conversation.receive(
            [
                .textDelta(itemId: "i0", text: "a"),
                .textDelta(itemId: "i0", text: "b"),
                .textDelta(itemId: "i1", text: "out"),
            ], revision: 9)

        #expect(counter.count == 1)
        #expect(conversation.snapshot?.items[0].body == .assistantMessage(text: "hiab"))
    }

    @Test func givenABatchShouldTakeTheRevisionAfterItsLastEvent() throws {
        let conversation = try conversation()

        conversation.receive([.textDelta(itemId: "i0", text: "a")], revision: 42)

        #expect(conversation.snapshot?.revision == 42)
    }

    @Test func givenAnEmptyBatchShouldNotPublish() throws {
        let conversation = try conversation()
        let before = conversation.snapshot
        let counter = PublishCounter()
        counter.watch(conversation)

        conversation.receive([], revision: 99)

        #expect(counter.count == 0)
        #expect(conversation.snapshot == before)
    }
}
