#if os(macOS)
import SwiftUI

/// Settings › Machines & devices on the Mac (V5): every machine, phone and tablet of the mesh in a
/// list, and all there is to know and do about the selected one beside it. Outside a mesh, the ways
/// to start or join one.
struct MachinesView: View {
    @Environment(AppState.self) private var appState
    @State private var page = MachinesPageModel()

    private var inMesh: Bool { appState.meshRoster.thisMember != nil }

    var body: some View {
        // Read again each minute, for "last seen 5 min ago" and grants that end.
        TimelineView(.everyMinute) { context in
            let machines = appState.machineItems(now: context.date)
            let devices = appState.deviceItems(now: context.date)
            VStack(spacing: 0) {
                SettingsPageHeader(
                    title: SettingsSection.devices.title,
                    subtitle: inMesh ? MachinesPage.count(machines: machines.count, devices: devices.count) : nil
                ) {
                    if inMesh { addButtons }
                }
                if inMesh {
                    // Over both panes: inside one, it would be scrolled out of sight of what was clicked.
                    if let failure = page.failure { failureNotice(failure).modifier(OverPanes()) }
                    if let notice = page.notice {
                        SettingsNotice(title: notice, tone: .ok).accessibilityIdentifier("machines-notice")
                            .modifier(OverPanes())
                    }
                    MachinesSplit {
                        list(machines: machines, devices: devices)
                    } detail: {
                        detail(machines: machines, devices: devices)
                    }
                } else {
                    ScrollView {
                        VStack(spacing: 14) {
                            if let failure = page.failure { failureNotice(failure).frame(maxWidth: 520) }
                            if !appState.meshRosterLoaded {
                                DaemonSilentView()
                            } else if let joining = appState.meshJoining {
                                MeshJoiningView(joining: joining, page: page)
                            } else {
                                MachinesFirstRun(page: page)
                            }
                        }
                        .padding(28)
                        .frame(maxWidth: .infinity)
                    }
                }
            }
        }
        .task { await appState.refreshMeshRoster() }
        // Made by a dialog that is gone: its key still has to be saved.
        .onChange(of: appState.unsavedRecoveryKey, initial: true) { _, key in
            page.showUnsaved(key)
        }
        // One that arrived while another dialog was open is shown once that closes.
        .modifier(MachinesDialogs(page: page) { page.showUnsaved(appState.unsavedRecoveryKey) })
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("machines-page")
    }

    // MARK: - Header

