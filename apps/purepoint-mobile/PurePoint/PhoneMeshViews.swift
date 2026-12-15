import SwiftUI

// A mesh computer on the iPhone (C45; MESH-PHONE): the same agent list and terminals as the paired
// bridge's, over this device's `pu-device/1` session, with the session's state, its key mode and
// any newer-policy notice above them.

enum MeshComputerRoute: Hashable { case agent }

/// Covers the app with the chosen mesh computer's screens while one is chosen, once Devices (where
/// it is chosen) has closed: one presentation can't start while another is dismissing.
/// `devicesClosed` counts Devices' completed dismissals.
struct MeshComputerCover: ViewModifier {
    @ObservedObject var mesh: DeviceMesh
    let devicesShown: Bool
    let devicesClosed: Int
    @State private var presented = false

    func body(content: Content) -> some View {
        content
            .fullScreenCover(isPresented: $presented, onDismiss: { mesh.connection.close() }) {
                MeshComputerScreen(mesh: mesh).preferredColorScheme(.dark)
            }
            .onReceive(mesh.connection.$computer) { computer in
                if computer == nil { presented = false } else if !devicesShown { presented = true }
            }
            .onChange(of: devicesClosed) { _, _ in
                if mesh.connection.computer != nil { presented = true }
            }
    }
}

struct MeshComputerScreen: View {
    let mesh: DeviceMesh
    @ObservedObject var control: AgentControlModel
    @StateObject private var actions = WorkspaceActions()
    @State private var path: [MeshComputerRoute] = []

    init(mesh: DeviceMesh) {
        self.mesh = mesh
        control = mesh.agentControl
    }

    var body: some View {
        NavigationStack(path: $path) {
            HomeView(
                model: control, actions: actions,
                pointGuardStatus: "", pointGuardTone: .clear,
                openPointGuard: {}, openAgent: openAgent,
                openConnections: { mesh.connection.close() },
                header: AnyView(MeshSessionHeader(connection: mesh.connection, close: { mesh.connection.close() })))
            .navigationDestination(for: MeshComputerRoute.self) { _ in
                AgentScreen(model: control, actions: actions, open: openAgent)
            }
        }
        .tint(Theme.accentText)
        .onChange(of: path) { previous, next in
            if previous.last == .agent && next.last != .agent && control.selected != nil { control.closeScreen() }
            control.setInventoryVisible(true)
        }
        .onAppear { control.setInventoryVisible(true); control.setInventoryForeground(true) }
        .onDisappear { control.setInventoryVisible(false) }
    }

    private func openAgent(_ machine: AgentMachine, _ agent: ControlledAgent) {
        control.open(machine: machine, agent: agent, context: control.contextToken)
        guard control.selected?.machine == machine.id && control.selected?.agent == agent.id else { return }
        if path.last != .agent { path = [.agent] }
    }
}

/// The session's computer, state, route and key mode, and the policy notice when there is one.
private struct MeshSessionHeader: View {
    @ObservedObject var connection: MeshDeviceConnection
    let close: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 10) {
                Button(action: close) {
                    Image(systemName: "chevron.left").font(.body.weight(.semibold)).frame(width: 32, height: 44)
                }.buttonStyle(.plain).accessibilityLabel("Close mesh computer")
                VStack(alignment: .leading, spacing: 2) {
                    Text(connection.computer?.name ?? "Computer").font(.system(size: 16, weight: .semibold)).lineLimit(1)
                    HStack(spacing: 5) {
                        StatusDot(color: tone, size: 6)
                        Text(statusText).lineLimit(2)
                    }.font(.caption).foregroundStyle(Theme.muted)
                }
                Spacer()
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
                Button("Try again") { connection.retry() }.font(.subheadline.weight(.semibold)).padding(.leading, 42)
            }
            if let notice = connection.policyNotice {
                MeshPolicyNoticeView(notice: notice)
                    .padding(10).background(Theme.surface, in: RoundedRectangle(cornerRadius: 10))
            }
        }.padding(.horizontal, 4).padding(.top, 4)
    }

    private var statusText: String {
        switch connection.status {
        case .idle: "Not connected"
        case .connecting: "Connecting over the mesh…"
        case .connected: connection.route.map { "Connected via \($0)" } ?? "Connected"
        case let .failed(message): message
        }
    }

    private var tone: Color {
        switch connection.status {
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
