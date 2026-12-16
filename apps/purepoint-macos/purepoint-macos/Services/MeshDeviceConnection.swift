import Combine
import Foundation

// One `pu-device/1` session at a time from an iPhone or iPad to a computer in its mesh (C45;
// MESH-PHONE): opening it over the membership's routes, its state for the screens, the
// newer-policy notice, and closing it when the app goes to the background or the membership goes.
// What runs over the session is the owner's: the agent model on both, and the iPhone's Point Guard
// chat, each part only where the computer's hello names it. Both compile this.

@MainActor final class MeshDeviceConnection: ObservableObject {
    enum Status: Equatable {
        case idle
        case connecting
        case connected
        case failed(String)
    }

    let membership: MeshMembershipModel
    @Published private(set) var computer: MeshComputer?
    @Published private(set) var status = Status.idle
    /// The computer holds a newer signed policy than this device (deferred nit from #591).
    @Published private(set) var policyNotice: MeshPolicyNotice?
    /// The route the session came over.
    @Published private(set) var route: String?
    /// What the open session's computer serves (`device_hello.features`; `DeviceFeature`).
    @Published private(set) var features: Set<String> = []

    /// A session opened: `host` names it apart from every other (one per computer per mesh).
    var onOpen: (_ channel: MeshDeviceChannel, _ host: String, _ features: Set<String>) -> Void = { _, _, _ in }
    /// The session `host` ended, from either side.
    var onEnd: (_ host: String) -> Void = { _ in }
    /// Opens the session; tests replace it.
    var dial: (MeshComputer) async throws -> MeshDeviceSession

    private var channel: MeshDeviceChannel?
    private var openTask: Task<Void, Never>?
    private var foreground = true
    private var attempt = 0
    private var host: String?
    private var watch: AnyCancellable?

    init(membership: MeshMembershipModel) {
        self.membership = membership
        dial = { [membership] in try await membership.open($0) }
        // Leaving the mesh, or a policy that drops the computer, ends what was open on it.
        watch = membership.$membership.dropFirst().sink { [weak self] next in
            Task { @MainActor [weak self] in self?.membershipChanged(next) }
        }
    }

    var isOpen: Bool { channel?.isOpen ?? false }

    /// Opens a session to `computer`, closing any other first.
    func open(_ computer: MeshComputer) {
        close()
        self.computer = computer
        connect()
    }

    /// Ends the session and forgets the computer.
    func close() {
        end(reason: nil)
        computer = nil
        status = .idle
    }

    /// Reopens the chosen computer's session after it failed or ended.
    func retry() {
        guard computer != nil, channel == nil, openTask == nil else { return }
        connect()
    }

    /// Like the paired bridge, a session doesn't outlive the app in the background.
    func setForeground(_ active: Bool) {
        guard foreground != active else { return }
        foreground = active
        if active { retry() } else { end(reason: nil) }
    }

    private func membershipChanged(_ next: MeshMembership?) {
        guard let computer else { return }
        guard let current = Self.follow(computer, in: next) else { close(); return }
        if current != computer { self.computer = current }
    }

    /// Names a session apart from every other: one per computer per mesh.
    nonisolated static func host(mesh: String, computer: String) -> String { "mesh:\(mesh)/\(computer)" }

    /// The open computer as `next` lists it, or nil when it left the mesh. A computer is its member
    /// ID: a renamed one keeps its session and shows the new name.
    nonisolated static func follow(_ computer: MeshComputer, in next: MeshMembership?) -> MeshComputer? {
        next?.computers.first { $0.id == computer.id }
    }

    private func connect() {
        guard foreground, let computer, let mesh = membership.membership else { return }
        attempt += 1
        let token = attempt
        status = .connecting
        policyNotice = nil
        openTask = Task { [weak self, dial] in
            do {
                let session = try await dial(computer)
                guard let self, token == attempt, !Task.isCancelled else { session.close(); return }
                openTask = nil
                adopt(session, computer: computer, mesh: mesh, token: token)
            } catch {
                guard let self, token == attempt, !Task.isCancelled else { return }
                openTask = nil
                status = .failed(MeshDeviceChannel.describe(error))
            }
        }
    }

    private func adopt(_ session: MeshDeviceSession, computer: MeshComputer, mesh: MeshMembership, token: Int) {
        let channel = MeshDeviceChannel(session: session, memberID: mesh.memberID)
        channel.onClose = { [weak self] reason in
            guard let self, token == attempt else { return }
            end(reason: reason ?? "The computer closed the session.")
        }
        let host = Self.host(mesh: mesh.meshID, computer: computer.id)
        self.channel = channel
        self.host = host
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
    /// the open computer then closes its session through the membership watch.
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

    /// Ends the session, keeping the computer chosen; `reason` shows when it wasn't asked for.
    private func end(reason: String?) {
        openTask?.cancel()
        openTask = nil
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
        if computer != nil { status = reason.map { .failed($0) } ?? .idle }
    }
}
