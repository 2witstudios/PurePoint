#if os(iOS)
import Foundation

/// iOS twin of the Mac's `MachineConnection`, with the same API `MachineState` drives. Where the
/// Mac keeps a system `ssh -L` forward up, the iPad keeps the machine's SSH session up
/// (`SSHMachineSession`) and every daemon connection is an exec channel on it (IPAD-004). The
/// supervisor reconnects with the session's backoff, probes `health` through the relay, and
/// never starts a daemon (MACH-003). A host key that needs confirmation or changed stops the
/// supervisor until the user decides (IPAD-009). A connection that died without closing (a NAT
/// drop, a suspended app) is noticed by TCP keepalive, by probes that time out
/// (`ProbeTimeoutPolicy`) and by a probe on returning to the foreground, and is replaced.
actor MachineConnection {
    /// There is no forward process on iOS; quitting needs nothing ended synchronously.
    nonisolated struct Forward: Sendable {
        func terminate() {}
    }

    /// How long Start daemon may run, as on the Mac.
    static let startDaemonTimeout: TimeInterval = 60
    /// A probe's deadline.
    static let probeTimeout: TimeInterval = 8

    let machine: Machine
    let endpoint: DaemonEndpoint
    nonisolated let forward = Forward()
    nonisolated let session: SSHMachineSession
    private let onState: @Sendable (MachineConnectionState) -> Void
    private let onTrust: @Sendable (SSHTrustError?) -> Void
    private var supervisor: Task<Void, Never>?
    private var lastReported: MachineConnectionState = .disconnected
    private var generation = 0
    private var tracker = HealthProbeTracker()
    private var timeouts = ProbeTimeoutPolicy()
    /// A connect attempt is running; a nudge then lets it finish instead of starting another.
    private var connectInFlight = false
    private let probeDeadline: TimeInterval

    init(
        machine: Machine,
        connector: (any SSHConnector)? = nil,
        probeTimeout: TimeInterval = MachineConnection.probeTimeout,
        onTrust: @escaping @Sendable (SSHTrustError?) -> Void = { _ in },
        onState: @escaping @Sendable (MachineConnectionState) -> Void
    ) {
        self.machine = machine
        self.probeDeadline = probeTimeout
        self.endpoint = .machine(machine.id)
        self.onState = onState
        self.onTrust = onTrust
        session = SSHMachineSession(connector: connector ?? Self.connector(for: machine))
    }

    /// Citadel with the device identity and this machine's pin. A destination the iPad cannot
    /// use (an ssh config alias) fails every connect with a message saying so.
    nonisolated static func connector(for machine: Machine) -> any SSHConnector {
        guard let destination = machine.destination else { return UnusableDestinationConnector(machine: machine) }
        return CitadelSSHConnector(
            machineId: machine.id, machineName: machine.name, destination: destination,
            identities: .shared, pins: .shared)
    }

    func connect() {
        guard supervisor == nil else { return }
        SSHMachineSessions.shared.register(session, machineId: machine.id, machineName: machine.name)
        generation += 1
        let current = generation
        supervisor = Task { await self.supervise(generation: current) }
    }

    /// Stop probing and reporting but leave the session up, so writes already queued can
    /// still go through it before `disconnect`.
    func stopSupervising() {
        generation += 1
        supervisor?.cancel()
        supervisor = nil
    }

    func disconnect() async {
        generation += 1
        supervisor?.cancel()
        supervisor = nil
        timeouts = ProbeTimeoutPolicy()
        SSHMachineSessions.shared.unregister(machineId: machine.id, session: session)
        await session.disconnect()
        report(.disconnected)
    }

    nonisolated func terminateForQuit() {
        let session = self.session
        Task { await session.disconnect() }
    }

    /// Connect again now, skipping the backoff: after a host key was confirmed or reset, or a
    /// new identity was imported.
    func reconnectNow() async {
        stopSupervising()
        await session.disconnect()
        await session.resetBackoff()
        timeouts = ProbeTimeoutPolicy()
        connect()
    }

    /// Back in the foreground: iOS may have dropped the TCP connection while the app was
    /// suspended without either side seeing it close, so probe at once, and replace the
    /// session if that probe times out.
    func checkAfterForeground() async {
        guard supervisor != nil, await session.isConnected else { return }
        await probeAndReport(afterForeground: true)
    }

    /// A network path change (MACH-016): forget the backoff and act now. A session that is up
    /// is probed at once, as after the foreground, and replaced if that probe times out; one
    /// that is down, waiting out its backoff or the network, connects again now; one that is
    /// connecting keeps its attempt (only the backoff after it is reset), so a nudge never
    /// abandons a login halfway. A supervisor stopped for a host-key decision stays stopped.
    func nudge() async {
        guard supervisor != nil else { return }
        await session.resetBackoff()
        let isConnected = await session.isConnected
        // A disconnect may have run meanwhile; it must not be undone.
        guard supervisor != nil else { return }
        if isConnected {
            // Without a path a probe can only time out; the supervisor waits for one instead.
            guard NetworkPathStatus.shared.isSatisfied else { return }
            await probeAndReport(afterForeground: true)
        } else if !connectInFlight {
            stopSupervising()
            connect()
        }
    }

    /// Probe now rather than at the next interval — after Start daemon, for instance.
    func refreshNow() async {
        guard supervisor != nil, await session.isConnected else { return }
        await probeAndReport()
    }

    /// Start the daemon on the machine (an explicit user action, MACH-003): the Mac's start
    /// command as an SSH exec, given 60 s, then probe again.
    func startDaemon() async -> String? {
        let result = await Self.runCommand(
            MachineSSHCommands.startDaemonCommand, on: session, machine: machine.name,
            timeout: Self.startDaemonTimeout)
        await refreshNow()
        return result
    }

    /// Run a one-shot command over the session and return nil on exit 0, or why it failed.
    static func runCommand(
        _ command: String, on session: SSHMachineSession, machine: String, timeout: TimeInterval
    ) async -> String? {
        do {
            let opened = try await Deadline.run(
                seconds: SSHExecTransport.connectTimeout, cancellable: true,
                onTimeout: DaemonClientError.connectTimeout
            ) {
                try await session.openChannel(command)
            } discard: { late in
                late.channel.close()
                late.release()
            }
            defer {
                opened.channel.close()
                opened.release()
            }
            let end = try await Deadline.run(
                seconds: timeout, cancellable: true,
                onTimeout: SSHTransportError.connectFailed(machine: machine, detail: "timed out after \(Int(timeout)) s")
            ) {
                while true {
                    if case .end(let end) = await opened.channel.read() { return end }
                }
            } discard: { _ in }
            switch end {
            case .exited(0, _): return nil
            case .exited(SSHRelayErrors.commandNotFoundStatus, _):
                return SSHTransportError.puNotInstalled(machine: machine).localizedDescription
            case .exited(let status, let stderr):
                let detail = SSHRelayErrors.lastLine(stderr)
                return detail.isEmpty ? "exited with status \(status)" : detail
            case .disconnected: return "SSH connection closed"
            case .closedLocally: return "cancelled"
            }
        } catch {
            return error.localizedDescription
        }
    }

    // MARK: - Private

    private func isCurrent(_ generation: Int) -> Bool {
        !Task.isCancelled && generation == self.generation
    }

    private func supervise(generation: Int) async {
        // A dropped primary connection is reported at once rather than at the next poll.
        await session.setPrimaryDroppedHandler { [weak self] in
            Task { await self?.primaryDropped() }
        }
        while isCurrent(generation) {
            if !NetworkPathStatus.shared.isSatisfied, !(await session.isConnected) {
                // No usable path: no connect until one returns (MACH-016). The path change
                // nudges this connection, which restarts the supervisor at once.
                report(.waitingForNetwork)
                while isCurrent(generation), !NetworkPathStatus.shared.isSatisfied {
                    try? await Task.sleep(for: .seconds(1))
                }
                guard isCurrent(generation) else { return }
                await session.resetBackoff()
                continue
            }
            // As on the Mac, a machine whose last attempt failed reads Offline while it waits
            // out the backoff, and Connecting only once the next attempt starts.
            let retryDelay = await session.pendingRetryDelay
            if retryDelay > 0, !(await session.isConnected) {
                try? await Task.sleep(for: .seconds(retryDelay))
                guard isCurrent(generation) else { return }
            }
            if !(await session.isConnected) { report(.connecting) }
            do {
                connectInFlight = true
                defer { connectInFlight = false }
                try await session.connect()
            } catch let refusal as SSHTrustError {
                guard isCurrent(generation) else { return }
                // Never retried on its own: the user confirms, compares or resets.
                onTrust(refusal)
                report(.offline(refusal.localizedDescription, cause: .hostKey))
                supervisor = nil
                return
            } catch {
                guard isCurrent(generation) else { return }
                report(.offline(error.localizedDescription, cause: SSHFailureCause.of(error)))
                // The session paces the next attempt (backoff); a short pause keeps a cancelled
                // sleep from spinning.
                try? await Task.sleep(for: .milliseconds(100))
                continue
            }
            guard isCurrent(generation) else { return }
            onTrust(nil)
            tracker = HealthProbeTracker()
            var afterPathReturned = false
            while isCurrent(generation), await session.isConnected {
                if !NetworkPathStatus.shared.isSatisfied {
                    // Probes cannot pass without a path and would replace a connection that
                    // may survive a short gap; wait for the path, then probe at once.
                    report(.waitingForNetwork)
                    while isCurrent(generation), !NetworkPathStatus.shared.isSatisfied {
                        guard await session.isConnected else { break }
                        try? await Task.sleep(for: .seconds(1))
                    }
                    afterPathReturned = true
                    continue
                }
                let conclusive = await probeAndReport(afterForeground: afterPathReturned)
                afterPathReturned = false
                guard isCurrent(generation) else { return }
                // An inconclusive probe (BUSY, or a failure short of the limit) retries soon.
                let seconds = conclusive ? 10 : 2
                for _ in 0..<seconds where isCurrent(generation) {
                    guard await session.isConnected else { break }
                    try? await Task.sleep(for: .seconds(1))
                }
            }
            guard isCurrent(generation) else { return }
            report(.offline("SSH connection closed", cause: .network))
        }
    }

    /// The primary connection dropped: report it now and restart the supervisor, which may be
    /// waiting out a probe or its interval, so it reconnects (with the session's backoff).
    private func primaryDropped() async {
        guard supervisor != nil, !(await session.isConnected) else { return }
        report(.offline("SSH connection closed", cause: .network))
        stopSupervising()
        connect()
    }

    /// One `health` probe through the relay. Returns whether it settled the state.
    @discardableResult
    private func probeAndReport(afterForeground: Bool = false) async -> Bool {
        let outcome = await probe()
        if case .timedOut = outcome {
            switch timeouts.recordTimeout(afterForeground: afterForeground) {
            case .retry:
                return false
            case .reconnect:
                // The connection stopped answering without closing. The supervisor sees it
                // gone and reconnects through the backoff; its streams fail and resubscribe.
                await session.abandon(
                    SSHTransportError.connectFailed(machine: machine.name, detail: "the connection stopped answering"))
                return true
            case .unresponsive:
                // A new connection did not answer either: the relay, not the network.
                report(.offline("No answer from the daemon relay on \(machine.name)."))
                return true
            }
        }
        timeouts.recordAnswer()
        switch outcome {
        case .health(let probe):
            guard let availability = tracker.record(probe) else { return false }
            report(.connected(availability))
            return true
        case .noDaemon:
            // The relay ran and found no daemon (exit 69): stopped, never started (IPAD-006).
            tracker = HealthProbeTracker()
            report(.connected(.stopped))
            return true
        case .unusable(let message, let cause):
            report(.offline(message, cause: cause))
            return true
        case .timedOut:
            return false
        }
    }

    private enum Probe {
        case health(HealthProbe)
        case noDaemon
        /// No answer before the deadline: a dead connection, or a relay that prints nothing.
        case timedOut
        /// SSH works but the relay cannot serve: `pu` missing, a failing relay, or a login
        /// shell that writes to stdout.
        case unusable(String, SSHFailureCause)
    }

    private func probe() async -> Probe {
        let client = endpoint.makeClient()
        let machineName = machine.name
        let outcome: Result<DaemonResponse, Error>
        do {
            outcome = .success(
                try await Deadline.run(
                    seconds: probeDeadline, cancellable: true, onTimeout: DaemonClientError.requestTimeout
                ) {
                    try await client.send(.health)
                } discard: { _ in })
        } catch {
            outcome = .failure(error)
        }
        return Self.classify(outcome, machine: machineName)
    }

    private static func classify(_ outcome: Result<DaemonResponse, Error>, machine: String) -> Probe {
        switch outcome {
        case .success(.unknown(type: "parse_error")):
            return .unusable(
                "Unexpected output from the login shell on \(machine). Make sure your shell startup files print nothing for non-interactive sessions.", .other)
        case .success(let response):
            return .health(MachineHealth.classify(response))
        case .failure(DaemonClientError.notRunning):
            return .noDaemon
        case .failure(DaemonClientError.requestTimeout), .failure(DaemonClientError.connectTimeout):
            return .timedOut
        case .failure(let error as SSHTransportError):
            return .unusable(error.localizedDescription, SSHFailureCause.of(error))
        case .failure:
            return .health(.failed)
        }
    }

    private func report(_ state: MachineConnectionState) {
        guard state != lastReported else { return }
        lastReported = state
        onState(state)
    }
}

