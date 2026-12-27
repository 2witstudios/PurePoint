import SwiftUI

// The iPhone's mesh (C45, C47): connection problems on Home, and Devices' membership, machines and
// join.

/// The connection on Home, through the notices: why no machine can be reached, with Try again, that
/// this iPhone is in no mesh, and the policy notice when there is one. Nothing while all is well.
struct MeshConnectionNotice: View {
    @ObservedObject var mesh: DeviceMesh

    var body: some View {
        if let problem = MeshSessionCopy.problem(mesh) {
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
            if let machine = agents.machines.first(where: { agents.isConnected(to: $0.id) }) {
                PhoneNeverAskSection(name: machine.name, daemon: { [agents] in agents.daemon(for: machine.id) })
                    .id(machine.id)
            }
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

/// "Never ask me" (HAND-5.11) on the machine this iPhone is connected to. Another one can't be told
/// through it, and a machine that doesn't let this iPhone answer its agents tells it nothing.
private struct PhoneNeverAskSection: View {
    let name: String
    let daemon: () -> DaemonClient?
    /// Nil until the machine told it.
    @State private var isOn: Bool?
    @State private var since: NeverAsk.Since?
    @State private var confirms = false
    @State private var isChanging = false
    @State private var failure: String?
    /// Counts changes, so what was read before one doesn't show after it.
    @State private var changes = 0
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        Section {
            if let isOn {
                Toggle(isOn: Binding(get: { isOn }, set: { on in
                    if on { confirms = true } else { Task { await set(false) } }
                })) {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(NeverAsk.title).foregroundStyle(Theme.ink)
                        Text(NeverAsk.means).font(.footnote).foregroundStyle(Theme.muted)
                    }
                }
                .tint(Theme.accent).disabled(isChanging)
                .accessibilityIdentifier("devices-never-ask")
                if isOn, let since {
                    Text(verbatim: since.says(on: name)).font(.footnote).foregroundStyle(Theme.ink)
                        .accessibilityIdentifier("devices-never-ask-since")
                }
                if let failure { Text(verbatim: "That wasn’t saved. \(failure)").foregroundStyle(Theme.danger).textSelection(.enabled) }
            }
        } header: {
            if isOn != nil { Text("Questions from \(name)") }
        } footer: {
            if isOn != nil { Text(NeverAsk.details(on: name)) }
        }
        .listRowBackground(Theme.surface)
        .task(id: scenePhase) { await follow() }
        .alert("Never be asked on \(name)?", isPresented: $confirms) {
            Button("Cancel", role: .cancel) {}
            Button(NeverAsk.confirm) { Task { await set(true) } }
        } message: {
            Text("\(NeverAsk.means) \(NeverAsk.details(on: name))")
        }
    }

    /// It can be changed elsewhere too, so it is read as long as it is on screen.
    private func follow() async {
        guard scenePhase == .active else { return }
        while !Task.isCancelled {
            let before = changes
            let answer = try? await ask(.computerTrust)
            guard !Task.isCancelled else { return }
            if before == changes {
                // What it no longer says isn't shown.
                if case .computerTrust(let use)? = answer { show(use) } else { isOn = nil }
            }
            try? await Task.sleep(for: .seconds(15))
        }
    }

    private func show(_ use: ComputerUse) {
        isOn = use.neverAsk
        since = use.neverAskSince
    }

    private func set(_ on: Bool) async {
        isChanging = true
        changes += 1
        defer {
            isChanging = false
            changes += 1
        }
        do {
            show(try await NeverAsk.set(on, ask: ask))
            failure = nil
        } catch { failure = error.localizedDescription }
    }

    private func ask(_ request: DaemonRequest) async throws -> DaemonResponse {
        guard let client = daemon() else { throw ComputerIsRelayed() }
        return try await ReplyDeadline.within(8) { try await client.send(request) }
    }
}

/// A join sheet: a scanned invite to confirm, or nil to show the join under way.
struct MeshJoinTarget: Identifiable {
    let id = UUID()
    let invite: MeshInvite?
}
