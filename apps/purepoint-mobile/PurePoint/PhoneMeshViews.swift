import SwiftUI

// The iPhone's mesh (C45, C47): connection problems on Home, and Devices' membership, machines and
// join.

/// The connection on Home, through the notices: why no machine can be reached, with Try again, that
/// this iPhone is in no mesh, and the policy notice when there is one. Nothing while all is well.
struct MeshConnectionNotice: View {
    @ObservedObject var mesh: DeviceMesh

    var body: some View {
        if mesh.membership.membership == nil {
            NoticeBanner(text: "This iPhone isn't in a mesh. Join one in Devices.", systemImage: "wifi.slash")
                .padding(.horizontal, 4).padding(.top, 6)
        } else if let problem = MeshSessionCopy.problem(mesh) {
            NoticeBanner(text: problem, systemImage: "wifi.slash", actionTitle: "Try again") { mesh.retry(byPerson: true) }
                .padding(.horizontal, 4).padding(.top, 6)
                .accessibilityIdentifier("mesh-unreachable")
        }
        if let notice = mesh.connection.policyNotice {
            NoticeBanner(text: notice.message).padding(.horizontal, 4).padding(.top, 6)
                .accessibilityIdentifier("mesh-policy-notice")
        }
    }
}

/// How the mesh reads on the iPhone's screens.
enum MeshSessionCopy {
    /// Why nothing can be reached, once every machine was tried.
    @MainActor static func problem(_ mesh: DeviceMesh) -> String? {
        mesh.failure.map { problem($0, machines: mesh.membership.membership?.computers.map(\.name) ?? []) }
    }

    static func problem(_ failure: String, machines: [String]) -> String {
        // What is wrong with this iPhone is the same whichever machine said it.
        if [MeshSessionEnd.removed, .expired].contains(where: { $0.message == failure }) { return failure }
        if machines.count == 1 { return "Can't reach \(machines[0]). \(failure)" }
        return "Can't reach any of your machines. Check that one of them is on and online. Devices says more about each."
    }

    @MainActor static func status(_ mesh: DeviceMesh) -> String {
        if let problem = problem(mesh) { return problem }
        return switch mesh.connection.status {
        case .idle, .failed: "Not connected"
        case .connecting: "Connecting over the mesh…"
        case .connected: mesh.connection.route.map { "Connected via \($0)" } ?? "Connected"
        }
    }

    @MainActor static func tone(_ mesh: DeviceMesh) -> Color {
        if mesh.failure != nil { return offline }
        return switch mesh.connection.status {
        case .connected: Theme.online
        case .connecting: connecting
        case .idle, .failed: offline
        }
    }

    /// One machine, and why when it is offline. `reason`: what it said when it was tried itself.
    /// Nil when nothing may be known of it: this iPhone was removed.
    static func machine(_ machine: AgentMachine?, connected: Bool, reason: String?) -> (text: String, tone: Color) {
        switch machine.map({ PhoneCheckoutLocation.machine($0, connected: connected).health }) {
        case nil: ("Not connected", offline)
        case .online: ("Online", Theme.online)
        case .connecting: ("Connecting…", connecting)
        case .offline(let why): ("Offline. \(connected ? why : reason ?? why)", offline)
        }
    }

    private static let connecting = Color(hex: 0xFF9F0A)
    private static let offline = Color(uiColor: .tertiaryLabel)
}

/// Devices' mesh part on the iPhone: join from an invite, the wait, the membership and its machines.
struct PhoneMeshSections: View {
    @ObservedObject var mesh: DeviceMesh
    @ObservedObject var membership: MeshMembershipModel
    @ObservedObject var agents: AgentControlModel
    let showJoin: () -> Void

    init(mesh: DeviceMesh, showJoin: @escaping () -> Void) {
        self.mesh = mesh
        membership = mesh.membership
        agents = mesh.agentControl
        self.showJoin = showJoin
    }

    var body: some View {
        if let current = membership.membership {
            MeshMembershipSections(model: membership, membership: current) { computer in
                MeshSessionCopy.machine(
                    agents.machines.first { $0.id == computer.id }, connected: agents.connected, reason: mesh.reasons[computer.id])
            }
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
}

/// A join sheet: a scanned invite to confirm, or nil to show the join under way.
struct MeshJoinTarget: Identifiable {
    let id = UUID()
    let invite: MeshInvite?
}