/// Decides what probe timeouts mean. A connection that died without closing keeps
/// `isConnected` true while every probe times out; any answer, even "no daemon" (exit 69),
/// shows the connection works. Several timeouts in a row replace the connection, and one right
/// after returning to the foreground does, since iOS often drops connections of a suspended
/// app. When the replacement times out as well, the network is not the cause: the machine is
/// reported unresponsive and keeps its connection until something answers.
nonisolated struct ProbeTimeoutPolicy: Sendable {
    static let timeoutsBeforeReconnect = 2

    enum Decision: Equatable, Sendable {
        /// Probe again soon.
        case retry
        /// Close the connection and connect again through the backoff.
        case reconnect
        /// Report the machine offline: the daemon relay does not answer.
        case unresponsive
    }

    private(set) var consecutiveTimeouts = 0
    /// The connection was already replaced for timeouts, and nothing has answered since.
    private(set) var reconnectedForTimeouts = false

    mutating func recordTimeout(afterForeground: Bool = false) -> Decision {
        consecutiveTimeouts += 1
        guard afterForeground || consecutiveTimeouts >= Self.timeoutsBeforeReconnect else { return .retry }
        consecutiveTimeouts = 0
        if reconnectedForTimeouts, !afterForeground { return .unresponsive }
        reconnectedForTimeouts = true
        return .reconnect
    }

    mutating func recordAnswer() {
        consecutiveTimeouts = 0
        reconnectedForTimeouts = false
    }
}

