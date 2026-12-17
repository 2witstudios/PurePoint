import Combine
import Foundation

// One `pu-device/1` session from an iPhone or iPad to one computer in its mesh (C45; MESH-PHONE,
// MESH-ONE): opening it over the membership's routes, its state for the screens, the newer-policy
// notice, reopening it on its own after it fails or ends, and closing it when the app goes to the
// background. `DeviceMesh` keeps one of these for every computer in the membership. What runs over
// the session is the owner's: the agent model on both, and the iPhone's Point Guard chat, each part
// only where the computer's hello names it. Both compile this.

@MainActor final class MeshDeviceConnection: ObservableObject, Identifiable {
    enum Status: Equatable {
        case idle
        case connecting
        case connected
        case failed(String)
    }

    let membership: MeshMembershipModel
    /// The computer, as the membership names it now (a rename keeps the session).
    @Published private(set) var computer: MeshComputer
    @Published private(set) var status = Status.idle
    /// The computer holds a newer signed policy than this device (deferred nit from #591).
    @Published private(set) var policyNotice: MeshPolicyNotice?
    /// The route the session came over.
    @Published private(set) var route: String?
    /// What the open session's computer serves (`device_hello.features`; `DeviceFeature`).
    @Published private(set) var features: Set<String> = []

    nonisolated var id: String { computerID }
    private nonisolated let computerID: String

    /// A session opened: `host` names it apart from every other (one per computer per mesh).
    var onOpen: (_ channel: MeshDeviceChannel, _ host: String, _ features: Set<String>) -> Void = { _, _, _ in }
    /// The session `host` ended, from either side.
    var onEnd: (_ host: String) -> Void = { _ in }
    /// Opens the session; tests replace it.
    var dial: (MeshComputer) async throws -> MeshDeviceSession
    /// How long to wait before reopening after the `n`th failure in a row (from 1); nil never
    /// reopens on its own. Tests replace it.
    var reconnectDelay: (Int) -> Duration? = { failures in .seconds(min(60, 1 << min(failures, 6))) }

    private var channel: MeshDeviceChannel?
    private var openTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var foreground = true
    private var closed = true
    private var attempt = 0
    private var failures = 0
    private var host: String?

    init(membership: MeshMembershipModel, computer: MeshComputer) {
        self.membership = membership
        self.computer = computer
        computerID = computer.id
        dial = { [membership] in try await membership.open($0) }
    }

    var isOpen: Bool { channel?.isOpen ?? false }

    /// The computer's row in Devices: how its session is doing, or nil before it is tried.
    var statusLine: String? {
        switch status {
        case .idle: nil
        case .connecting: "Connecting…"
        case .connected: "Connected"
        case let .failed(message): message
        }
    }

    /// Opens the session and keeps it open: it reopens on its own after a failure or an end.
    func start() {
        guard closed else { return }
        closed = false
        connect()
    }

    /// Ends the session for good: the computer left the mesh or the mesh was left.
    func close() {
        closed = true
        end(reason: nil)
        status = .idle
    }

    /// Reopens the session now, after it failed or ended, without waiting for the next attempt.
    func retry() {
        guard !closed, channel == nil, openTask == nil else { return }
        failures = 0
        connect()
    }

    /// Like the paired bridge, a session doesn't outlive the app in the background.
    func setForeground(_ active: Bool) {
        guard foreground != active else { return }
        foreground = active
        if active {
            failures = 0
            retry()
        } else {
            end(reason: nil)
        }
    }

    /// The membership renamed the computer: the session stays, under the new name.
    func rename(_ next: MeshComputer) {
        guard next.id == computerID, next != computer else { return }
        computer = next
    }

    /// Names a session apart from every other: one per computer per mesh.
    nonisolated static func host(mesh: String, computer: String) -> String { "mesh:\(mesh)/\(computer)" }

    /// The computer a session's host names, or nil for a host that isn't a mesh session's.
    nonisolated static func computer(ofHost host: String) -> String? {
        guard host.hasPrefix("mesh:"), let slash = host.lastIndex(of: "/") else { return nil }
        let id = host[host.index(after: slash)...]
        return id.isEmpty ? nil : String(id)
    }

