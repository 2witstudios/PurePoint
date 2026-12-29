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
    let neverAsk: PhoneNeverAsk
    let whose: WhoseAgentsState?
    let showJoin: () -> Void

    init(mesh: DeviceMesh, neverAsk: PhoneNeverAsk, whose: WhoseAgentsState?, showJoin: @escaping () -> Void) {
        self.mesh = mesh
        membership = mesh.membership
        agents = mesh.agentControl
        self.neverAsk = neverAsk
        self.whose = whose
        self.showJoin = showJoin
    }

    var body: some View {
        if let current = membership.membership {
            MeshMembershipSections(model: membership, membership: current) { computer in
                MeshSessionCopy.machine(
                    agents.machines.first { $0.id == computer.id }, connected: agents.connected, reason: mesh.reasons[computer.id])
            }
            .listRowBackground(Theme.surface)
            PhoneSignsSection(membership: membership, computers: current.computers.filter { computer in
                agents.machines.contains { $0.id == computer.id && PhoneSigns.on($0.folders) }
            })
            if neverAsk.use != nil { PhoneNeverAskSection(model: neverAsk) }
            if let whose, let open = whose.open { PhoneWhoseSection(state: whose, open: open, machine: neverAsk.name) }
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

/// The PCs whose questions this iPhone can sign the answers to.
private struct PhoneSignsSection: View {
    let membership: MeshMembershipModel
    let computers: [MeshComputer]
    @State private var connecting: MeshComputer?

    var body: some View {
        if !computers.isEmpty {
            Section {
                ForEach(computers) { computer in
                    Button { connecting = computer } label: {
                        HStack {
                            Text(verbatim: computer.name).foregroundStyle(Theme.ink)
                            Spacer()
                            Image(systemName: "chevron.right").font(.caption.weight(.semibold)).foregroundStyle(Theme.faint)
                                .accessibilityHidden(true)
                        }
                        .frame(minHeight: 44).contentShape(Rectangle())
                    }
                    .accessibilityIdentifier("devices-signs-\(computer.id)")
                }
            } header: { Text(PhoneSigns.title) } footer: { Text(PhoneSigns.means) }
            .listRowBackground(Theme.surface)
            .sheet(item: $connecting) { PhoneConnectView(computer: $0, membership: membership) }
        }
    }
}

private extension AgentMachine {
    /// Where its projects, its home and its agents are.
    var folders: [String] {
        (registeredProjects ?? []).map(\.id) + [machineHome?.id].compactMap { $0 } + agents.compactMap(\.projectRoot)
    }
}

/// "Never ask me" (HAND-5.11) on the machine this iPhone is connected to. Another one can't be told
/// through it, and a machine that doesn't let this iPhone answer its agents tells it nothing.
/// Devices reads it, not the section that shows it: nothing runs for a section without rows.
@MainActor
@Observable
final class PhoneNeverAsk {
    private(set) var name = ""
    /// Nil until the machine told it.
    private(set) var use: ComputerUse?
    private(set) var isChanging = false
    private(set) var failure: String?
    /// Counts changes, so what was read before one doesn't show after it.
    @ObservationIgnored private var changes = 0
    @ObservationIgnored private var machine: String?
    @ObservationIgnored private var daemon: () -> DaemonClient? = { nil }

    /// It can be changed elsewhere too, so it is read as long as this runs.
    func follow(_ machine: AgentMachine?, daemon: @escaping () -> DaemonClient?) async {
        if self.machine != machine?.id {
            self.machine = machine?.id
            use = nil
            failure = nil
        }
        self.daemon = daemon
        guard let machine else { return }
        name = machine.name
        while !Task.isCancelled {
            let before = changes
            let answer = try? await ask(.computerTrust)
            guard !Task.isCancelled else { return }
            if before == changes {
                // What it no longer says isn't shown.
                if case .computerTrust(let use)? = answer { self.use = use } else { use = nil }
            }
            try? await Task.sleep(for: .seconds(15))
        }
    }

    func set(_ on: Bool) async {
        let machine = machine
        isChanging = true
        changes += 1
        defer {
            isChanging = false
            changes += 1
        }
        do {
            let answer = try await NeverAsk.set(on, ask: ask)
            guard machine == self.machine else { return }
            use = answer
            failure = nil
        } catch {
            if machine == self.machine { failure = error.localizedDescription }
        }
    }

    private func ask(_ request: DaemonRequest) async throws -> DaemonResponse {
        guard let client = daemon() else { throw ComputerIsRelayed() }
        return try await ReplyDeadline.within(8) { try await client.send(request) }
    }
}

private struct PhoneNeverAskSection: View {
    let model: PhoneNeverAsk
    @State private var confirms = false

    var body: some View {
        let isOn = model.use?.neverAsk ?? false
        let confirmFirst = model.use?.confirmFirst
        Section {
            Toggle(isOn: Binding(get: { isOn }, set: { on in
                if on { confirms = true } else { Task { await model.set(false) } }
            })) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(NeverAsk.title).foregroundStyle(Theme.ink)
                    Text(NeverAsk.means).font(.footnote).foregroundStyle(Theme.muted)
                }
            }
            // Off is always there.
            .tint(Theme.accent).disabled(model.isChanging || (confirmFirst != nil && !isOn))
            .accessibilityIdentifier("devices-never-ask")
            if let confirmFirst {
                Text(verbatim: confirmFirst).font(.footnote).foregroundStyle(Theme.ink).textSelection(.enabled)
                    .accessibilityIdentifier("devices-never-ask-confirm-first")
            }
            if isOn, let since = model.use?.neverAskSince {
                Text(verbatim: since.says(on: model.name)).font(.footnote).foregroundStyle(Theme.ink)
                    .accessibilityIdentifier("devices-never-ask-since")
            }
            if let failure = model.failure {
                Text(verbatim: "That wasn’t saved. \(failure)").foregroundStyle(Theme.danger).textSelection(.enabled)
            }
        } header: {
            Text("Questions from \(model.name)")
        } footer: {
            Text(NeverAsk.details(on: model.name))
        }
        .listRowBackground(Theme.surface)
        .alert("Never be asked on \(model.name)?", isPresented: $confirms) {
            Button("Cancel", role: .cancel) {}
            Button(NeverAsk.confirm) { Task { await model.set(true) } }
        } message: {
            Text("\(NeverAsk.means) \(NeverAsk.details(on: model.name))")
        }
    }
}

