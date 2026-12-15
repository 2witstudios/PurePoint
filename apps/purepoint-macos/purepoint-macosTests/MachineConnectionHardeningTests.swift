import Foundation
import Testing

@testable import PurePoint

// Connection hardening (MACH-014 – MACH-018) shared by the Mac and the iPad. Runs in both test
// targets.

// MARK: - Failure classification (MACH-018)

/// The cases of `crates/pu-core/src/ssh_failure.rs`, so the two classifiers stay in step.
struct SSHFailureCauseTests {
    @Test func givenPreAuthCloseShouldReportServerRefused() {
        // given
        let samples = [
            "kex_exchange_identification: Connection closed by remote host\r\nConnection closed by 10.0.0.5 port 22",
            "kex_exchange_identification: read: Connection reset by peer",
            "ssh_exchange_identification: Connection closed by remote host",
        ]

        // when / then
        for stderr in samples {
            #expect(SSHFailureCause.classify(exit: 255, stderr: stderr) == .serverRefused, "\(stderr)")
        }
    }

    @Test func givenNetworkErrorsShouldReportNetwork() {
        // given
        let samples = [
            "ssh: connect to host studio port 22: Operation timed out",
            "ssh: connect to host 10.0.0.5 port 22: No route to host",
            "ssh: connect to host 10.0.0.5 port 22: Network is unreachable",
            "ssh: Could not resolve hostname studio: Name or service not known",
            "ssh: connect to host studio port 22: Connection refused",
            "Timeout, server studio not responding.",
            "client_loop: send disconnect: Broken pipe",
            "client_loop: send disconnect: Connection reset by peer",
            "read: Connection reset by peer",
        ]

        // when / then
        for stderr in samples {
            #expect(SSHFailureCause.classify(exit: 255, stderr: stderr) == .network, "\(stderr)")
        }
    }

    @Test func givenAuthAndHostKeyFailuresShouldNameThem() {
        #expect(SSHFailureCause.classify(exit: 255, stderr: "user@studio: Permission denied (publickey).") == .auth)
        #expect(SSHFailureCause.classify(exit: 255, stderr: "Host key verification failed.") == .hostKey)
        #expect(
            SSHFailureCause.classify(
                exit: 255,
                stderr: "@@@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @@@\nHost key verification failed.")
                == .hostKey)
    }

    @Test func givenRelayExitCodesShouldWinOverStderr() {
        #expect(SSHFailureCause.classify(exit: 69, stderr: "error: cannot connect to the daemon") == .daemonStopped)
        #expect(SSHFailureCause.classify(exit: 127, stderr: "sh: pu: not found") == .puMissing)
        #expect(SSHFailureCause.classify(exit: 9009, stderr: "") == .puMissing)
    }

    @Test func givenUnknownMessageShouldReportOther() {
        #expect(SSHFailureCause.classify(exit: nil, stderr: "something odd") == .other)
        #expect(SSHFailureCause.fromStderr("") == nil)
    }

    @Test func givenCausesShouldSayWhichNeedTheUser() {
        #expect(SSHFailureCause.serverRefused.isTransient)
        #expect(SSHFailureCause.network.isTransient)
        #expect(!SSHFailureCause.auth.isTransient)
        #expect(!SSHFailureCause.hostKey.isTransient)
        #expect(!SSHFailureCause.puMissing.isTransient)
        #expect(!SSHFailureCause.daemonStopped.isTransient)
    }

    @Test func givenServerRefusedShouldPointAtDoctor() {
        #expect(SSHFailureCause.serverRefused.summary.contains("pu doctor --machine"))
    }

    @Test func givenCauseShouldUseTheRustNames() {
        #expect(SSHFailureCause.allCases.map(\.rawValue) == [
            "server_refused", "network", "auth", "host_key", "pu_missing", "daemon_stopped", "other",
        ])
    }

    @Test func givenOfflineStateShouldDescribeTheCauseThenSSHsWords() {
        let refused = MachineConnectionState.offline("Connection closed by 10.0.0.5 port 22", cause: .serverRefused)
        #expect(refused.offlineDescription == SSHFailureCause.serverRefused.summary + " Connection closed by 10.0.0.5 port 22")
        #expect(MachineConnectionState.offline("odd").offlineDescription == "odd")
        #expect(MachineConnectionState.offline("", cause: .network).offlineDescription == SSHFailureCause.network.summary)
        #expect(MachineConnectionState.connecting.offlineDescription == nil)
    }

    @Test func givenAMeshRefusalShouldShowTheTablesTitleInPlaceOfOffline() {
        let refused = MachineConnectionState.offline(
            "studio refused the connection.", cause: .other, title: "Can't reach studio")
        #expect(refused.offlineStatus == "Can't reach studio")
        #expect(refused.offlineDescription == "studio refused the connection.")
        #expect(MachineConnectionState.offline("odd").offlineStatus == "Offline")
        #expect(MachineConnectionState.connecting.offlineStatus == nil)
    }
}

