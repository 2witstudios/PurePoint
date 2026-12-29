#if os(iOS)
import AVFoundation
import SwiftUI
import UIKit
import VisionKit

/// Settings › Machines & devices on the iPad (V5): the machines of its mesh, and this iPad. Admins add
/// and change machines and devices on a Mac or PC; the iPad joins with the code one of them shows.
struct MachinesView: View {
    @Environment(AppState.self) private var appState

    var body: some View {
        MachinesPageView(mesh: appState.deviceMesh)
    }
}

/// Asks a machine that has no projects for its home folder, as the iPhone does. One that this iPad may
/// not use the home of says nothing.
private struct HomeFolderReader: ViewModifier {
    let machine: MachineState?
    @Binding var folder: String?

    /// The machine to ask; nil while none has to be.
    private var asks: String? {
        guard let machine, machine.state.isDaemonRunning, machine.hasLoadedProjects, machine.projects.isEmpty else { return nil }
        return machine.machine.meshMemberId
    }

    func body(content: Content) -> some View {
        content.task(id: asks) {
            folder = nil
            guard asks != nil, let client = machine?.endpoint.makeClient() else { return }
            let found = try? await ReplyDeadline.within(8) { try await client.machineHome().scope }
            if !Task.isCancelled { folder = found }
        }
    }
}

private struct MachinesPageView: View {
    @ObservedObject var mesh: TabletMesh
    @ObservedObject var membership: MeshMembershipModel
    @Environment(AppState.self) private var appState
    /// The selected machine's member ID, or this iPad's.
    @State private var selected: String?
    @State private var showingLog: MachineState?
    @State private var showJoin = false
    /// The question before a machine updates, and the machine it asks about.
    @State private var updating: (machine: MachineItem, message: String)?
    /// The machine being asked what runs there, for that question.
    @State private var asking: String?
    /// What the selected machine says of the apps there; nil where it doesn't tell this iPad.
    @State private var computerUse: ComputerUse?
    @State private var whoseAgents: WhoseAgentsState?
    /// Of a machine without projects: tells whether it is a Windows PC.
    @State private var homeFolder: String?
    /// The PC that this iPad is being connected to, to sign answers.
    @State private var connecting: MeshComputer?

    init(mesh: TabletMesh) {
        self.mesh = mesh
        membership = mesh.membership
    }