    private var addButtons: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 8) {
                Button("Add a machine…") { page.sheet = .invite(.computer) }
                    .buttonStyle(SettingsButtonStyle())
                    .accessibilityIdentifier("machines-add-machine")
                Button(MeshDeviceJoin.Text.addDevice) { page.sheet = .invite(.device) }
                    .buttonStyle(SettingsButtonStyle(kind: .primary))
                    .accessibilityIdentifier("machines-add-device")
            }
            Menu("Add") {
                Button("Add a machine…") { page.sheet = .invite(.computer) }
                Button(MeshDeviceJoin.Text.addDevice) { page.sheet = .invite(.device) }
            }
            .menuStyle(.button)
            .buttonStyle(SettingsButtonStyle(kind: .primary))
            .fixedSize()
        }
    }

    private func failureNotice(_ failure: String) -> some View {
        SettingsNotice(title: "That didn't work.", text: failure) {
            Button("Dismiss") { page.failure = nil }.buttonStyle(SettingsButtonStyle())
        }
        .accessibilityIdentifier("machines-failure")
    }

    // MARK: - List

    @ViewBuilder
    private func list(machines: [MachineItem], devices: [DeviceItem]) -> some View {
        let selected = selection(machines: machines, devices: devices)
        if let conflict = appState.meshRoster.conflict { conflictNotice(conflict) }
        ForEach(appState.pendingJoins) { PendingJoinBanner(row: $0, roster: appState.meshRoster, page: page) }
        if !appState.meshStreamLive {
            Text(MachinesPage.Words.text(MachinesPage.Words.daemonWaiting)).font(.system(size: 11)).foregroundStyle(.secondary)
                .padding(.horizontal, 20).padding(.top, 6)
        }
        MachinesGroupHeader(title: "Machines", count: machines.count)
        ForEach(machines) { item in
            MachinesListRow(
                name: item.name, line: line(item.line, of: item.id), symbol: "desktopcomputer", color: appState.machineColor(item.name),
                tone: item.status.tone, isYou: item.isThis, isAdmin: item.row?.admin == true, selected: item.id == selected
            ) { page.select(item.id) }
                .accessibilityIdentifier("machines-row-\(item.id)")
        }
        MachinesGroupHeader(title: "Phones & tablets", count: devices.count)
        if devices.isEmpty {
            Text(MachinesPage.Words.devicesEmpty)
                .font(.system(size: 11)).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
                .padding(.horizontal, 20)
        }
        ForEach(devices) { item in
            MachinesListRow(
                name: item.name, line: line(item.line, of: item.id), symbol: "iphone", color: Color(nsColor: Theme.brandAccent),
                tone: item.sessions.isEmpty ? nil : .ok, selected: item.id == selected
            ) { page.select(item.id) }
                .accessibilityIdentifier("machines-row-\(item.id)")
        }
    }

    /// `line`, after that an agent let `member` in.
    private func line(_ line: String, of member: String) -> String {
        let byAnAgent = appState.meshRoster.letIn.contains { $0.member == member }
        return byAnAgent ? "\(MachinesPage.Words.letInShort) · \(line)" : line
    }

    /// What is selected, while it is still listed; else this Mac.
    private func selection(machines: [MachineItem], devices: [DeviceItem]) -> String? {
        guard let selected = page.selected,
            machines.contains(where: { $0.id == selected }) || devices.contains(where: { $0.id == selected })
        else { return machines.first?.id }
        return selected
    }

    private func conflictNotice(_ conflict: MeshRoster.PolicyConflict) -> some View {
        SettingsNotice(title: "Two admins made different changes", text: conflict.message, tone: .warn) {
            if conflict.recovery {
                Button(MachinesPage.Words.recoverOpen) { page.sheet = .becomeAdmin(.settle(becomesAdmin: !appState.meshRoster.isAdmin)) }.buttonStyle(SettingsButtonStyle())
            } else if appState.meshRoster.isAdmin {
                Text("Signing again keeps what this Mac has now. Make any missing change afterwards.")
                    .foregroundStyle(.secondary)
                Button("Sign again") { page.run { await appState.meshSignAgain() } }
                    .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(page.working)
            } else {
                Text("Ask an admin to sign again.").foregroundStyle(.secondary)
            }
        }
        .padding(.horizontal, 10).padding(.top, 6)
        .accessibilityIdentifier("machines-conflict")
    }

    // MARK: - Detail

    @ViewBuilder
    private func detail(machines: [MachineItem], devices: [DeviceItem]) -> some View {
        let selected = selection(machines: machines, devices: devices)
        if let machine = machines.first(where: { $0.id == selected }) {
            if machine.isThis {
                ThisMachineDetail(item: machine, page: page).id(machine.id)
            } else {
                MachineDetail(item: machine, page: page).id(machine.id)
            }
        } else if let device = devices.first(where: { $0.id == selected }) {
            DeviceDetail(item: device, page: page).id(device.id)
        }
    }
}

// MARK: - State

/// What the page has selected and open, and how its last action went.
@MainActor @Observable
final class MachinesPageModel {
    /// The selected member's ID.
    private(set) var selected: String?
    var sheet: MachinesSheet?
    var confirming: MachinesConfirmation?
    /// Why the last action failed, until dismissed or another one runs.
    var failure: String?
    /// What the last action did, where the page doesn't show it by itself; until the next one.
    var notice: String?
    private(set) var working = false
    /// Says why an action failed where there is no page to show `failure` on (the sidebar).
    @ObservationIgnored private let report: ((String) -> Void)?

    init(report: ((String) -> Void)? = nil) {
        self.report = report
    }

    func select(_ id: String) {
        selected = id
        failure = nil
        notice = nil
    }

    /// Asks for `recoveryKey` to be saved, unless another dialog is open: then again once it closes.
    func showUnsaved(_ recoveryKey: String?) {
        if recoveryKey != nil, sheet == nil { sheet = .saveRecoveryKey }
    }

    /// Runs one action at a time, and keeps why it failed.
    func run(_ action: @escaping () async -> String?) {
        guard !working else { return }
        working = true
        failure = nil
        notice = nil
        Task {
            let failure = await action()
            if let failure, let report { report(failure) } else { self.failure = failure }
            working = false
        }
    }
}

/// `page`'s dialogs, and its question before an action: over Settings, or over the workspace for the
/// sidebar's machine menus.
struct MachinesDialogs: ViewModifier {
    @Bindable var page: MachinesPageModel
    var onDismiss: () -> Void = {}
    @Environment(AppState.self) private var appState

    func body(content: Content) -> some View {
        content
            .sheet(item: $page.sheet, onDismiss: onDismiss) {
                MachinesSheetView(sheet: $0, page: page).environment(appState)
            }
            .confirmationDialog(
                page.confirming?.title ?? "",
                isPresented: Binding(get: { page.confirming != nil }, set: { if !$0 { page.confirming = nil } }),
                presenting: page.confirming
            ) { confirmation in
                Button(confirmation.button, role: confirmation.isDestructive ? .destructive : nil) {
                    page.confirming = nil
                    page.run(confirmation.action)
                }
                Button("Cancel", role: .cancel) { page.confirming = nil }
            } message: { confirmation in
                Text(confirmation.message)
            }
    }
}