/// "Which of these are yours?" (HAND-5.15), about the machine this iPhone is connected to. A machine
/// without the app has no other place to say it.
private struct PhoneWhoseSection: View {
    let state: WhoseAgentsState
    let open: WhoseAgents
    let machine: String

    var body: some View {
        Section {
            if let first = open.confirmFirst {
                Text(verbatim: first).font(.footnote).foregroundStyle(Theme.ink).textSelection(.enabled)
                    .accessibilityIdentifier("devices-whose-confirm-first")
            }
            if !open.agents.isEmpty { asked }
            if let said = open.notMine, !said.isEmpty {
                DisclosureGroup("\(machine): \(WhoseWords.not) (\(said.count))") {
                    ForEach(said) { agent in
                        VStack(alignment: .leading, spacing: 6) {
                            name(agent)
                            Button(WhoseWords.back) { Task { await state.takeBack(agent) } }
                                .disabled(isOff).accessibilityIdentifier("devices-whose-back-\(agent.id)")
                        }
                    }
                }
                .font(.footnote).foregroundStyle(Theme.ink).tint(Theme.accent)
                .accessibilityIdentifier("devices-whose-not-mine")
            }
            if let failure = state.failure {
                Text(verbatim: failure).foregroundStyle(Theme.danger).textSelection(.enabled)
            }
        } header: {
            Text(WhoseWords.title)
        } footer: {
            if !open.agents.isEmpty { Text(WhoseWords.careful) }
        }
        .listRowBackground(Theme.surface)
    }

    private var isOff: Bool { state.isSaving || open.confirmFirst != nil }

    @ViewBuilder private var asked: some View {
        Text(verbatim: "\(machine): \(open.why) \(WhoseWords.means)").font(.footnote).foregroundStyle(Theme.muted)
        ForEach(open.agents) { agent in
            Toggle(isOn: Binding(
                get: { state.chosen.contains(agent.id) },
                set: { if $0 { state.chosen.insert(agent.id) } else { state.chosen.remove(agent.id) } })
            ) { name(agent) }
            .tint(Theme.accent).disabled(isOff)
            .accessibilityIdentifier("devices-whose-\(agent.id)")
        }
        Button(open.answer(open.agents.count { state.chosen.contains($0.id) })) { Task { await state.answer() } }
            .disabled(isOff).accessibilityIdentifier("devices-whose-answer")
    }

    private func name(_ agent: WhoseAgent) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: Roles.plainText(agent.name)).foregroundStyle(Theme.ink)
            Text(verbatim: agent.about).font(.footnote).foregroundStyle(Theme.muted)
        }
    }
}

/// A join sheet: a scanned invite to confirm, or nil to show the join under way.
struct MeshJoinTarget: Identifiable {
    let id = UUID()
    let invite: MeshInvite?
}
