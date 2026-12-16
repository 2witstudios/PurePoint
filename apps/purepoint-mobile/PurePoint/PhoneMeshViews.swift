import SwiftUI

// The iPhone's mesh (C45, C47): the open computer's session above its Point Guard and agents, and
// Devices' membership, computers and join.

/// The session's computer, state, route and key mode, and the policy notice when there is one.
struct MeshSessionHeader: View {
    @ObservedObject var connection: MeshDeviceConnection
    /// Opens Devices, where a computer is chosen.
    let openDevices: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Button(action: openDevices) {
                    HStack(spacing: 10) {
                        Image(systemName: "desktopcomputer").font(.body).foregroundStyle(Theme.muted).frame(width: 28).accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(connection.computer?.name ?? "No computer open").font(.system(size: 16, weight: .semibold)).lineLimit(1)
                            HStack(spacing: 5) {
                                StatusDot(color: MeshSessionCopy.tone(connection.status), size: 6)
                                Text(MeshSessionCopy.status(connection)).lineLimit(2)
                            }.font(.caption).foregroundStyle(Theme.muted)
                        }
                        Spacer()
                    }.contentShape(Rectangle()).frame(minHeight: 44)
                }.buttonStyle(.plain).accessibilityHint("Open Devices").accessibilityIdentifier("mesh-session-header")
                if let mode = connection.membership.membership?.keyMode {
                    Text("Key \(mode.code)")
                        .font(.system(.caption, design: .monospaced).weight(.bold))
                        .padding(.horizontal, 7).padding(.vertical, 3)
                        .background(Theme.surface, in: RoundedRectangle(cornerRadius: 6))
                        .accessibilityLabel(mode.label)
                        .accessibilityIdentifier("mesh-session-key-mode")
                }
            }
            if case .failed = connection.status {
                Button("Try again") { connection.retry() }.font(.subheadline.weight(.semibold)).padding(.leading, 38)
            }
            if let notice = connection.policyNotice {
                MeshPolicyNoticeView(notice: notice)
                    .padding(10).background(Theme.surface, in: RoundedRectangle(cornerRadius: 10))
            }
        }.padding(.horizontal, 4).padding(.top, 4)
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
    let showJoin: () -> Void

    init(mesh: DeviceMesh, showJoin: @escaping () -> Void) {
        connection = mesh.connection
        membership = mesh.membership
        self.showJoin = showJoin
    }

    var body: some View {
        if let current = membership.membership {
            MeshMembershipSections(model: membership, membership: current, activeComputer: connection.computer?.id,
                                   activeStatus: activeStatus, open: { connection.open($0) })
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
