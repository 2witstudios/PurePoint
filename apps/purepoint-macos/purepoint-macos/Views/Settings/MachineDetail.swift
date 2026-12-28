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

    /// Nil until this Mac's daemon has said what it may do there.
    private var mayUpdate: Bool? {
        appState.meshRoster.isAdmin ? true : item.machine?.meshGrants?.allowsOnComputer("daemon_update")
    }

    /// Too old to read added admins, which the connection card says.
    private var needsUpdate: Bool { item.row?.needsUpdate == true }

    private var isOutdated: Bool {
        MachinesPage.isOlder(item.row?.daemonVersion, than: Bundle.main.appVersion) || needsUpdate
    }

    /// Update… isn't offered while one runs.
    private var offersUpdate: Bool {
        allowed.contains(.update) && appState.machineUpdates.shown(item.id, name: item.name)?.running != true
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            MachineDetailHeader(
                name: item.name, symbol: "desktopcomputer", color: appState.machineColor(item.name), status: item.pageStatus,
                subtitle: subtitle
            ) {
                actions.disabled(page.working)
                MachineMenu { menu }.disabled(page.working)
            }
            LetInNotices(member: item.id)
            ConfirmMembersCard(only: item.id)
            MachineUpdateCard(item: item, canUpdate: allowed.contains(.update), update: confirmUpdate)
            MachineConnectionCard(item: item, mayUpdate: mayUpdate)
            SettingsCard(title: "What this machine can do") {
                SettingsCardSection {
                    Text(MachinesPage.Words.text(MachinesPage.Words.machineCanDo, name: item.name))
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                RoleRow(member: item.id, note: appState.meshRoster.makeAdminElsewhere(item.id), page: page)
            }
            if let row = item.row { MemberCard(row: row, mine: appState.meshRoster.policyVersion) }
        }
    }

    private var subtitle: String {
        var parts: [String] = []
        if let version = item.row?.daemonVersion {
            parts.append("PurePoint \(version)" + (isOutdated && !needsUpdate ? " · update available" : ""))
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
        } else if isOutdated, offersUpdate, item.status.tone != .off {
            Button(MeshGrants.Text.update, action: confirmUpdate)
        }
    }

    @ViewBuilder private var menu: some View {
        if allowed.contains(.rename) { Button(MeshGrants.Text.rename) { page.sheet = .rename(member: item.id) } }
        if allowed.contains(.wake) { Button(MeshGrants.Text.wake, action: wake) }
        if allowed.contains(.restart) { Button(MeshGrants.Text.restart, action: confirmRestart) }
        if offersUpdate { Button(MeshGrants.Text.update, action: confirmUpdate) }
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
        page.run {
            let message = await appState.machineUpdateQuestion(item.machine, name: item.name)
            // Another machine was opened while this one said what runs there.
            guard page.selected == nil || page.selected == item.id else { return nil }
            page.confirming = MachinesConfirmation(
                title: MeshGrants.Text.named(MeshGrants.Text.updateTitle, item.name), message: message,
                button: MeshGrants.Text.updateConfirm
            ) {
                // Its card says how it goes, and why it failed.
                await appState.machineUpdates.start(item.id, version: item.row?.daemonVersion)
                return nil
            }
            return nil
        }
    }
}

extension MachinesPageModel {
    /// Gives the daemon the recovery key, for `use`:
    /// why it was refused, for the dialog, or nil with the page saying what it did, and who the other
    /// side of a conflict removed that is still here.
    func becomeAdmin(
        recoveryKey: String, others: MeshKeepAndDrop, use: RecoveryKeyUse, appState: AppState
    ) async -> MeshRoster.RecoveryRefusal? {
        let conflict = appState.meshRoster.conflict
        if let refusal = await appState.meshBecomeAdmin(recoveryKey: recoveryKey, others: others) { return refusal }
        notice = ([MachinesPage.Words.text(use.done)] + appState.meshRoster.stillHere(after: conflict))
            .joined(separator: " ")
        return nil
    }

    /// Removes `member`, an admin the recovery key made, with that key: why it was refused, for the
    /// dialog, or nil. The key settles a conflict too, so the page names who is still here after it.
    func removeAdmin(
        _ member: String, name: String, recoveryKey: String, others: MeshKeepAndDrop, appState: AppState
    ) async -> MeshRoster.RecoveryRefusal? {
        let conflict = appState.meshRoster.conflict
        if let refusal = await appState.meshRemoveAdmin(member, name: name, recoveryKey: recoveryKey, others: others) {
            return refusal
        }
        let stays = appState.meshRoster.stillHere(after: conflict)
        notice = stays.isEmpty ? nil : stays.joined(separator: " ")
        return nil
    }

    /// Makes `member` an admin: what stands in the way, for the dialog, or nil with the page saying so.
    func makeAdmin(
        _ member: String, name: String, anyway: Bool, appState: AppState
    ) async -> MeshRoster.AdminRefusal? {
        if let refusal = await appState.meshAddAdmin(member, name: name, anyway: anyway) { return refusal }
        notice = MachinesPage.Words.text(MachinesPage.Words.adminMakeDone, name: name)
        return nil
    }