    var body: some View {
        let machines = appState.machineItems()
        VStack(spacing: 0) {
            SettingsPageHeader(
                title: SettingsSection.devices.title,
                subtitle: membership.membership == nil ? nil : MachinesPage.count(machines: machines.count, devices: 1))
            if let current = membership.membership {
                if let error = membership.error {
                    SettingsNotice(title: "Something went wrong", text: error).modifier(OverPanes())
                }
                MachinesSplit {
                    list(machines, current)
                } detail: {
                    if let machine = machines.first(where: { $0.id == selection(machines, current) }) {
                        machineDetail(machine)
                    } else {
                        TabletDetail(mesh: mesh, membership: membership, current: current)
                    }
                }
            } else {
                ScrollView {
                    MeshInviteEntry(membership: membership) { showJoin = true }
                        .padding(28)
                        .frame(maxWidth: .infinity)
                }
            }
        }
        .sheet(isPresented: $showJoin) {
            NavigationStack { MeshJoinView(model: membership, invite: nil, done: { showJoin = false }) }
        }
        .sheet(item: $connecting) { PhoneConnectView(computer: $0, membership: membership) }
        .sheet(item: $showingLog) { machine in
            MachineConnectionLogView(machine: machine) { showingLog = nil }
        }
        .confirmationDialog(
            MeshGrants.Text.named(MeshGrants.Text.updateTitle, updating?.machine.name ?? ""),
            isPresented: Binding(get: { updating != nil }, set: { if !$0 { updating = nil } }), titleVisibility: .visible,
            presenting: updating
        ) { update in
            Button(MeshGrants.Text.updateConfirm) {
                let member = update.machine.id, version = update.machine.row?.daemonVersion
                Task { await appState.machineUpdates.start(member, version: version) }
            }
            .accessibilityIdentifier("machines-update-confirm")
        } message: { update in
            Text(update.message)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("machines-page")
    }

    /// Asks before `item` updates, saying what runs there.
    private func confirmUpdate(_ item: MachineItem) {
        guard asking == nil else { return }
        asking = item.id
        Task {
            let message = await appState.machineUpdateQuestion(item.machine, name: item.name)
            asking = nil
            // Another one was opened meanwhile.
            guard selected == nil || selected == item.id else { return }
            updating = (item, message)
        }
    }

    /// What is selected, while it is still listed; else the first machine, or this iPad.
    private func selection(_ machines: [MachineItem], _ current: MeshMembership) -> String {
        if let selected, selected == current.memberID || machines.contains(where: { $0.id == selected }) { return selected }
        return machines.first?.id ?? current.memberID
    }

    @ViewBuilder
    private func list(_ machines: [MachineItem], _ current: MeshMembership) -> some View {
        let selection = selection(machines, current)
        MachinesGroupHeader(title: "Machines", count: machines.count)
        if machines.isEmpty {
            Text("No machines yet.").font(.system(size: 11)).foregroundStyle(.secondary).padding(.horizontal, 20)
        }
        ForEach(machines) { item in
            MachinesListRow(
                name: item.name, line: item.line, symbol: "desktopcomputer", color: appState.machineColor(item.name),
                tone: item.status.tone, isAdmin: appState.meshRoster.adminEntry(item.id) != nil,
                selected: item.id == selection
            ) { selected = item.id }
                .accessibilityIdentifier("machines-row-\(item.id)")
        }
        MachinesGroupHeader(title: "Phones & tablets", count: 1)
        MachinesListRow(
            name: UIDevice.current.name, line: MachinesPage.thisMachine, symbol: "ipad",
            color: Color(nsColor: Theme.brandAccent), tone: mesh.connection.isOpen ? .ok : .off, isYou: true,
            selected: current.memberID == selection
        ) { selected = current.memberID }
            .accessibilityIdentifier("machines-row-this")
    }

    @ViewBuilder
    private func machineDetail(_ item: MachineItem) -> some View {
        // Granted to this iPad by name; no access level includes it (C11).
        let mayUpdate = item.machine?.meshGrants?.allowsOnComputer("daemon_update")
        let canUpdate = mayUpdate == true
        MachineDetailHeader(
            name: item.name, symbol: "desktopcomputer", color: appState.machineColor(item.name), status: item.status,
            subtitle: mesh.connection.computer?.id == item.id ? mesh.statusText : ""
        ) {
            if let machine = item.machine {
                if machine.state == .disconnected {
                    Button("Connect") { machine.connect() }
                } else if machine.state.offlineStatus != nil {
                    Button("Try again") {
                        machine.connect()
                        // Its machine may be off the hub: this goes to it directly.
                        mesh.reach(item.id)
                        mesh.retry(byPerson: true)
                    }
                    .accessibilityIdentifier("mesh-retry")
                }
                MachineMenu {
                    if canUpdate, machine.state.isDaemonRunning,
                        appState.machineUpdates.shown(item.id, name: item.name)?.running != true
                    {
                        Button(MeshGrants.Text.update) { confirmUpdate(item) }.disabled(asking != nil)
                            .accessibilityIdentifier("machines-update")
                        Divider()
                    }
                    MachineConnectionMenuItems(machine: machine) { showingLog = machine }
                }
            }
        }
        MachineUpdateCard(item: item, canUpdate: canUpdate) { confirmUpdate(item) }
        MachineConnectionCard(item: item, mayUpdate: mayUpdate)
            .modifier(MachineComputerUseReader(machine: item.machine, current: $computerUse))
            .modifier(WhoseAgentsReader(machine: item.machine, state: $whoseAgents))
            .modifier(HomeFolderReader(machine: item.machine, folder: $homeFolder))
        if let whoseAgents { WhoseAgentsCard(state: whoseAgents) }
        if let grants = item.machine?.meshGrants {
            SettingsCard(title: "What this iPad can do there") {
                SettingsCardSection {
                    CapabilityList(ops: Set(grants.ops.map(\.op)))
                    Text("An admin chooses this in Settings › Machines & devices on their machine.")
                        .font(.system(size: 11)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        if let computerUse, let machine = item.machine {
            MachineComputerUse(current: computerUse, name: item.name) { on in
                let use = try await NeverAsk.set(on) { request in
                    // Only to the machine itself: another one can't say this for the person.
                    guard MeshMachineSessions.shared.isOpen(to: machine.machine.meshMemberId) else { throw ComputerIsRelayed() }
                    return try await ReplyDeadline.within(8) { try await machine.endpoint.makeClient().send(request) }
                }
                // Another one was opened meanwhile.
                guard let current = membership.membership, selection(appState.machineItems(), current) == item.id else { return }
                self.computerUse = use
            }
            .id(item.id)
        }
        if let machine = item.machine, PhoneSigns.on(machine.projects.map(\.projectRoot) + [homeFolder].compactMap { $0 }),
            let computer = membership.membership?.computers.first(where: { $0.id == item.id })
        {
            SettingsCard(title: PhoneSigns.title) {
                SettingsCardSection {
                    Text(PhoneSigns.means)
                        .font(.system(size: 11)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    Button("Connect…") { connecting = computer }.accessibilityIdentifier("machines-signs")
                }
            }
        }
        SettingsCard(title: "About") {
            let roster = appState.meshRoster
            SettingsCardRow(name: MachinesPage.Words.role, value: roster.roleLine(item.id), detail: roster.makeAdminElsewhere(item.id))
                .accessibilityIdentifier("machines-role")
            SettingsCardRow(name: MachinesPage.Words.memberID, value: item.id, monospaced: true) { SettingsCopyButton(text: item.id) }
        }
    }
}

/// This iPad: its connection to the mesh, what an admin compares, and leaving.
private struct TabletDetail: View {
    @ObservedObject var mesh: TabletMesh
    @ObservedObject var membership: MeshMembershipModel
    let current: MeshMembership
    @State private var confirmLeave = false

    var body: some View {
        MachineDetailHeader(
            name: UIDevice.current.name, symbol: "ipad", color: Color(nsColor: Theme.brandAccent),
            status: MachinesPage.Status(label: MachinesPage.thisMachine, tone: .ok),
            subtitle: "PurePoint \(Bundle.main.appVersion)"
        ) {
            if case .failed = mesh.connection.status {
                Button("Try again") { mesh.retry(byPerson: true) }.accessibilityIdentifier("mesh-retry")
            }
        }
        if let notice = mesh.connection.policyNotice {
            SettingsNotice(title: "This iPad's copy of the mesh policy is old", text: notice.message, tone: .warn)
        }
        SettingsCard(title: "Connection") {
            SettingsCardRow(name: "Status", value: mesh.statusText)
        }
        SettingsCard(title: "Your mesh") {
            if let name = current.meshName { SettingsCardRow(name: "Name", value: name) }
            SettingsCardRow(name: "Leave mesh", value: "This iPad stops reaching your machines.") {
                Button("Leave…") { confirmLeave = true }
                    .buttonStyle(SettingsButtonStyle(kind: .destructive))
                    .accessibilityIdentifier("machines-leave")
            }
        }
        .confirmationDialog(
            MachinesPage.Words.text(MachinesPage.Words.leaveTitle), isPresented: $confirmLeave, titleVisibility: .visible
        ) {
            Button(MachinesPage.Words.leaveConfirm, role: .destructive) { membership.leave() }
        } message: {
            Text("Your machines and their agents stay as they are. Coming back takes a new code.")
        }
        SettingsCard(title: "About") {
            SettingsCardRow(name: "Fingerprint", value: current.fingerprint, monospaced: true)
            SettingsCardRow(name: MachinesPage.Words.memberID, value: current.memberID, monospaced: true) {
                SettingsCopyButton(text: current.memberID)
            }
            SettingsCardRow(name: "Mesh policy", value: current.policy.description)
        }
    }
}

/// Outside a mesh: how the iPad joins one, by scanning or pasting a machine's code.
private struct MeshInviteEntry: View {
    @ObservedObject var membership: MeshMembershipModel
    /// Shows a join already under way.
    let showWaiting: () -> Void
    @State private var showScanner = false
    @State private var requestingCamera = false
    @State private var joining: MeshInvite?
    @State private var showJoin = false
    /// An invite the scanner read; its join sheet opens once the scanner's sheet has closed.
    @State private var afterScanner: MeshInvite?
    @State private var error: String?

    var body: some View {
        VStack(spacing: 14) {
            Image(systemName: "ipad").font(.system(size: 34)).foregroundStyle(Color(nsColor: Theme.brandAccent))
                .accessibilityHidden(true)
            if membership.isJoining || membership.phase != .idle {
                Text(membership.isJoining ? "Waiting to join" : "Join ended").font(.system(size: 17, weight: .semibold))
                Button("Show…", action: showWaiting).buttonStyle(SettingsButtonStyle(kind: .primary))
                    .accessibilityIdentifier("mesh-join-status")
            } else {
                Text("Watch and steer your agents from this iPad").font(.system(size: 17, weight: .semibold))
                    .accessibilityAddTraits(.isHeader)
                Text("On your Mac or PC, open Settings › Machines & devices and choose Add a phone or tablet. Then scan the code it shows. You approve this iPad there.")
                    .font(.system(size: 12.5)).foregroundStyle(.secondary)
                HStack(spacing: 8) {
                    Button("Paste a code") { paste() }.buttonStyle(SettingsButtonStyle())
                    Button("Scan the code") { Task { await openScanner() } }
                        .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(requestingCamera)
                        .accessibilityIdentifier("mesh-scan")
                }
            }
            if let error = error ?? membership.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
        }
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: 440)
        .padding(.top, 48)
        .sheet(isPresented: $showScanner, onDismiss: {
            // One sheet can't present while another is dismissing; present the join after.
            if let invite = afterScanner { afterScanner = nil; accept(invite) }
        }) {
            DeviceQRScanner(title: "Scan the code") { payload in
                switch MeshInvite.parse(payload, now: Int64(Date().timeIntervalSince1970)) {
                case let .failure(refusal): return refusal.message
                case let .success(invite):
                    afterScanner = invite
                    showScanner = false
                    return nil
                }
            }
            .font(.body).macControlDefaults().presentationSizing(.page)
        }
        .sheet(isPresented: $showJoin) {
            NavigationStack { MeshJoinView(model: membership, invite: joining, done: { showJoin = false }) }
        }
    }

    private func accept(_ invite: MeshInvite) {
        error = nil
        membership.acknowledge()
        joining = invite
        showJoin = true
    }

    private func paste() {
        guard let text = UIPasteboard.general.string?.trimmingCharacters(in: .whitespacesAndNewlines), !text.isEmpty,
              text.utf8.count <= 4096
        else { error = "The clipboard has no code. Copy it on the machine, then choose Paste a code."; return }
        switch MeshInvite.parse(text, now: Int64(Date().timeIntervalSince1970)) {
        case let .failure(refusal): error = refusal.message
        case let .success(invite): accept(invite)
        }
    }

    private func openScanner() async {
        guard DataScannerViewController.isSupported else { error = "This iPad can't scan codes. Paste the code instead."; return }
        requestingCamera = true
        defer { requestingCamera = false }
        guard await AVCaptureDevice.requestAccess(for: .video) else {
            error = "Allow camera access for PurePoint in iPad Settings to scan the code, or paste it."; return
        }
        guard DataScannerViewController.isAvailable else { error = "The camera is unavailable. Try again, or paste the code."; return }
        error = nil
        showScanner = true
    }
}
#endif
