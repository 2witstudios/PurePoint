import SwiftUI

// The iPhone's mesh (C45, C47; MESH-ONE): connection problems on Home, and Devices' membership,
// computers and join.

/// A connection problem on Home, through the notices: why no computer could be reached, with Try
/// again, and each newer-policy notice. A computer that is down while others answer shows only as
/// its greyed rows. Nothing while the sessions are fine.
struct MeshConnectionNotice: View {
    @ObservedObject var mesh: DeviceMesh

    var body: some View {
        if !mesh.connections.isEmpty, !mesh.connections.contains(where: { $0.status == .connected || $0.status == .connecting }),
           let failed = mesh.connections.first(where: { if case .failed = $0.status { true } else { false } }),
           case let .failed(message) = failed.status {
            NoticeBanner(text: message, systemImage: "wifi.slash", actionTitle: "Try again") {
                for connection in mesh.connections { connection.retry() }
            }
            .padding(.horizontal, 4).padding(.top, 6)
        }
        ForEach(policyNotices, id: \.message) { notice in
            NoticeBanner(text: notice.message).padding(.horizontal, 4).padding(.top, 6)
                .accessibilityIdentifier("mesh-policy-notice")
        }
    }

    private var policyNotices: [MeshPolicyNotice] {
        var seen = Set<String>()
        return mesh.connections.compactMap(\.policyNotice).filter { seen.insert($0.message).inserted }
    }
}

/// The Point Guard session's state as the chat shows it: its computer's, or before one opens, the
/// furthest any computer got.
struct MeshSessionState: Equatable {
    let status: MeshDeviceConnection.Status
    let computer: MeshComputer?

    @MainActor init(_ mesh: DeviceMesh) {
        let connections = mesh.connections
        let chosen = mesh.session.flatMap { mesh.connection(for: $0.host) }
            ?? connections.first { $0.status == .connecting }
            ?? connections.first { if case .failed = $0.status { true } else { false } }
        status = chosen?.status ?? .idle
        computer = chosen?.computer
    }
}

/// Devices' mesh part on the iPhone: join from an invite, the wait, the membership and how each of
/// its computers is connected.
struct PhoneMeshSections: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var membership: MeshMembershipModel
    let showJoin: () -> Void
    /// Opens the launch sheet in a computer's Home (MESH-ONE).
    let openHome: (AgentMachine) -> Void

    init(mesh: DeviceMesh, showJoin: @escaping () -> Void, openHome: @escaping (AgentMachine) -> Void = { _ in }) {
        self.mesh = mesh
        membership = mesh.membership
        self.showJoin = showJoin
        self.openHome = openHome
    }

    var body: some View {
        if let current = membership.membership {
            MeshMembershipSections(model: membership, membership: current,
                                   status: { mesh.connection(for: MeshDeviceConnection.host(mesh: current.meshID, computer: $0.id))?.statusLine },
                                   home: { computer in homeMachine(computer, mesh: current).map { machine in { openHome(machine) } } })
                .listRowBackground(Theme.surface)
        } else if membership.isJoining || membership.phase != .idle {
            Section {
                Button(action: showJoin) {
                    HStack {
                        Label(joinTitle, systemImage: "person.badge.clock").foregroundStyle(Theme.ink)
                        Spacer()
                        Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(Theme.faint)
                    }
                }.accessibilityIdentifier("mesh-join-status")
            } header: { Text("Mesh") }.listRowBackground(Theme.surface)
        }
        if let error = membership.error {
            Section { Text(error).foregroundStyle(Theme.danger).textSelection(.enabled) }.listRowBackground(Theme.surface)
        }
    }

    /// The computer's machine with a Home it can launch in: Home needs its session.
    private func homeMachine(_ computer: MeshComputer, mesh current: MeshMembership) -> AgentMachine? {
        let host = MeshDeviceConnection.host(mesh: current.meshID, computer: computer.id)
        guard let agents = mesh.model(for: host), agents.connected, agents.canManage else { return nil }
        let homes = agents.machines.filter { $0.online && $0.machineHome?.available == true }.map { $0.on(host) }
        return homes.first { $0.name == computer.name } ?? (homes.count == 1 ? homes.first : nil)
    }

    private var joinTitle: String {
        switch membership.phase {
        case .pending, .waiting: "Waiting for approval"
        case .dialing: "Joining a mesh…"
        case .approved: "Joined"
        case .ended: "Join ended"
        case .idle: "Joining a mesh"
        }
    }
}

/// A join sheet: a scanned invite to confirm, or nil to show the join under way.
struct MeshJoinTarget: Identifiable {
    let id = UUID()
    let invite: MeshInvite?
}

/// The Point Guard session drives the chat beside the agent models (C47).
extension ChatModel: DeviceSessionClient {
    func sessionOpened(_ link: DeviceSessionLink) {
        open(host: link.host, clientId: link.memberID, pointGuard: link.features.contains(DeviceFeature.pointGuard), request: link.request)
    }
    func sessionEnded(host: String) { end(host: host) }
    func sessionEvent(_ bytes: Data) { receive(event: bytes) }

    /// The Point Guard session's state as the chat shows it.
    func show(_ status: MeshDeviceConnection.Status, computer: MeshComputer?) {
        switch status {
        case .idle: show(.none, computer: computer?.name)
        case .connecting: show(.connecting, computer: computer?.name)
        case .connected: show(.open, computer: computer?.name)
        case let .failed(message): show(.failed(message), computer: computer?.name)
        }
    }
}