// MARK: - Backoff (MACH-016)

struct SSHReconnectBackoffTests {
    @Test func givenConsecutiveFailuresShouldStepOneTwoFourEightThenFifteen() {
        #expect((0...8).map { SSHReconnectBackoff.step(afterFailures: $0) } == [0, 1, 2, 4, 8, 15, 15, 15, 15])
    }

    @Test func givenJitterShouldScaleEachStepBetweenHalfAndAll() {
        #expect(SSHReconnectBackoff.delay(afterFailures: 4, factor: 0.5) == 4)
        #expect(SSHReconnectBackoff.delay(afterFailures: 5, factor: 1) == 15)
        // Out-of-range factors are clamped to equal jitter's [0.5, 1].
        #expect(SSHReconnectBackoff.delay(afterFailures: 3, factor: 0.1) == 2)
        #expect(SSHReconnectBackoff.delay(afterFailures: 3, factor: 3) == 4)
    }

    @Test func givenRandomJitterShouldStayInRange() {
        var backoff = SSHReconnectBackoff()
        let start = Date(timeIntervalSince1970: 0)
        for failures in 1...20 {
            let delay = backoff.recordFailure(at: start)
            let step = SSHReconnectBackoff.step(afterFailures: failures)
            #expect(delay >= step * 0.5 && delay <= step, "\(delay) for step \(step)")
        }
    }

    @Test func givenFailuresShouldDelayAndSuccessShouldReset() {
        let start = Date(timeIntervalSince1970: 0)
        var backoff = SSHReconnectBackoff(jitter: { 0.75 })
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
            log.recordFailure(cause: .network, message: "drop \(index)", at: start + Double(index))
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
        log.recordFailure(cause: .network, message: "timed out", at: start)
        log.recordFailure(cause: .network, message: "timed out", at: start + 2)
        log.recordFailure(cause: .serverRefused, message: "kex_exchange_identification", at: start + 4)
        #expect(log.entries.map(\.cause) == [.network, .serverRefused])
        #expect(log.entries[0].repeats == 1)
        #expect(log.isDown)
    }

    @Test func givenRecoveryShouldRecordHowLongEachFailureTook() {
        var log = MachineConnectionLog()
        log.recordFailure(cause: .network, message: "timed out", at: start)
        log.recordFailure(cause: .serverRefused, message: "kex", at: start + 4)
        log.recordRecovery(at: start + 10)
        #expect(log.entries.map(\.recoveredAfter) == [10, 6])
        #expect(!log.isDown)
        #expect(MachineConnectionLog.outcome(of: log.entries[0]) == "Recovered after 10 s")
        // A later recovery does not touch closed entries.
        log.recordRecovery(at: start + 100)
        #expect(log.entries.map(\.recoveredAfter) == [10, 6])
        // The same failure after a recovery is a new drop.
        log.recordFailure(cause: .network, message: "timed out", at: start + 200)
        #expect(log.entries.count == 3)
    }

    @Test func givenUserDisconnectShouldEndTheOutageWithoutRecovery() {
        var log = MachineConnectionLog()
        log.recordFailure(cause: .auth, message: "Permission denied", at: start)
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
        #expect(DaemonEndpoint.machine(machineId).makeClient().machineId == machineId)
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
