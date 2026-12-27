#if os(iOS)
import Foundation

/// A machine's row on the iPad: `health` over the mesh session is its state, with the Mac's
/// verdicts and pacing (`MeshProbe`, C41). It opens no session: `TabletMesh` does, and this probes
/// again whenever that changes.
actor MeshMachineConnection {
    private let machine: Machine
    private let sessions: MeshMachineSessions
    private let onState: @Sendable (MachineConnectionState) -> Void
    private let probeTimeout: TimeInterval
    private var supervisor: Task<Void, Never>?
    private var generation = 0
    private var observer: UUID?
    private var lastReported = MachineConnectionState.disconnected
    private var track = MeshProbe.Track()
    private var backoff = ReconnectBackoff()
    private var sleeper: Task<Void, Never>?
    /// Something changed since the loop last looked.
    private var woken = false

    /// A refusal is asked about again this often: an iPad isn't told when the policy changes.
    static let refusedInterval: TimeInterval = 30
    /// Seconds a probe has to answer.
    static let probeTimeout: TimeInterval = 8
    static let noSession = "No mesh connection"

    init(
        machine: Machine, sessions: MeshMachineSessions = .shared,
        probeTimeout: TimeInterval = MeshMachineConnection.probeTimeout,
        onState: @escaping @Sendable (MachineConnectionState) -> Void
    ) {
        self.machine = machine
        self.sessions = sessions
        self.probeTimeout = probeTimeout
        self.onState = onState
    }

    func connect() {
        guard supervisor == nil else { return wake() }
        generation += 1
        let current = generation
        observer = sessions.observe { [weak self] in Task { await self?.wake() } }
        supervisor = Task { await self.supervise(generation: current) }
    }

    func stopSupervising() {
        generation += 1
        supervisor?.cancel()
        supervisor = nil
        if let observer { sessions.remove(observer) }
        observer = nil
    }

    func disconnect() {
        stopSupervising()
        report(.disconnected)
    }

    func nudge() { wake() }

    // MARK: - Private

    private func wake() {
        guard supervisor != nil else { return }
        backoff.recordSuccess()
        woken = true
        sleeper?.cancel()
    }

    private func isCurrent(_ generation: Int) -> Bool {
        !Task.isCancelled && generation == self.generation
    }

    private func supervise(generation: Int) async {
        track = MeshProbe.Track()
        while isCurrent(generation) {
            woken = false
            let wait = await check(generation: generation)
            guard isCurrent(generation) else { return }
            await pause(wait)
        }
    }

    /// Reports the machine's state and says how long until the next look; nil waits for a change.
    private func check(generation: Int) async -> TimeInterval? {
        let state = sessions.state
        switch state {
        // The demo needs no network.
        case .none, .demo: break
        case .connecting, .open, .failed:
            if !NetworkPathStatus.shared.isSatisfied {
                report(.waitingForNetwork)
                return 1
            }
        }
        switch state {
        case .none, .connecting:
            track = MeshProbe.Track()
            report(.connecting)
            return nil
        case .failed(let reason):
            track = MeshProbe.Track()
            report(.offline(reason, title: Self.noSession))
            return nil
        case .open, .demo:
            let outcome = await probe()
            guard isCurrent(generation) else { return nil }
            // A session that ended under the probe says nothing about the machine.
            guard sessions.state.isOpen else { return 0 }
            return record(outcome)
        }
    }

    private func record(_ outcome: MeshProbe.Outcome) -> TimeInterval {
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
            break
        }
        if let interval = verdict.retry.interval { return interval }
        return verdict.retry.waitsForPolicy ? Self.refusedInterval : backoff.recordFailure(at: Date())
    }

    private func probe() async -> MeshProbe.Outcome {
        let member = machine.meshMemberId
        let client = DaemonClient(
            socketPath: "mesh:\(member)", over: MeshMachineTransport(machineId: machine.id, sessions: sessions))
        guard let line = try? await ReplyDeadline.within(probeTimeout, { try await client.sendRaw(.health) }) else {
            return .noAnswer
        }
        return MeshProbe.outcome(reply: line, memberId: member)
    }

    private func pause(_ seconds: TimeInterval?) async {
        guard !woken else { return }
        let sleeper = Task<Void, Never> { try? await Task.sleep(for: .seconds(seconds ?? 3600)) }
        self.sleeper = sleeper
        await withTaskCancellationHandler { await sleeper.value } onCancel: { sleeper.cancel() }
        self.sleeper = nil
    }

    private func report(_ state: MachineConnectionState) {
        guard state != lastReported else { return }
        lastReported = state
        onState(state)
    }
}
#endif
