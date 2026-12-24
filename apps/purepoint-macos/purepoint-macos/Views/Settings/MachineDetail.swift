#if os(macOS)
import SwiftUI

// The detail beside Machines & devices' list on the Mac (V5): another machine, this Mac, or a phone
// or tablet.

/// Another machine of the mesh. It is a full member, so it has no access level to choose (V5.1).
struct MachineDetail: View {
    let item: MachineItem
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    private var isOffline: Bool { item.row?.offline == true }

    /// What this Mac may do with it, by its grants there (a hint; the machine decides).
    private var allowed: Set<MachinesPage.Action> {
        guard let row = item.row else { return [] }
        return MachinesPage.actions(row, isAdmin: appState.meshRoster.isAdmin) {
            item.machine?.meshGrants?.allowsOnComputer($0) == true
        }
    }

    private var isOutdated: Bool { MachinesPage.isOlder(item.row?.daemonVersion, than: Bundle.main.appVersion) }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            MachineDetailHeader(
                name: item.name, symbol: "desktopcomputer", color: appState.machineColor(item.name), status: item.status,
                subtitle: subtitle
            ) {
                actions.disabled(page.working)
                MachineMenu { menu }.disabled(page.working)
            }
            MachineConnectionCard(item: item)
            SettingsCard(title: "What this machine can do") {
                SettingsCardSection {
                    Text(MachinesPage.Words.text(MachinesPage.Words.machineCanDo, name: item.name))
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            if let row = item.row { MemberCard(row: row, mine: appState.meshRoster.policyVersion) }
        }
    }

    private var subtitle: String {
        var parts: [String] = []
        if let version = item.row?.daemonVersion {
            parts.append("PurePoint \(version)" + (isOutdated ? " · update available" : ""))
        }
        if isOffline, let seen = item.row?.lastSeen {
            parts.append("last seen " + MeshDeviceText.ago(seen, now: Date()))
        }
        if appState.meshRoster.hub?.memberId == item.id { parts.append("the mesh's hub") }
        return parts.joined(separator: " · ")
    }

    @ViewBuilder private var actions: some View {
        if let machine = item.machine, machine.state == .disconnected {
            Button("Connect") { machine.connect() }
        } else if isOffline {
            if let machine = item.machine { Button("Try again") { machine.connect() } }
            if allowed.contains(.wake) { Button(MeshGrants.Text.wake, action: wake) }
        } else if isOutdated, allowed.contains(.update), item.status.tone != .off {
            Button(MeshGrants.Text.update, action: confirmUpdate)
        }
    }

    @ViewBuilder private var menu: some View {
        if allowed.contains(.rename) { Button(MeshGrants.Text.rename) { page.sheet = .rename(member: item.id) } }
        if allowed.contains(.wake) { Button(MeshGrants.Text.wake, action: wake) }
        if allowed.contains(.restart) { Button(MeshGrants.Text.restart, action: confirmRestart) }
        if allowed.contains(.update) { Button(MeshGrants.Text.update, action: confirmUpdate) }
        if let machine = item.machine {
            Divider()
            MachineConnectionMenuItems(machine: machine) { page.sheet = .connectionLog(machine) }
        }
        if allowed.contains(.remove) {
            Divider()
            Button(MeshGrants.Text.remove, role: .destructive) {
                page.confirmRemoval(of: item.id, name: item.name, appState: appState)
            }
        }
    }

    private func wake() {
        page.run { await appState.meshComputerAction(.meshWake(member: item.id)) }
    }

    private func confirmRestart() {
        page.confirming = MachinesConfirmation(
            title: MeshGrants.Text.named(MeshGrants.Text.restartTitle, item.name),
            message: MeshGrants.Text.named(MeshGrants.Text.restartMessage, item.name),
            button: MeshGrants.Text.restartConfirm
        ) { await appState.meshComputerAction(.meshRestart(member: item.id)) }
    }

    private func confirmUpdate() {
        page.confirming = MachinesConfirmation(
            title: MeshGrants.Text.named(MeshGrants.Text.updateTitle, item.name),
            message: MeshGrants.Text.named(MeshGrants.Text.updateMessage, item.name),
            button: MeshGrants.Text.updateConfirm
        ) { await appState.meshComputerAction(.meshUpdate(member: item.id)) }
    }
}

