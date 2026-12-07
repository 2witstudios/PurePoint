import Foundation
import Testing

@testable import PurePoint

// Hover prewarm (PERF-NAV-2): resting the pointer on a sidebar row for 80 ms creates and
// attaches its agents' terminals off screen, so the click finds them already drawn.

private func agent(
    _ id: String = "ag-1", status: AgentStatus = .running, suspended: Bool = false, chat: Bool = false
) -> AgentModel {
    var model = AgentModel(
        id: id, name: id, agentType: "claude", status: status, prompt: "", startedAt: "", suspended: suspended)
    model.isChat = chat
    return model
}

struct TerminalPrewarmTests {

    // MARK: - Which agents

    @Test func givenARunningTerminalAgentWithoutAViewShouldPrewarmIt() {
        #expect(TerminalPrewarm.isEligible(agent(), hasView: false, isUnavailable: false))
    }

    @Test func givenAnAgentThatCannotDrawYetShouldNotPrewarmIt() {
        #expect(!TerminalPrewarm.isEligible(nil, hasView: false, isUnavailable: false))
        #expect(!TerminalPrewarm.isEligible(agent(), hasView: true, isUnavailable: false))
        #expect(!TerminalPrewarm.isEligible(agent(status: .broken), hasView: false, isUnavailable: false))
        #expect(!TerminalPrewarm.isEligible(agent(suspended: true), hasView: false, isUnavailable: false))
        #expect(!TerminalPrewarm.isEligible(agent(chat: true), hasView: false, isUnavailable: false))
    }

    @Test func givenARemoteAgentWhoseMachineIsDisconnectedShouldNotPrewarmIt() {
        #expect(!TerminalPrewarm.isEligible(agent(), hasView: false, isUnavailable: true))
    }

    // MARK: - Cap

    @Test func givenMorePrewarmsThanTheCapShouldEvictTheLeastRecent() {
        var set = TerminalPrewarmSet(capacity: 2)
        #expect(set.insert("a") == [])
        #expect(set.insert("b") == [])
        #expect(set.insert("c") == ["a"])
        #expect(set.ids == ["b", "c"])
    }

    @Test func givenAPrewarmTouchedAgainShouldMakeItTheMostRecent() {
        var set = TerminalPrewarmSet(capacity: 2)
        _ = set.insert("a")
        _ = set.insert("b")
        _ = set.insert("a")
        #expect(set.insert("c") == ["b"])
        #expect(set.ids == ["a", "c"])
    }

    @Test func givenAPrewarmedTerminalThatIsShownShouldStopCountingAgainstTheCap() {
        var set = TerminalPrewarmSet(capacity: 1)
        _ = set.insert("a")
        set.remove("a")
        #expect(!set.contains("a"))
        #expect(set.insert("b") == [])
    }

    @Test func givenTheDefaultCapShouldBeSmall() {
        #expect(TerminalPrewarmSet.defaultCapacity == 4)
    }
}

struct SidebarHoverPrewarmTests {

    @Test func givenThePointerRestingOnARowShouldPrewarmItWhenTheTimerFires() {
        var hover = SidebarHoverPrewarm()
        #expect(SidebarHoverPrewarm.delay == .milliseconds(80))
        #expect(hover.hover("row-a"))
        #expect(hover.fire("row-a"))
        // Fires once per rest.
        #expect(!hover.fire("row-a"))
    }

    @Test func givenThePointerLeavingBeforeTheTimerShouldCancelThePrewarm() {
        var hover = SidebarHoverPrewarm()
        #expect(hover.hover("row-a"))
        #expect(!hover.hover(nil))
        #expect(!hover.fire("row-a"))
    }

    @Test func givenThePointerMovingToAnotherRowShouldRestartTheTimerForThatRow() {
        var hover = SidebarHoverPrewarm()
        #expect(hover.hover("row-a"))
        #expect(hover.hover("row-b"))
        #expect(!hover.fire("row-a"))
        #expect(hover.fire("row-b"))
    }

    @Test func givenMovesWithinTheSameRowShouldNotRestartTheTimer() {
        var hover = SidebarHoverPrewarm()
        #expect(hover.hover("row-a"))
        #expect(!hover.hover("row-a"))
        #expect(hover.fire("row-a"))
        // After it fired, resting on the same row does not prewarm it again.
        #expect(!hover.hover("row-a"))
    }
}