/// An action to confirm before it runs.
struct MachinesConfirmation {
    let title: String
    let message: String
    let button: String
    var isDestructive = false
    let action: () async -> String?
}

/// The page's dialogs.
enum MachinesSheet: Identifiable {
    /// A code for a machine, or a QR for a phone or tablet; it makes the mesh first when there is none.
    case invite(DaemonRequest.MeshInviteKind)
    /// The new mesh's recovery key, still to be saved.
    case saveRecoveryKey
    case join
    case approve(MeshDeviceJoin.Row)
    /// Named as the page was: the machine may leave while the dialog is open.
    case makeAdmin(member: String, name: String)
    case rename(member: String)
    case customize(DeviceItem)
    case chooseMachines(DeviceItem)
    /// Removing an admin the recovery key made takes that key.
    case removeAdmin(member: String, name: String)
    /// The recovery key, used on this Mac.
    case becomeAdmin(RecoveryKeyUse)
    case connectionLog(MachineState)

    var id: String {
        switch self {
        case .invite(let kind): "invite-\(kind.rawValue)"
        case .saveRecoveryKey: "save-key"
        case .join: "join"
        case .approve(let row): "approve-\(row.memberId)"
        case .makeAdmin(let member, _): "make-admin-\(member)"
        case .rename(let member): "rename-\(member)"
        case .customize(let device): "customize-\(device.id)"
        case .chooseMachines(let device): "machines-\(device.id)"
        case .removeAdmin(let member, _): "remove-\(member)"
        case .becomeAdmin: "become-admin"
        case .connectionLog(let machine): "log-\(machine.id)"
        }
    }
}

// MARK: - Joining

/// A machine, phone or tablet waiting for an admin, over the list.
private struct PendingJoinBanner: View {
    let row: MeshDeviceJoin.Row
    let roster: MeshRoster
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Label("\(row.name) wants to join", systemImage: row.isMachine ? "desktopcomputer" : "iphone")
                .font(.system(size: 12.5, weight: .semibold))
            Text(MachinesPage.Words.text(MachinesPage.Words.pendingShows, fingerprint: row.fingerprint) + " · " + details).font(.system(size: 11)).foregroundStyle(.secondary)
                .textSelection(.enabled)
            if roster.isAdmin {
                let blocked = roster.approvalBlocked(row)
                if let blocked { Text(blocked).font(.system(size: 11)).foregroundStyle(MachinesPage.Tone.warn.color) }
                HStack(spacing: 6) {
                    if blocked == nil {
                        Button(MeshDeviceJoin.Text.approve) { page.sheet = .approve(row) }
                            .buttonStyle(SettingsButtonStyle(kind: .primary))
                    }
                    Button(MeshDeviceJoin.Text.refuse) { page.confirming = refusal }.buttonStyle(SettingsButtonStyle())
                }
                .disabled(page.working)
            } else {
                Text(MeshDeviceJoin.Text.pendingNotAdmin).font(.system(size: 11)).foregroundStyle(.secondary)
            }
        }
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(12)
        .background(
            Color(nsColor: Theme.sidebarDestinationSelection), in: RoundedRectangle(cornerRadius: 9))
        .outline(Color(nsColor: Theme.brandAccent).opacity(0.35), in: RoundedRectangle(cornerRadius: 9))
        .padding(.horizontal, 10).padding(.top, 6)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("machines-pending-\(row.memberId)")
    }

    private var details: String {
        let used = MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.usedAt, time: MeshDeviceJoin.time(row.at))
        let via = row.via.map { " " + MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.via, computer: $0) } ?? ""
        return used + via
    }

    private var refusal: MachinesConfirmation {
        MachinesConfirmation(
            title: MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.refuseTitle, name: row.name),
            message: MeshDeviceJoin.Text.fill(
                row.isMachine ? MeshDeviceJoin.Text.refuseMessageMachine : MeshDeviceJoin.Text.refuseMessage,
                name: row.name),
            button: MeshDeviceJoin.Text.refuseConfirm, isDestructive: true
        ) { await appState.meshRefuseDevice(row.memberId) }
    }
}

/// Before the daemon's first answer: whether this Mac is in a mesh isn't known yet.
private struct DaemonSilentView: View {
    var body: some View {
        VStack(spacing: 10) {
            ProgressView().controlSize(.small)
            Text(MachinesPage.Words.text(MachinesPage.Words.daemonWaiting)).font(.system(size: 14, weight: .semibold))
        }
        .multilineTextAlignment(.center)
        .padding(.top, 48)
        .accessibilityElement(children: .combine)
        .accessibilityIdentifier("machines-waiting")
    }
}