/// `health` replies as machine probes see them, on both platforms.
nonisolated enum MachineHealth {
    static func classify(_ response: DaemonResponse?) -> HealthProbe {
        switch response {
        case .healthReport(_, _, let version, _)?:
            DaemonProtocol.supportsRemote(version) ? .running : .incompatible(version)
        case .error(let code, _, _)? where code == "BUSY":
            .busy
        default:
            .failed
        }
    }
}

/// A registry entry the iPad cannot reach (an ssh config alias).
nonisolated struct UnusableDestinationConnector: SSHConnector {
    let machine: Machine

    func connect(onDisconnect: @escaping @Sendable () -> Void) async throws -> any SSHExecConnection {
        throw SSHTransportError.unsupportedDestination(machine: machine.name)
    }
}

nonisolated extension SSHFailureCause {
    /// The cause of a failed iPad connect or relay (MACH-018). Citadel reports what OpenSSH
    /// prints as typed errors; the relay's exit status and stderr go through `classify`.
    static func of(_ error: Error) -> SSHFailureCause {
        if error is SSHTrustError { return .hostKey }
        guard let error = error as? SSHTransportError else {
            return classify(exit: nil, stderr: error.localizedDescription)
        }
        switch error {
        case .authenticationFailed: return .auth
        case .puNotInstalled: return .puMissing
        case .relayFailed(_, let status, let detail): return classify(exit: status, stderr: detail)
        case .connectFailed(_, let detail): return classify(exit: nil, stderr: detail)
        case .unsupportedDestination: return .other
        }
    }
}
#endif
