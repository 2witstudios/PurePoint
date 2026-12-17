import SwiftUI

// The iPhone's mesh (C45, C47): connection problems on Home, and Devices' membership, computers
// and join.

/// A connection problem on Home, through the notices: why the session failed, with Try again,
/// and the policy notice when there is one. Nothing while the session is fine.
struct MeshConnectionNotice: View {
    @ObservedObject var connection: MeshDeviceConnection

    var body: some View {
        if case let .failed(message) = connection.status {
            NoticeBanner(text: message, systemImage: "wifi.slash", actionTitle: "Try again") { connection.retry() }
                .padding(.horizontal, 4).padding(.top, 6)
        }
        if let notice = connection.policyNotice {
            NoticeBanner(text: notice.message).padding(.horizontal, 4).padding(.top, 6)
                .accessibilityIdentifier("mesh-policy-notice")
        }
    }
}

/// How the device session reads on the iPhone's screens.
enum MeshSessionCopy {
    @MainActor static func status(_ connection: MeshDeviceConnection) -> String {
        switch connection.status {
        case .idle: connection.computer == nil ? "Open a computer in Devices" : "Not connected"
        case .connecting: "Connecting over the mesh…"
        case .connected: connection.route.map { "Connected via \($0)" } ?? "Connected"
        case let .failed(message): message
        }
    }

    static func tone(_ status: MeshDeviceConnection.Status) -> Color {
        switch status {
        case .connected: Theme.online
        case .connecting: Color(hex: 0xFF9F0A)
        case .idle, .failed: Color(uiColor: .tertiaryLabel)
        }
    }
}

/// Devices' mesh part on the iPhone: join from an invite, the wait, the membership and its computers.
struct PhoneMeshSections: View {
    @ObservedObject var connection: MeshDeviceConnection
    @ObservedObject var membership: MeshMembershipModel
    @ObservedObject var agents: AgentControlModel
    let showJoin: () -> Void
    /// Opens the launch sheet in a computer's Home (MESH-ONE).
    let openHome: (AgentMachine) -> Void

    init(mesh: DeviceMesh, showJoin: @escaping () -> Void, openHome: @escaping (AgentMachine) -> Void = { _ in }) {
        connection = mesh.connection
        membership = mesh.membership
        agents = mesh.agentControl
        self.showJoin = showJoin
        self.openHome = openHome
    }

    var body: some View {
        if let current = membership.membership {
            MeshMembershipSections(model: membership, membership: current, activeComputer: connection.computer?.id,
                                   activeStatus: activeStatus, open: { connection.open($0) },
                                   home: { computer in homeMachine(computer).map { machine in { openHome(machine) } } })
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

    /// The open computer's machine with a Home it can launch in: Home needs the session.
    private func homeMachine(_ computer: MeshComputer) -> AgentMachine? {
        guard computer.id == connection.computer?.id, agents.connected, agents.canManage else { return nil }
        let homes = agents.machines.filter { $0.online && $0.machineHome?.available == true }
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

    private var activeStatus: String? {
        switch connection.status {
        case .idle: nil
        case .connecting: "Connecting…"
        case .connected: "Connected"
        case let .failed(message): message
        }
    }
}

/// A join sheet: a scanned invite to confirm, or nil to show the join under way.
struct MeshJoinTarget: Identifiable {
    let id = UUID()
    let invite: MeshInvite?
}

/// The device session drives the Point Guard chat beside the agent model (C47).
extension ChatModel: DeviceSessionClient {
    func sessionOpened(_ link: DeviceSessionLink) {
        open(host: link.host, clientId: link.memberID, pointGuard: link.features.contains(DeviceFeature.pointGuard), request: link.request)
    }
    func sessionEnded(host: String) { end(host: host) }
    func sessionEvent(_ bytes: Data) { receive(event: bytes) }

    /// The connection's state as the chat shows it.
    func show(_ status: MeshDeviceConnection.Status, computer: MeshComputer?) {
        switch status {
        case .idle: show(.none, computer: computer?.name)
        case .connecting: show(.connecting, computer: computer?.name)
        case .connected: show(.open, computer: computer?.name)
        case let .failed(message): show(.failed(message), computer: computer?.name)
        }
    }
}