    /// Approves `row`: why nobody joined, for the dialog, or nil with the page showing it, and why it
    /// isn't an admin if it was to be one.
    func approve(
        _ row: MeshDeviceJoin.Row, preset: MeshGrants.Preset, target: String, admin: Bool, anyway: Bool,
        appState: AppState
    ) async -> MeshRoster.AdminRefusal? {
        switch await appState.meshApprove(row, preset: preset, target: target, admin: admin, anyway: anyway) {
        case .refused(let refusal): return refusal
        case .joined(let withoutAdmin):
            if let withoutAdmin {
                select(row.memberId)
                failure = withoutAdmin
            }
            return nil
        }
    }

    /// Remove as Admin… on another machine's page, Stop Being an Admin… on this Mac's.
    func confirmStoppingAdmin(_ member: String, appState: AppState) {
        typealias Words = MachinesPage.Words
        let roster = appState.meshRoster
        let here = member == roster.thisMember
        let name = here ? MachinesPage.thisMachine : roster.name(of: member)
        confirming = MachinesConfirmation(
            title: Words.text(here ? Words.adminStopTitle : Words.adminRemoveTitle, name: name),
            message: Words.text(Words.adminStopText, admins: roster.foundingNames),
            button: here ? Words.adminStopConfirm : Words.adminRemoveConfirm, isDestructive: true
        ) {
            if let failure = await appState.meshStopAdmin(member) { return failure }
            self.notice = Words.text(Words.adminStopDone, name: name)
            return nil
        }
    }

    /// Remove from mesh…: an admin the recovery key made then takes that key.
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
                self.sheet = .removeAdmin(member: member, name: name)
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
            LetInNotices(member: item.id)
            ConfirmMembersCard()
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
            SettingsCardRow(
                name: "Admins", value: roster.admins.isEmpty ? "None" : roster.adminLine, detail: adminsNote)
            if let me = roster.thisMember { RoleRow(member: me, note: roleNote, page: page) }
            SettingsCardRow(
                name: "Recovery key",
                value: Words.recoveryKeyText, detail: Words.recoveryKeyNote
            ) {
                if !roster.founding {
                    Button(Words.recoverOpen) { page.sheet = .becomeAdmin(roster.isAdmin ? .more : .become) }
                        .buttonStyle(SettingsButtonStyle()).disabled(page.working)
                        .accessibilityIdentifier("machines-recover")
                }
            }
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

    /// The machines that can make an admin.
    private var makers: String { roster.foundingNames }