/// Outside a mesh: what this is for, and the three ways in.
private struct MachinesFirstRun: View {
    private typealias Words = MachinesPage.Words
    let page: MachinesPageModel

    var body: some View {
        VStack(spacing: 12) {
            Text(Words.firstTitle)
                .font(.system(size: 17, weight: .semibold)).multilineTextAlignment(.center)
                .accessibilityAddTraits(.isHeader)
            Text(Words.firstText)
                .font(.system(size: 12.5)).foregroundStyle(.secondary).multilineTextAlignment(.center)
                .frame(maxWidth: 440)
            ViewThatFits(in: .horizontal) {
                HStack(alignment: .top, spacing: 12) { choices(width: 220) }
                VStack(spacing: 10) { choices(width: 340) }
            }
            .padding(.top, 10)
        }
        .padding(.top, 48)
        .fixedSize(horizontal: false, vertical: true)
    }

    @ViewBuilder
    private func choices(width: CGFloat) -> some View {
        choice(
            Words.firstMachineTitle, Words.text(Words.firstMachineText),
            symbol: "desktopcomputer", width: width, id: "machines-first-machine") { page.sheet = .invite(.computer) }
        choice(
            Words.firstDeviceTitle, Words.text(Words.firstDeviceText),
            symbol: "iphone", width: width, id: "machines-first-device") { page.sheet = .invite(.device) }
        choice(
            Words.firstJoinTitle, Words.firstJoinText,
            symbol: "point.3.connected.trianglepath.dotted", width: width, id: "machines-first-join") { page.sheet = .join }
    }

    private func choice(
        _ title: String, _ text: String, symbol: String, width: CGFloat, id: String, action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            VStack(alignment: .leading, spacing: 6) {
                Image(systemName: symbol).font(.system(size: 20)).foregroundStyle(Color(nsColor: Theme.brandAccent))
                    .frame(height: 26)
                Text(title).font(.system(size: 13.5, weight: .semibold))
                Text(text).font(.system(size: 11.5)).foregroundStyle(.secondary).multilineTextAlignment(.leading)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(width: width - 32, alignment: .topLeading)
            .padding(16)
            .frame(minHeight: 138, alignment: .topLeading)
            .background(Color(nsColor: Theme.cardBackground), in: RoundedRectangle(cornerRadius: 11))
            .outline(Color.primary.opacity(0.12), in: RoundedRectangle(cornerRadius: 11))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(id)
    }
}

/// This Mac's own join: the characters an admin compares while it waits, or why it ended.
private struct MeshJoiningView: View {
    private typealias Words = MachinesPage.Words
    let joining: MeshDeviceJoin.Joining
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    var body: some View {
        VStack(spacing: 14) {
            switch joining.state {
            case .waiting:
                Text(MachinesPage.Words.text(MachinesPage.Words.waitingTitle)).font(.system(size: 17, weight: .semibold))
                Text(joining.fingerprint).font(.system(size: 30, weight: .semibold, design: .monospaced))
                    .textSelection(.enabled)
                    .accessibilityLabel("Fingerprint \(joining.fingerprint)")
                    .accessibilityIdentifier("machines-joining-fingerprint")
                Text(Words.text(Words.waitingText))
                    .foregroundStyle(.secondary)
                Text(Words.text(Words.waitingKeeps, time: until))
                    .font(.system(size: 11)).foregroundStyle(.secondary)
                Button(MachinesPage.Words.waitingCancel) { page.run { await appState.meshStopJoining() } }
                    .buttonStyle(SettingsButtonStyle())
            case .refused, .expired:
                Text(Words.text(joining.state == .refused ? Words.joinRefusedTitle : Words.joinExpiredTitle))
                    .font(.system(size: 17, weight: .semibold))
                Text(joining.message ?? Words.joinEndedText)
                    .foregroundStyle(.secondary).textSelection(.enabled)
                HStack(spacing: 8) {
                    Button("Close") { page.run { await appState.meshStopJoining() } }.buttonStyle(SettingsButtonStyle())
                    Button("Use another code…") { page.sheet = .join }.buttonStyle(SettingsButtonStyle(kind: .primary))
                }
            }
        }
        .font(.system(size: 12.5))
        .multilineTextAlignment(.center)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: 440)
        .padding(.top, 48)
        .disabled(page.working)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("machines-joining")
    }

    private var until: String {
        Date(timeIntervalSince1970: TimeInterval(joining.expiresAt)).formatted(date: .abbreviated, time: .shortened)
    }
}
#endif
