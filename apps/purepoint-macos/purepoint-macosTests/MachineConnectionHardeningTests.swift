import Foundation
import Testing

@testable import PurePoint

// Connection hardening (MACH-014 – MACH-018) shared by the Mac and the iPad. Runs in both test
// targets.

// MARK: - Offline wording (MACH-018)

struct MachineConnectionStateTests {
    @Test func givenAMeshRefusalShouldShowTheTablesTitleInPlaceOfOffline() {
        let refused = MachineConnectionState.offline("studio refused the connection.", title: "Can't reach studio")
        #expect(refused.offlineStatus == "Can't reach studio")
        #expect(refused.offlineDescription == "studio refused the connection.")
        #expect(MachineConnectionState.offline("odd").offlineStatus == "Offline")
        #expect(MachineConnectionState.offline("odd").offlineDescription == "odd")
        #expect(MachineConnectionState.connecting.offlineStatus == nil)
        #expect(MachineConnectionState.connecting.offlineDescription == nil)
    }
}

// MARK: - Backoff (MACH-016)

struct ReconnectBackoffTests {
    @Test func givenConsecutiveFailuresShouldStepOneTwoFourEightThenFifteen() {
        #expect((0...8).map { ReconnectBackoff.step(afterFailures: $0) } == [0, 1, 2, 4, 8, 15, 15, 15, 15])
    }

    @Test func givenJitterShouldScaleEachStepBetweenHalfAndAll() {
        #expect(ReconnectBackoff.delay(afterFailures: 4, factor: 0.5) == 4)
        #expect(ReconnectBackoff.delay(afterFailures: 5, factor: 1) == 15)
        // Out-of-range factors are clamped to equal jitter's [0.5, 1].
        #expect(ReconnectBackoff.delay(afterFailures: 3, factor: 0.1) == 2)
        #expect(ReconnectBackoff.delay(afterFailures: 3, factor: 3) == 4)
    }

    @Test func givenRandomJitterShouldStayInRange() {
        var backoff = ReconnectBackoff()
        let start = Date(timeIntervalSince1970: 0)
        for failures in 1...20 {
            let delay = backoff.recordFailure(at: start)
            let step = ReconnectBackoff.step(afterFailures: failures)
            #expect(delay >= step * 0.5 && delay <= step, "\(delay) for step \(step)")
        }
    }

    @Test func givenFailuresShouldDelayAndSuccessShouldReset() {
        let start = Date(timeIntervalSince1970: 0)
        var backoff = ReconnectBackoff(jitter: { 0.75 })
        #expect(backoff.remainingDelay(at: start) == 0)
        #expect(backoff.recordFailure(at: start) == 0.75)
        #expect(backoff.recordFailure(at: start) == 1.5)
        #expect(backoff.remainingDelay(at: start) == 1.5)
        #expect(backoff.remainingDelay(at: start + 1) == 0.5)
        backoff.recordSuccess()
        #expect(backoff.remainingDelay(at: start) == 0)
        #expect(backoff.failures == 0)
    }
}

// MARK: - Connection log (MACH-018)

struct MachineConnectionLogTests {
    private let start = Date(timeIntervalSince1970: 1_000_000)

    @Test func givenMoreThanFiftyFailuresShouldKeepTheLastFifty() {
        // given
        var log = MachineConnectionLog()

        // when
        for index in 0..<60 {
            log.recordFailure(title: "Network", message: "drop \(index)", at: start + Double(index))
            log.recordRecovery(at: start + Double(index) + 0.5)
        }

        // then
        #expect(log.entries.count == MachineConnectionLog.capacity)
        #expect(log.entries.first?.message == "drop 10")
        #expect(log.newestFirst.first?.message == "drop 59")
        #expect(log.newestFirst.last?.message == "drop 10")
    }

    @Test func givenTheSameFailureAgainShouldCountItOnce() {
        var log = MachineConnectionLog()
        log.recordFailure(title: "Network", message: "timed out", at: start)
        log.recordFailure(title: "Network", message: "timed out", at: start + 2)
        log.recordFailure(title: "Can't reach studio", message: "no route", at: start + 4)
        #expect(log.entries.map(\.title) == ["Network", "Can't reach studio"])
        #expect(log.entries[0].repeats == 1)
        #expect(log.isDown)
    }

    @Test func givenRecoveryShouldRecordHowLongEachFailureTook() {
        var log = MachineConnectionLog()
        log.recordFailure(title: "Network", message: "timed out", at: start)
        log.recordFailure(title: "Can't reach studio", message: "no route", at: start + 4)
        log.recordRecovery(at: start + 10)
        #expect(log.entries.map(\.recoveredAfter) == [10, 6])
        #expect(!log.isDown)
        #expect(MachineConnectionLog.outcome(of: log.entries[0]) == "Recovered after 10 s")
        // A later recovery does not touch closed entries.
        log.recordRecovery(at: start + 100)
        #expect(log.entries.map(\.recoveredAfter) == [10, 6])
        // The same failure after a recovery is a new drop.
        log.recordFailure(title: "Network", message: "timed out", at: start + 200)
        #expect(log.entries.count == 3)
    }