extension MachinesPageModel {
    /// Gives the daemon the recovery key, to make this Mac an admin or (`settle`) to end a conflict:
    /// why it was refused, for the dialog, or nil with the page saying what it did.
    func becomeAdmin(recoveryKey: String, settle: Bool, appState: AppState) async -> String? {
        if let failure = await appState.meshBecomeAdmin(recoveryKey: recoveryKey) { return failure }
        notice = MachinesPage.Words.text(settle ? MachinesPage.Words.settleDone : MachinesPage.Words.adminDone)
        return nil
    }

    /// Remove from mesh…: an admin member then takes the recovery key.
    func confirmRemoval(of member: String, name: String, appState: AppState) {
        confirming = MachinesConfirmation(
            title: MeshGrants.Text.named(MeshGrants.Text.removeTitle, name),
            message: MeshGrants.Text.named(MeshGrants.Text.removeMessage, name),
            button: MeshGrants.Text.removeConfirm, isDestructive: true
        ) {
            switch await appState.meshRemoveMember(member) {
            case .removed: return nil
            case .failed(let message): return message
            case .needsRecoveryKey:
                self.sheet = .removeAdmin(member: member)
                return nil
            }
        }
    }
}

extension MachinesPageModel {
    /// Gives `item` the access level `preset` on the machines it may use now, else on every one.
    /// Replacing an access chosen one by one asks first: nothing brings that back.
    func choose(_ preset: MeshGrants.Preset, for item: DeviceItem, appState: AppState) {
        let targets = item.access.targets.isEmpty ? [MachinesPage.everyMachine] : item.access.targets
        let change = { await appState.meshSetAccess(item.id, ops: preset.ops, targets: targets) }
        guard item.access.level == .custom else { return run(change) }
        confirming = MachinesConfirmation(
            title: MachinesPage.Words.replaceCustomTitle, message: MachinesPage.Words.replaceCustomText,
            button: MachinesPage.Words.replaceCustomConfirm, isDestructive: true, action: change)
    }
}

// MARK: - This Mac

