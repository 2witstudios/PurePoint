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
        let r1 = set.insert("a")
        #expect(r1 == [])
        let r2 = set.insert("b")
        #expect(r2 == [])
        let r3 = set.insert("c")
        #expect(r3 == ["a"])
        #expect(set.ids == ["b", "c"])
    }

    @Test func givenAPrewarmTouchedAgainShouldMakeItTheMostRecent() {
        var set = TerminalPrewarmSet(capacity: 2)
        _ = set.insert("a")
        _ = set.insert("b")
        _ = set.insert("a")
        let r1 = set.insert("c")
        #expect(r1 == ["b"])
        #expect(set.ids == ["a", "c"])
    }

    @Test func givenAPrewarmedTerminalThatIsShownShouldStopCountingAgainstTheCap() {
        var set = TerminalPrewarmSet(capacity: 1)
        _ = set.insert("a")
        set.remove("a")
        #expect(!set.contains("a"))
        let r1 = set.insert("b")
        #expect(r1 == [])
    }

    @Test func givenTheDefaultCapShouldBeSmall() {
        #expect(TerminalPrewarmSet.defaultCapacity == 4)
    }
}

struct SidebarHoverPrewarmTests {

    @Test func givenThePointerRestingOnARowShouldPrewarmItWhenTheTimerFires() {
        var hover = SidebarHoverPrewarm()
        #expect(SidebarHoverPrewarm.delay == .milliseconds(80))
        let r1 = hover.hover("row-a")
        #expect(r1)
        let r2 = hover.fire("row-a")
        #expect(r2)
        // Fires once per rest.
        let r3 = hover.fire("row-a")
        #expect(!r3)
    }

    @Test func givenThePointerLeavingBeforeTheTimerShouldCancelThePrewarm() {
        var hover = SidebarHoverPrewarm()
        let r1 = hover.hover("row-a")
        #expect(r1)
        let r2 = hover.hover(nil)
        #expect(!r2)
        let r3 = hover.fire("row-a")
        #expect(!r3)
    }

    @Test func givenThePointerMovingToAnotherRowShouldRestartTheTimerForThatRow() {
        var hover = SidebarHoverPrewarm()
        let r1 = hover.hover("row-a")
        #expect(r1)
        let r2 = hover.hover("row-b")
        #expect(r2)
        let r3 = hover.fire("row-a")
        #expect(!r3)
        let r4 = hover.fire("row-b")
        #expect(r4)
    }

    @Test func givenMovesWithinTheSameRowShouldNotRestartTheTimer() {
        var hover = SidebarHoverPrewarm()
        let r1 = hover.hover("row-a")
        #expect(r1)
        let r2 = hover.hover("row-a")
        #expect(!r2)
        let r3 = hover.fire("row-a")
        #expect(r3)
        // After it fired, resting on the same row does not prewarm it again.
        let r4 = hover.hover("row-a")
        #expect(!r4)
    }
}
