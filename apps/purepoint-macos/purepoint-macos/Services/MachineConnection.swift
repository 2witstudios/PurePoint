import Foundation

/// What the app knows about a machine's daemon that answers.
nonisolated enum DaemonAvailability: Equatable, Sendable {
    case running
    /// The daemon speaks another protocol version; no other requests are made.
    case incompatible(Int)
}

nonisolated enum MachineConnectionState: Equatable, Sendable {
    case disconnected
    case connecting
    /// No usable network path: nothing is tried until one returns (MACH-016).
    case waitingForNetwork
    case connected(DaemonAvailability)
    /// The last probe failed, or the connection dropped, and why. A refusal carries the C43
    /// table's title too ("Can't reach studio"), which its row shows in place of "Offline", and its code.
    case offline(String, title: String? = nil, code: String? = nil)

    var isDaemonRunning: Bool { self == .connected(.running) }

    /// The row's short status while offline: the mesh table's title, else "Offline".
    var offlineStatus: String? {
        guard case .offline(_, let title, _) = self else { return nil }
        return title ?? "Offline"
    }

    /// Why the machine is offline, for its row; nil with no reason to show.
    var offlineDescription: String? {
        guard case .offline(let detail, _, _) = self else { return nil }
        return detail.isEmpty ? nil : detail
    }
}