/// This Mac: its name, the addresses it is reached at, the hub, and the mesh it belongs to.
struct ThisMachineDetail: View {
    let item: MachineItem
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    private typealias Words = MachinesPage.Words
    private var roster: MeshRoster { appState.meshRoster }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            MachineDetailHeader(
                name: item.name, symbol: "desktopcomputer", color: appState.machineColor(item.name), status: item.status,
                subtitle: "PurePoint \(Bundle.main.appVersion)"
                    + (roster.hub?.isHub == true ? " · the hub: other machines and phones meet here" : "")
            ) {
                if roster.isAdmin {
                    Button(MeshGrants.Text.rename) { page.sheet = .rename(member: item.id) }
                        .accessibilityIdentifier("machines-rename-this")
                }
            }
            ForEach(roster.unboundSocketWarnings, id: \.self) { SettingsNotice(title: $0, tone: .warn) }
            reachableCard
            meshCard
            if let row = item.row { MemberCard(row: row, mine: appState.meshRoster.policyVersion) }
        }
    }

    private var reachableCard: some View {
        SettingsCard(title: "Reachable at") {
            if roster.listening.isEmpty {
                SettingsCardSection {
                    Text(Words.text(Words.reachableNone) + (roster.hub.map { !$0.isHub } == true ? " " + Words.reachableHub : ""))
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
            }
            ForEach(roster.listening, id: \.self) { address in
                SettingsCardRow(name: MachinesPage.network(of: address), value: address, monospaced: true)
            }
            SettingsDisclosure(title: "Hub settings") {
                SettingsCardSection {
                    Text(Words.hubText)
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                SettingsCardRow(name: "Hub", value: hubName, detail: hubLink) { hubButton }
            }
        }
    }

    private var hubName: String {
        guard let hub = roster.hub else { return "None" }
        return hub.isHub ? MachinesPage.thisMachine : roster.name(of: hub.memberId)
    }

    private var hubLink: String? {
        guard let hub = roster.hub, !hub.isHub else { return nil }
        return Words.text(hub.linked ? Words.hubLinked : Words.hubNotLinked)
    }

    @ViewBuilder private var hubButton: some View {
        if roster.isAdmin {
            if roster.hub?.isHub == true {
                Button(Words.hubStopOpen) {
                    page.confirming = MachinesConfirmation(
                        title: Words.text(Words.hubStopTitle), message: Words.text(Words.hubStopText),
                        button: Words.hubStopConfirm, isDestructive: true
                    ) { await appState.meshSetHub(false) }
                }
                .buttonStyle(SettingsButtonStyle())
            } else {
                Button(Words.hubMakeOpen) {
                    page.confirming = MachinesConfirmation(
                        title: Words.text(Words.hubMakeTitle),
                        message: Words.makeHub(replacing: roster.hub.map { roster.name(of: $0.memberId) }),
                        button: Words.hubMakeConfirm
                    ) { await appState.meshSetHub(true) }
                }
                .buttonStyle(SettingsButtonStyle())
            }
        }
    }

    private var meshCard: some View {
        SettingsCard(title: "Your mesh") {
            if let name = roster.meshName, !name.isEmpty { SettingsCardRow(name: "Name", value: name) }
            SettingsCardRow(name: "Admins", value: admins, detail: adminsNote) {
                if !roster.isAdmin {
                    Button(Words.text(Words.adminOpen)) { page.sheet = .becomeAdmin(settle: false) }.buttonStyle(SettingsButtonStyle())
                }
            }
            SettingsCardRow(
                name: "Recovery key", value: Words.recoveryKeyText, detail: Words.recoveryKeyNote)
            SettingsCardRow(name: "Leave mesh", value: Words.text(Words.leaveNote)) {
                Button("Leave…") { confirmLeaving() }
                    .buttonStyle(SettingsButtonStyle(kind: .destructive)).disabled(page.working)
                    .accessibilityIdentifier("machines-leave")
            }
        }
    }

    private var adminsNote: String {
        MachinesPage.adminsNote(
            isAdmin: roster.isAdmin,
            access: MachinesPage.access(roster.grants, member: roster.thisMember ?? "", now: Date()))
    }

    private var admins: String {
        let names = roster.current.filter(\.admin).map { $0.id == roster.thisMember ? MachinesPage.thisMachine : $0.name }
        return names.isEmpty ? "None" : names.joined(separator: ", ")
    }

    private func confirmLeaving() {
        let others = roster.current.filter { $0.id != roster.thisMember }
        page.confirming = MachinesConfirmation(
            title: Words.text(Words.leaveTitle),
            message: Words.leave(
                isHub: roster.hub?.isHub == true, isOnlyAdmin: roster.isAdmin && !others.contains(where: \.admin),
                isAlone: !others.contains { $0.kind == "computer" }),
            button: Words.leaveConfirm, isDestructive: true
        ) { await appState.meshLeave() }
    }
}

// MARK: - Phones and tablets

/// A phone or tablet: what it may do, on which machines, as an admin chooses it.
struct DeviceDetail: View {
    let item: DeviceItem
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    private var isAdmin: Bool { appState.meshRoster.isAdmin }

    /// The preset it has, for the switch: none is chosen while its access is none or its own mix.
    private var preset: MeshGrants.Preset? {
        if case .preset(let preset) = item.access.level { preset } else { nil }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            MachineDetailHeader(
                name: item.name, symbol: "iphone", color: Color(nsColor: Theme.brandAccent),
                status: item.sessions.isEmpty ? nil : MachinesPage.Status(label: "Active now", tone: .ok), subtitle: subtitle
            ) {
                if isAdmin {
                    MachineMenu {
                        Button(MeshGrants.Text.rename) { page.sheet = .rename(member: item.id) }
                        Divider()
                        Button(MeshGrants.Text.remove, role: .destructive) {
                            page.confirmRemoval(of: item.id, name: item.name, appState: appState)
                        }
                    }
                    .disabled(page.working)
                }
            }
            SettingsCard(title: MachinesPage.Words.deviceAccessTitle) {
                if isAdmin {
                    Button("Customize…") { page.sheet = .customize(item) }
                        .buttonStyle(.plain).font(.system(size: 12, weight: .medium))
                        .foregroundStyle(Color(nsColor: Theme.sidebarAccentText))
                        .disabled(page.working)
                        .accessibilityIdentifier("machines-customize")
                }
            } content: {
                SettingsCardSection {
                    if isAdmin {
                        AccessPicker(selection: preset) { page.choose($0, for: item, appState: appState) }.disabled(page.working)
                    }
                    if preset == nil || !isAdmin {
                        Text(item.access.level.words).fontWeight(.medium)
                    }
                    CapabilityList(ops: item.access.ops)
                    if item.access.level == .custom {
                        Text(MachinesPage.Words.customText)
                            .font(.system(size: 11)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    if !isAdmin {
                        Text(MeshGrants.Text.notAdmin).font(.system(size: 11)).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
                SettingsCardRow(name: "Which machines", value: machines) {
                    if isAdmin {
                        Button("Change…") { page.sheet = .chooseMachines(item) }
                            .buttonStyle(SettingsButtonStyle())
                            .disabled(page.working || item.access.ops.isEmpty)
                    }
                }
            }
            MemberCard(id: item.id, certNotAfter: item.certNotAfter)
        }
    }

    private var subtitle: String {
        guard let session = item.sessions.last else { return "Not connected to this Mac now" }
        return MeshDeviceJoin.Text.fill(session.text, time: MeshDeviceJoin.time(session.since))
    }

    private var machines: String {
        let targets = item.access.targets
        if targets.isEmpty { return "None" }
        if targets == [MachinesPage.everyMachine] { return MeshGrants.Text.everyComputer }
        return targets.map(appState.meshRoster.name(of:)).joined(separator: ", ")
    }
}

/// View, Control or Full access, with none chosen for an access of its own.
private struct AccessPicker: View {
    let selection: MeshGrants.Preset?
    let choose: (MeshGrants.Preset) -> Void

    var body: some View {
        HStack(spacing: 0) {
            ForEach(MeshGrants.Preset.allCases, id: \.self) { preset in
                let selected = preset == selection
                Button { if !selected { choose(preset) } } label: {
                    Text(preset.title).font(.system(size: 12.5, weight: .medium)).lineLimit(1).fixedSize()
                        .foregroundStyle(selected ? .primary : .secondary)
                        .padding(.horizontal, 14).frame(height: 26)
                        .background(
                            selected ? Color(nsColor: Theme.sidebarSelection) : .clear, in: RoundedRectangle(cornerRadius: 6))
                        .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .help(MachinesPage.help(preset))
                .accessibilityAddTraits(selected ? .isSelected : [])
                .accessibilityIdentifier("machines-access-\(preset.rawValue)")
            }
        }
        .padding(2)
        .background(Color(nsColor: Theme.sidebarChip), in: RoundedRectangle(cornerRadius: 8))
    }
}

/// A member's certificate, ID and policy: what is needed only now and then.
private struct MemberCard: View {
    let id: String
    var certNotAfter: Int64?
    /// The policy it runs under, when it said, in words.
    var policy: String?
    var isAdmin = false

    init(id: String, certNotAfter: Int64?) {
        self.id = id
        self.certNotAfter = certNotAfter
    }

    /// A machine's: `mine` is the policy version in force on this Mac.
    init(row: MeshDeviceCatalog.ComputerRow, mine: Int?) {
        self.init(id: row.id, certNotAfter: row.certNotAfter)
        if row.source == .this {
            policy = mine.map { "Version \($0)" }
        } else if let mine, let version = row.policyVersion {
            policy = MachinesPage.policy(version, mine: mine)
        }
        isAdmin = row.admin
    }

    var body: some View {
        SettingsCard(title: "About") {
            if isAdmin { SettingsCardRow(name: "Role", value: "Admin of this mesh") }
            if let certNotAfter {
                SettingsCardRow(name: "Certificate", value: MeshDeviceText.certificate(certNotAfter))
            }
            SettingsCardRow(name: MachinesPage.Words.memberID, value: id, monospaced: true) { SettingsCopyButton(text: id) }
            if let policy { SettingsCardRow(name: "Mesh policy", value: policy) }
        }
    }
}
#endif
