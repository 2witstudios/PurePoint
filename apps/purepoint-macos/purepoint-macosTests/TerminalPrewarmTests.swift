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

    @Test func givenThePointerRestingOnARowShouldPrewarmItWhenTheTimerFires() throws {
        var hover = SidebarHoverPrewarm()
        #expect(SidebarHoverPrewarm.delay == .milliseconds(80))
        let restHover = hover.hover("row-a")
        let rest = try #require(restHover)
        let fired = hover.fire(rest)
        #expect(fired)
        // Fires once per rest.
        let again = hover.fire(rest)
        #expect(!again)
    }

    @Test func givenThePointerLeavingBeforeTheTimerShouldCancelThePrewarm() throws {
        var hover = SidebarHoverPrewarm()
        let restHover = hover.hover("row-a")
        let rest = try #require(restHover)
        let left = hover.hover(nil)
        #expect(left == nil)
        let fired = hover.fire(rest)
        #expect(!fired)
    }

    @Test func givenThePointerMovingToAnotherRowShouldRestartTheTimerForThatRow() throws {
        var hover = SidebarHoverPrewarm()
        let restAHover = hover.hover("row-a")
        let restA = try #require(restAHover)
        let restBHover = hover.hover("row-b")
        let restB = try #require(restBHover)
        let firedA = hover.fire(restA)
        #expect(!firedA)
        let firedB = hover.fire(restB)
        #expect(firedB)
    }

    @Test func givenMovesWithinTheSameRowShouldNotRestartTheTimer() throws {
        var hover = SidebarHoverPrewarm()
        let restHover = hover.hover("row-a")
        let rest = try #require(restHover)
        let moved = hover.hover("row-a")
        #expect(moved == nil)
        let fired = hover.fire(rest)
        #expect(fired)
        // After it fired, resting on the same row does not prewarm it again.
        let stillThere = hover.hover("row-a")
        #expect(stillThere == nil)
    }

    @Test func givenThePointerLeavingAndReturningShouldNotLetTheFirstTimerFireEarly() throws {
        // Left and came back within 80ms: the first rest's timer must not prewarm the second.
        var hover = SidebarHoverPrewarm()
        let firstHover = hover.hover("row-a")
        let first = try #require(firstHover)
        _ = hover.hover(nil)
        let secondHover = hover.hover("row-a")
        let second = try #require(secondHover)
        let firedFirst = hover.fire(first)
        #expect(!firedFirst)
        let firedSecond = hover.fire(second)
        #expect(firedSecond)
    }
}