    private func connect() {
        reconnectTask?.cancel()
        reconnectTask = nil
        guard foreground, !closed, let mesh = membership.membership else { return }
        attempt += 1
        let token = attempt
        let computer = computer
        status = .connecting
        policyNotice = nil
        openTask = Task { [weak self, dial] in
            do {
                let session = try await dial(computer)
                guard let self, token == attempt, !Task.isCancelled else { session.close(); return }
                openTask = nil
                adopt(session, mesh: mesh, token: token)
            } catch {
                guard let self, token == attempt, !Task.isCancelled else { return }
                openTask = nil
                status = .failed(MeshDeviceChannel.describe(error))
                scheduleReconnect()
            }
        }
    }

    /// Reopens after a failure or an end the device didn't ask for, waiting longer each time.
    private func scheduleReconnect() {
        reconnectTask?.cancel()
        reconnectTask = nil
        guard foreground, !closed else { return }
        failures += 1
        guard let delay = reconnectDelay(failures) else { return }
        reconnectTask = Task { [weak self] in
            try? await Task.sleep(for: delay)
            guard !Task.isCancelled, let self, channel == nil, openTask == nil else { return }
            reconnectTask = nil
            connect()
        }
    }

    private func adopt(_ session: MeshDeviceSession, mesh: MeshMembership, token: Int) {
        let channel = MeshDeviceChannel(session: session, memberID: mesh.memberID)
        channel.onClose = { [weak self] reason in
            guard let self, token == attempt else { return }
            end(reason: reason ?? "The computer closed the session.")
            scheduleReconnect()
        }
        let host = Self.host(mesh: mesh.meshID, computer: computerID)
        self.channel = channel
        self.host = host
        failures = 0
        route = session.route
        policyNotice = session.policyNotice
        let features = Set(session.hello.features)
        self.features = features
        status = .connected
        onOpen(channel, host, features)
        channel.start()
        if let notice = policyNotice, features.contains(DeviceFeature.policy) {
            refreshPolicy(over: channel, notice: notice, token: token)
        }
        if features.contains(DeviceFeature.presence) { learnPresence(over: channel, token: token) }
    }

    /// Fetches the computer's newer policy and holds it when it passes C19 here; a policy that drops
    /// the computer then closes its session through `DeviceMesh`'s membership watch.
    private func refreshPolicy(over channel: MeshDeviceChannel, notice: MeshPolicyNotice, token: Int) {
        Task { [weak self] in
            guard let data = try? await channel.request("policy_get"),
                  let reply = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                  let envelope = reply["envelope"] as? [String: Any],
                  let bytes = try? JSONSerialization.data(withJSONObject: envelope, options: [.sortedKeys]),
                  let self, token == attempt
            else { return }
            guard case let .newer(ours, theirs) = notice else { return }
            if let failure = membership.adoptPolicy(bytes) {
                policyNotice = .refused(ours: ours, theirs: theirs, reason: Self.reason(failure))
            } else {
                policyNotice = nil
            }
        }
    }

    /// Learns the hub's addresses for the mesh's computers, for this and later sessions' direct routes.
    private func learnPresence(over channel: MeshDeviceChannel, token: Int) {
        Task { [weak self] in
            guard let data = try? await channel.request("mesh.presence"),
                  let reply = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                  let members = reply["members"] as? [[String: Any]],
                  let self, token == attempt
            else { return }
            membership.learnPresence(members)
        }
    }

    nonisolated static func reason(_ failure: MeshCertificateFailure) -> String {
        switch failure {
        case let .policy(why): why
        case .wrongMesh: "another mesh's root"
        case .notAMember: "this device isn't in it"
        default: "\(failure)"
        }
    }

    /// Ends the session; `reason` shows when it wasn't asked for.
    private func end(reason: String?) {
        openTask?.cancel()
        openTask = nil
        reconnectTask?.cancel()
        reconnectTask = nil
        attempt += 1
        if let channel {
            self.channel = nil
            channel.close()
        }
        if let host {
            self.host = nil
            onEnd(host)
        }
        route = nil
        features = []
        status = reason.map { .failed($0) } ?? .idle
    }
}
