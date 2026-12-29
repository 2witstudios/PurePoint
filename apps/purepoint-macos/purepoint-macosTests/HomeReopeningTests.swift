import Testing

@testable import PurePoint

/// Quitting pauses what runs in this Mac's Home too, and no start resumes it there.
struct HomeReopeningTests {
    private func button(
        _ type: String, _ status: AgentStatus = .running, suspended: Bool = false, chat: Bool = false, inHome: Bool = true
    ) -> String? {
        var agent = AgentModel(
            id: "ag-1", name: "One", agentType: type, status: status, prompt: "", startedAt: "", suspended: suspended)
        agent.isChat = chat
        return agent.reopening(inHome: inHome)?.button
    }

    @Test func givenNoTerminalInHomeShouldOfferToBringItBack() {
        #expect(button("terminal", .broken) == "Reopen Terminal")
        #expect(button("terminal", suspended: true) == "Reopen Terminal")
        #expect(button("claude", suspended: true) == "Resume")
    }

    @Test func givenOneThatRunsOrIsAChatShouldOfferNothing() {
        #expect(button("terminal") == nil)
        #expect(button("claude") == nil)
        // It shows what it said, and has its own way on.
        #expect(button("claude", suspended: true, chat: true) == nil)
    }

    @Test func givenAProjectShouldOfferNothing() {
        #expect(button("terminal", .broken, inHome: false) == nil)
        #expect(button("terminal", suspended: true, inHome: false) == nil)
        #expect(button("claude", suspended: true, inHome: false) == nil)
    }
}
