import Foundation
import Testing

@testable import PurePoint

// What a pane does when the daemon answers its attach with AGENT_NOT_FOUND (PERF-NAV-ATTACH).
// At launch a pane attaches before its agent's PTY exists — the agent is suspended, being
// resumed or still spawning — so "not found" is only final when the app agrees the agent is gone.

private func agent(status: AgentStatus = .running, suspended: Bool = false) -> AgentModel {
    AgentModel(id: "ag-1", name: "ag-1", agentType: "claude", status: status, prompt: "", startedAt: "", suspended: suspended)
}

struct AttachNotFoundPolicyTests {

    // MARK: - Presence

    @Test func givenTheAppsViewOfTheAgentShouldNameItsPresence() {
        #expect(AgentAttachPresence(agent()) == .starting)
        #expect(AgentAttachPresence(agent(suspended: true)) == .suspended)
        #expect(AgentAttachPresence(agent(status: .broken)) == .ended)
        #expect(AgentAttachPresence(nil) == .unknown)
        #expect(AgentAttachPresence.starting.isAlive)
        #expect(AgentAttachPresence.suspended.isAlive)
        #expect(!AgentAttachPresence.ended.isAlive)
        #expect(!AgentAttachPresence.unknown.isAlive)
    }

    // MARK: - Retry and stop

    @Test func givenAnAgentStillStartingShouldKeepRetryingQuicklyThenBackOff() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.fastAttempts {
            #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.fastDelay))
        }
        #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.slowDelay))
    }

    @Test func givenAnAgentThatNeverGetsATerminalShouldEventuallyStop() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.maxStartingAttempts {
            #expect(policy.record(.starting) != .gone)
        }
        #expect(policy.record(.starting) == .gone)
    }

    @Test func givenASuspendedAgentShouldWaitForItsResumeWithoutGivingUp() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<(AttachNotFoundPolicy.maxStartingAttempts * 2) {
            #expect(policy.record(.suspended) == .waitWhileSuspended)
        }
        // Once resumed, the agent gets the full starting budget again.
        #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.fastDelay))
    }

    @Test func givenAnAgentThatEndedShouldStopAtOnce() {
        var policy = AttachNotFoundPolicy()
        #expect(policy.record(.ended) == .gone)
    }

    @Test func givenAnAgentTheAppDoesNotKnowShouldAllowAShortGraceThenStop() {
        // The app may not have read the agent's project yet; a removed agent never comes back.
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.unknownGraceAttempts {
            #expect(policy.record(.unknown) == .retry(after: AttachNotFoundPolicy.slowDelay))
        }
        #expect(policy.record(.unknown) == .gone)
    }

    @Test func givenAnAttachThatSucceededShouldStartCountingAgain() {
        var policy = AttachNotFoundPolicy()
        for _ in 0..<AttachNotFoundPolicy.maxStartingAttempts { _ = policy.record(.starting) }
        policy.reset()
        #expect(policy.record(.starting) == .retry(after: AttachNotFoundPolicy.fastDelay))
    }

    // MARK: - Reattach from the pane

    @Test func givenAPaneMarkedGoneShouldReattachOnlyOnceItsAgentIsAliveAgain() {
        func reattach(gone: Bool, ended: Bool = false, _ presence: AgentAttachPresence) -> Bool {
            AttachNotFoundPolicy.shouldReattach(
                isAttachDone: true, isAgentGone: gone, didStreamEnd: ended, presence: presence)
        }
        #expect(reattach(gone: true, .starting))
        #expect(reattach(gone: true, .suspended))
        #expect(!reattach(gone: true, .ended))
        #expect(!reattach(gone: true, .unknown))
        // A dropped connection reattaches as before; a finished stream only for a live agent.
        #expect(reattach(gone: false, .unknown))
        #expect(!reattach(gone: false, ended: true, .ended))
        #expect(reattach(gone: false, ended: true, .starting))
        #expect(!AttachNotFoundPolicy.shouldReattach(
            isAttachDone: false, isAgentGone: true, didStreamEnd: false, presence: .starting))
    }
}