#if os(macOS)
/// A machine's connection state on the Mac. The local daemon serves the machine's virtual socket
/// (`MeshMachines.socketPath`); `health` there is the target's, relayed, and is the row's state
/// (C41). Nothing here starts a daemon (MACH-003), and the remote daemon and its agents keep
/// running whatever this does (MACH-004). A wake, a network path change or the app becoming active
/// (`nudge`) cuts every wait short except one on a policy apply.
actor MachineConnection {
    let machine: Machine
    let endpoint: DaemonEndpoint
    private let onState: @Sendable (MachineConnectionState) -> Void
    private var supervisor: Task<Void, Never>?
    private var lastReported: MachineConnectionState = .disconnected
    private var generation = 0
    private var backoff = ReconnectBackoff()
    /// The last probe's state and strikes, for the next verdict.
    private var track = MeshProbe.Track()
    /// Bumped by `nudge`; a supervisor waiting in `pause` returns when it changes.
    private var nudges = 0
    /// Bumped by `policyApplied`: a probe waiting on a policy apply runs then.
    private var policyWakes = 0

    /// How finely the supervisor's waits notice a nudge.
    private static let pauseStep: Duration = .milliseconds(250)
    /// How long a wait with nothing to time out (on a policy apply) lasts before it looks again.
    private static let idleWait: TimeInterval = 3600

    init(machine: Machine, onState: @escaping @Sendable (MachineConnectionState) -> Void) {
        self.machine = machine
        self.endpoint = .machine(machine.id)
        self.onState = onState
    }

    func connect() {
        guard supervisor == nil else { return }
        generation += 1
        let current = generation
        supervisor = Task { await self.supervise(generation: current) }
    }

    /// Stop probing and reporting, so writes already queued can still go out before `disconnect`.
    func stopSupervising() {
        generation += 1
        supervisor?.cancel()
        supervisor = nil
    }

    func disconnect() {
        stopSupervising()
        report(.disconnected)
    }

    /// A wake from sleep, a network path change or the app becoming active (MACH-016): forget
    /// the backoff and probe now.
    func nudge() {
        guard supervisor != nil else { return }
        backoff.recordSuccess()
        nudges += 1
    }

    /// A policy apply reached this machine (a new roster or policy version): a refusal that was
    /// waiting for one (`retry: policy_apply` or none) is probed again.
    func policyApplied() {
        policyWakes += 1
    }

    // MARK: - Private

    /// A supervisor stays in charge only while it is the latest one and not cancelled; an
    /// older one finishing after a quick disconnect/connect must not report over the newer one.
    private func isCurrent(_ generation: Int) -> Bool {
        !Task.isCancelled && generation == self.generation
    }

    /// Each probe's verdict and its next probe come from the shared mesh-errors fixture's tables
    /// (`MeshProbe`): a refusal shows the C43 table's words, offline only when its row says so (or
    /// the machine was never connected), and waits as its retry column says.
    private func supervise(generation: Int) async {
        track = MeshProbe.Track()
        backoff.recordSuccess()
        report(.connecting)
        while isCurrent(generation) {
            let next = record(await probe())
            guard isCurrent(generation) else { return }
            await waitForNextProbe(next, generation: generation)
        }
    }

    private func waitForNextProbe(_ next: MeshProbe.Next, generation: Int) async {
        if let seconds = next.interval {
            await pause(seconds: seconds, generation: generation)
        } else if next.waitsForPolicy {
            // Only a policy apply (a nudge from a wake is not one).
            let start = policyWakes
            while isCurrent(generation), policyWakes == start {
                await pause(seconds: Self.idleWait, generation: generation) { self.policyWakes == start }
            }
        } else {
            await pause(seconds: backoff.recordFailure(at: Date()), generation: generation)
        }
    }

    /// Report a probe's verdict and return when to probe next.
    private func record(_ outcome: MeshProbe.Outcome) -> MeshProbe.Next {
        let verdict = MeshProbe.advance(&track, outcome, computerName: machine.name)
        switch verdict.kind {
        case .connected:
            backoff.recordSuccess()
            if case .answered(let version) = outcome {
                report(.connected(DaemonProtocol.supportsRemote(version) ? .running : .incompatible(version)))
            }
        case .offline:
            report(.offline(verdict.message ?? "", title: verdict.title, code: verdict.code))
        case .keep, .strike:
            // Busy, the hub link down while direct routes work, or a miss short of the limit: the
            // last report stands.
            break
        }
        return verdict.retry
    }

    /// How a probe's exchange ended, before the reply is read.
    private enum Exchange: Sendable {
        case reply(Data)
        /// The virtual socket refused or is missing.
        case noSocket
        /// A failure after connecting, or the deadline.
        case noAnswer
    }

    /// `health` on the virtual socket, read raw for its `machine_id` and an error's `detail`. A
    /// socket that can't be opened asks whether this computer's own daemon is up, so the words
    /// say which side is missing.
    private func probe() async -> MeshProbe.Outcome {
        let client = endpoint.makeClient()
        switch await Self.exchange(client, deadline: 8) {
        case .reply(let line):
            return MeshProbe.outcome(reply: line, memberId: machine.meshMemberId)
        case .noAnswer:
            return .noAnswer
        case .noSocket:
            if case .reply = await Self.exchange(DaemonEndpoint.local.makeClient(), deadline: 3) {
                return .local(localDaemonRunning: true)
            }
            return .local(localDaemonRunning: false)
        }
    }

    /// `health` on `client`: whichever ends first, the reply or the deadline.
    private static func exchange(_ client: DaemonClient, deadline: TimeInterval) async -> Exchange {
        await withTaskGroup(of: Exchange.self) { group in
            group.addTask {
                do {
                    return .reply(try await client.sendRaw(.health))
                } catch DaemonClientError.notRunning {
                    return .noSocket
                } catch {
                    return .noAnswer
                }
            }
            group.addTask {
                try? await Task.sleep(for: .seconds(deadline))
                return .noAnswer
            }
            let first = await group.next() ?? .noAnswer
            group.cancelAll()
            return first
        }
    }

    /// Wait up to `seconds` in short steps, ending early when a nudge arrives, `condition`
    /// turns false or the supervisor is superseded.
    private func pause(seconds: TimeInterval, generation: Int, while condition: () -> Bool = { true }) async {
        let start = nudges
        let deadline = ContinuousClock.now + .seconds(seconds)
        while isCurrent(generation), nudges == start, condition(), ContinuousClock.now < deadline {
            try? await Task.sleep(for: Self.pauseStep)
        }
    }

    private func report(_ state: MachineConnectionState) {
        guard state != lastReported else { return }
        lastReported = state
        onState(state)
    }
}
#endif