    /// What an added admin still waits for, or how this Mac becomes an admin.
    private var roleNote: String? {
        if roster.isAdmin {
            return roster.rootKey ? nil : Words.text(Words.adminWaiting, admins: roster.otherAdminNames)
        }
        return makers.isEmpty ? nil : Words.text(Words.adminHow, admins: makers)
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

/// Whether a machine is an admin and who made it one, with the one change that applies.
private struct RoleRow: View {
    private typealias Words = MachinesPage.Words
    let member: String
    let note: String?
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    var body: some View {
        let roster = appState.meshRoster
        SettingsCardRow(name: Words.role, value: roster.roleLine(member), detail: note) {
            Group {
                if roster.canMakeAdmin(member) {
                    Button(Words.adminMake) { page.sheet = .makeAdmin(member: member, name: roster.name(of: member)) }
                        .accessibilityIdentifier("machines-make-admin")
                } else if roster.canStopAdmin(member) {
                    Button(member == roster.thisMember ? Words.adminStop : Words.adminRemove) {
                        page.confirmStoppingAdmin(member, appState: appState)
                    }
                    .accessibilityIdentifier("machines-stop-admin")
                }
            }
            .buttonStyle(SettingsButtonStyle()).disabled(page.working)
        }
    }
}

/// That an agent of this Mac let `member` in, while nobody was asked (HAND-5.12).
private struct LetInNotices: View {
    let member: String
    @Environment(AppState.self) private var appState

    var body: some View {
        ForEach(appState.meshRoster.letInByAgents(member), id: \.self) {
            SettingsNotice(title: MachinesPage.Words.letInShort, text: $0, tone: .warn)
        }
    }
}

/// Which phones and machines may answer for the person on this Mac (HAND-5.12): those they haven't
/// confirmed here, together but for the ones that an agent let in. Nothing while there are none; on
/// the page of one that is confirmed, the way to take that back.
/// Where it first matters: at "Never ask me", under Machines & devices, and once this Mac joined.
struct ConfirmMembersCard: View {
    /// One member's, on its own page.
    var only: String?
    @Environment(AppState.self) private var appState
    @State private var leftOut: Set<String> = []
    @State private var isWorking = false
    @State private var failure: String?

    private typealias Words = MachinesPage.Words

    var body: some View {
        let roster = appState.meshRoster
        let open = roster.unconfirmed.filter { only == nil || $0.id == only }
        let together = open.filter { !roster.isByAnAgent($0.id) }
        let apart = open.filter { roster.isByAnAgent($0.id) }
        if let only, roster.known?.contains(only) == true { mine(only) }
        if !open.isEmpty {
            SettingsCard(title: Words.confirmTitle.replacingOccurrences(of: "<name>", with: appState.localMachineName)) {
                SettingsCardSection {
                    Text(Words.confirmText).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    whyNot
                }
                if only == nil, !together.isEmpty {
                    SettingsCardSection {
                        ForEach(together, id: \.id) { member in
                            Toggle(isOn: Binding(
                                get: { !leftOut.contains(member.id) },
                                set: { if $0 { leftOut.remove(member.id) } else { leftOut.insert(member.id) } })
                            ) { label(member) }
                                .toggleStyle(.checkbox).disabled(isWorking)
                        }
                        let chosen = together.map(\.id).filter { !leftOut.contains($0) }
                        Button(chosen.count == together.count ? Words.confirmAll : Words.confirmChosen) { confirm(chosen) }
                            .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(isWorking || chosen.isEmpty)
                            .accessibilityIdentifier("machines-confirm-all")
                    }
                }
                ForEach(only == nil ? apart : open, id: \.id) { member in
                    SettingsCardSection {
                        label(member)
                        if roster.isByAnAgent(member.id), only == nil {
                            ForEach(roster.letInByAgents(member.id), id: \.self) {
                                Text(verbatim: $0).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                        }
                        Button(Words.confirmOne) { confirm([member.id]) }
                            .buttonStyle(SettingsButtonStyle()).disabled(isWorking)
                            .accessibilityLabel("\(Words.confirmOne): \(Roles.plainText(member.name))")
                            .accessibilityIdentifier("machines-confirm-\(member.id)")
                    }
                }
            }
            .font(.system(size: 12.5))
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("machines-confirm")
        }
    }

    @ViewBuilder private var whyNot: some View {
        if let failure {
            Text(verbatim: failure).foregroundStyle(Color(nsColor: Theme.sidebarErrorText))
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    /// `member` may answer for the person here.
    private func mine(_ member: String) -> some View {
        let named = { (text: String) in text.replacingOccurrences(of: "<name>", with: appState.localMachineName) }
        return SettingsCard(title: named(Words.mineTitle)) {
            SettingsCardSection {
                Text(verbatim: named(Words.mineText)).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                whyNot
                Button(Words.mineEnd) { say { await appState.meshNotMine(member) } }
                    .buttonStyle(SettingsButtonStyle()).disabled(isWorking)
                    .accessibilityIdentifier("machines-not-mine")
                Text(Words.mineEndText).font(.system(size: 11)).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .font(.system(size: 12.5))
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("machines-mine")
    }

    /// Anybody can have a name, so the ID stands beside it.
    private func label(_ member: MeshDeviceCatalog.RosterMember) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(verbatim: Roles.plainText(member.name))
            Text(verbatim: "\(member.kind == "device" ? Words.kindDevice : Words.kindMachine) · \(member.id)")
                .font(.system(size: 11)).foregroundStyle(.secondary).textSelection(.enabled)
        }
        .fixedSize(horizontal: false, vertical: true)
    }

    private func confirm(_ members: [String]) { say { await appState.meshConfirm(members) } }

    private func say(_ told: @escaping () async -> String?) {
        isWorking = true
        Task {
            failure = await told()
            isWorking = false
        }
    }
}

/// "Which of these are yours?" (HAND-5.15): after an update, a Mac whose mesh has phones or machines,
/// none of them confirmed, asks once by itself, in the words of Settings › Machines & devices.
/// "Later" is for good; Settings keeps the list.
struct WhoseQuestion: View {
    @Environment(AppState.self) private var appState
    @State private var height: CGFloat = 0

    private typealias Words = MachinesPage.Words

    var body: some View {
        SettingsSheet(title: Words.whoseTitle, width: 520) {
            ScrollView {
                ConfirmMembersCard().onGeometryChange(for: CGFloat.self) { $0.size.height } action: { height = $0 }
            }
            .frame(height: min(height, 420))
            Text(Words.whoseLaterText).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        } buttons: {
            // Return confirms nobody.
            Button(appState.meshRoster.askWhose ? Words.whoseLater : Words.whoseDone) {
                Task { await appState.meshAskedWhose() }
            }
            .keyboardShortcut(.cancelAction)
            .accessibilityIdentifier("whose-question-close")
        }
        .interactiveDismissDisabled()
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("whose-question")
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
            LetInNotices(member: item.id)
            ConfirmMembersCard(only: item.id)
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
    }

    var body: some View {
        SettingsCard(title: "About") {
            if let certNotAfter {
                SettingsCardRow(name: "Certificate", value: MeshDeviceText.certificate(certNotAfter))
            }
            SettingsCardRow(name: MachinesPage.Words.memberID, value: id, monospaced: true) { SettingsCopyButton(text: id) }
            if let policy { SettingsCardRow(name: "Mesh policy", value: policy) }
        }
    }
}
#endif