    @Test func givenUserDisconnectShouldEndTheOutageWithoutRecovery() {
        var log = MachineConnectionLog()
        log.recordFailure(title: "Offline", message: "refused", at: start)
        #expect(MachineConnectionLog.outcome(of: log.entries[0]) == "Not recovered yet")
        log.recordEnded()
        log.recordRecovery(at: start + 5)
        #expect(log.entries[0].recoveredAfter == nil)
        #expect(MachineConnectionLog.outcome(of: log.entries[0]) == "Disconnected before recovering")
    }

    @Test func givenDurationsShouldReadNaturally() {
        #expect(MachineConnectionLog.duration(0.4) == "<1 s")
        #expect(MachineConnectionLog.duration(12) == "12 s")
        #expect(MachineConnectionLog.duration(120) == "2 min")
        #expect(MachineConnectionLog.duration(184) == "3 min 4 s")
        #expect(MachineConnectionLog.duration(7500) == "2 h 5 min")
    }
}

// MARK: - Retries follow the machine (MACH-014, MACH-015)

struct AttachRetryPolicyTests {
    @Test func givenRepeatedFailuresShouldRetryFastThenSlowThenGiveUp() {
        var policy = AttachRetryPolicy()
        let decisions = (0..<21).map { _ in policy.recordFailure(attached: false, machineIsDown: false) }
        #expect(decisions.prefix(5).allSatisfy { $0 == .retry(after: AttachRetryPolicy.fastDelay) })
        #expect(decisions[5..<20].allSatisfy { $0 == .retry(after: AttachRetryPolicy.slowDelay) })
        #expect(decisions[20] == .giveUp)
    }

    @Test func givenAnAttachThatSucceededShouldResetTheRetryCount() {
        var policy = AttachRetryPolicy()
        for _ in 0..<19 { _ = policy.recordFailure(attached: false, machineIsDown: false) }
        #expect(policy.retries == 19)
        // It attached, then the stream failed: counting starts over.
        #expect(policy.recordFailure(attached: true, machineIsDown: false) == .retry(after: AttachRetryPolicy.fastDelay))
        #expect(policy.retries == 1)
    }

    @Test func givenTheMachineIsDownShouldWaitWithoutSpendingRetries() {
        var policy = AttachRetryPolicy()
        for _ in 0..<100 {
            #expect(policy.recordFailure(attached: false, machineIsDown: true) == .waitForMachine)
        }
        #expect(policy.retries == 0)
        // A success before the outage still resets the count.
        for _ in 0..<5 { _ = policy.recordFailure(attached: false, machineIsDown: false) }
        #expect(policy.recordFailure(attached: true, machineIsDown: true) == .waitForMachine)
        #expect(policy.retries == 0)
    }
}

struct MachineConnectivityTests {
    private let machineId = UUID(uuidString: "6F1C2B3A-1111-4222-8333-944455556666")!

    @Test func givenLocalStreamShouldKeepItsOwnRetries() {
        #expect(!MachineConnectivity().shouldWait(forMachine: nil))
    }

    @Test func givenRemoteStreamShouldWaitOnlyWhileItsMachineIsDown() {
        let connectivity = MachineConnectivity()
        #expect(connectivity.shouldWait(forMachine: machineId))
        connectivity.setConnected(true, machineId: machineId)
        #expect(!connectivity.shouldWait(forMachine: machineId))
        #expect(connectivity.shouldWait(forMachine: UUID()))
        connectivity.setConnected(false, machineId: machineId)
        #expect(connectivity.shouldWait(forMachine: machineId))
    }

    @Test func givenResumeDelayShouldStayWithinOneSecond() {
        for _ in 0..<50 {
            let delay = MachineConnectivity.resumeDelay()
            #expect(delay >= .zero && delay <= .seconds(1))
        }
    }

    @Test func givenClientShouldKnowItsMachine() {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "m-client", kind: "computer", name: "client", admin: false)])
        let id = MeshMachines.uuid(memberId: "m-client")
        #expect(DaemonEndpoint.machine(id).makeClient().machineId == id)
        #expect(DaemonClient(socketPath: "/tmp/elsewhere/daemon.sock", transport: NeverTransport()).machineId == nil)
        #expect(DaemonClient(transport: NeverTransport()).machineId == nil)
    }
}

/// A transport for clients that are only inspected, never used.
private struct NeverTransport: DaemonTransport {
    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        throw DaemonClientError.notRunning
    }

    func openBlockingStream(timeout: TimeInterval) throws -> any DaemonBlockingByteStream {
        throw DaemonClientError.notRunning
    }
}
