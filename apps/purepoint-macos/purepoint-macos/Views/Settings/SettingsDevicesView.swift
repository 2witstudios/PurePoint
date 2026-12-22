#if os(macOS)
import SwiftUI

/// Settings › Devices on the Mac: the computers that run agents (this Mac, SSH-added computers)
/// and the mesh's members. Phones and tablets join only through the mesh (pu-device/2, C46):
/// they are listed, invited and given access in the Mesh group (C47: no LANP pairing).
struct SettingsDevicesView: View {
    @Environment(AppState.self) private var appState
    @State private var removing: MachineState?
    /// The computer whose Connection Log is open.
    @State private var showingLog: MachineState?
    /// The SSH machine being enrolled, and the last enrolment or trust failure, by machine.
    @State private var enrolling: UUID?
    @State private var sshFailure: (machine: UUID, message: String)?

    private var catalog: DeviceCatalog {
        DeviceCatalog.build(
            thisComputer: (name: appState.localMachineName, endpoints: []),
            // Mesh computers have their own group below; an SSH machine that is one of them (R14)
            // shows there, on its mesh row.
            sshComputers: sshMachines.map {
                DeviceCatalog.SSHComputer(id: $0.id.uuidString.lowercased(), name: $0.machine.name, sshHost: $0.machine.sshHost)
            })
    }

    private var sshMachines: [MachineState] { appState.sidebarMachines.filter { !$0.machine.isMesh } }

    var body: some View {
        let catalog = catalog
        VStack(alignment: .leading, spacing: 20) {
            Text("Devices").font(.system(size: 18, weight: .semibold))
            Text("Machines run agents. Phones and tablets join your mesh and control them with the access you choose.")
                .font(.callout).foregroundStyle(.secondary)

            GroupBox {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(catalog.computers.enumerated()), id: \.element.id) { index, entry in
                        if index > 0 { Divider() }
                        computerRow(entry)
                    }
                }
            } label: {
                Label("Machines", systemImage: "desktopcomputer")
            }
            .groupBoxStyle(SettingsGroupBoxStyle())

            if appState.meshRoster.thisMember != nil {
                MeshDevicesGroup(
                    catalog: appState.meshCatalog, live: appState.meshStreamLive,
                    warnings: appState.meshRoster.unboundSocketWarnings,
                    mergedSSH: appState.mergedSSHMachinesByMember, removing: $removing,
                    admin: MeshAdminActions(roster: appState.meshRoster))
            }
        }
        .confirmationDialog(
            removing.map { SidebarConfirmation.removeMachine($0).title } ?? "",
            isPresented: Binding(get: { removing != nil }, set: { if !$0 { removing = nil } }),
            presenting: removing
        ) { machine in
            Button(SidebarConfirmation.removeMachine(machine).confirmTitle, role: .destructive) {
                appState.removeMachine(machine)
                removing = nil
            }
            Button("Cancel", role: .cancel) { removing = nil }
        } message: { machine in
            Text(SidebarConfirmation.removeMachine(machine).message)
        }
        .sheet(item: $showingLog) { machine in
            MachineConnectionLogView(machine: machine) { showingLog = nil }
        }
    }

    @ViewBuilder private func computerRow(_ entry: DeviceEntry) -> some View {
        switch entry.kind {
        case .thisComputer:
            VStack(alignment: .leading, spacing: 6) {
                DeviceRowLabel(entry: entry, caption: "This Mac", highlighted: true)
                MachineHomeButton(machine: nil)
            }
        default:
            if let machine = appState.machines.first(where: { $0.id.uuidString.lowercased() == entry.id }) {
                sshRow(entry, machine)
            }
        }
    }

    /// An SSH computer (MESH-SSH): Enrol puts it in the mesh, where it is reached under the mesh
    /// policy with SSH as one route; Trusted SSH forwards its daemon socket with full authority.
    private func sshRow(_ entry: DeviceEntry, _ machine: MachineState) -> some View {
        let id = machine.machine.id
        let busy = enrolling == id
        return VStack(alignment: .leading, spacing: 6) {
            HStack(alignment: .top) {
                DeviceRowLabel(entry: entry, caption: machine.deviceStatus)
                Spacer()
                if machine.machine.enrolledMemberId == nil && appState.meshRoster.isAdmin {
                    Button(busy ? "Enrolling…" : "Enrol in mesh") {
                        enrolling = id
                        sshFailure = nil
                        Task {
                            if let failure = await appState.meshEnrolMachine(machine) {
                                sshFailure = (id, failure)
                            }
                            enrolling = nil
                        }
                    }
                    .disabled(busy)
                    .accessibilityIdentifier("devices-enrol-\(machine.machine.name)")
                }
                Button("Remove…", role: .destructive) { removing = machine }
            }
            Toggle("Trusted SSH", isOn: Binding(
                get: { machine.machine.trusted },
                set: { on in
                    if let failure = appState.setTrustedSSH(machine, on) { sshFailure = (id, failure) }
                }
            ))
            .disabled(busy)
            SSHMachineControls(machine: machine, showLog: { showingLog = machine }) {
                MachineHomeButton(machine: machine)
            }
            Text("Forwards this machine's PurePoint daemon over SSH with full authority, as if you were at it. "
                 + "Without it, the machine is reached only through the mesh, under the mesh's access rules.")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if let failure = sshFailure, failure.machine == id {
                Text(failure.message).font(.caption).foregroundStyle(.red).textSelection(.enabled)
            }
        }
    }
}

/// The mesh's members (C44): this computer, every other computer with its state, route and
/// health from SubscribeMesh, and the member devices. Read-only here; the admin actions come
/// with C46.
private struct MeshDevicesGroup: View {
    let catalog: MeshDeviceCatalog.Catalog
    let live: Bool
    /// One line for each virtual socket the daemon could not bind (ruling 15).
    let warnings: [String]
    /// The SSH machine merged into each mesh computer, by member ID: removed from its mesh row.
    let mergedSSH: [String: MachineState]
    @Binding var removing: MachineState?
    /// The admin actions (C44): grant a preset, list each member's grants, remove a member.
    let admin: MeshAdminActions
    @Environment(AppState.self) private var appState
    @State private var granting: MeshDeviceCatalog.RosterMember?
    /// Rename… (MESH-NAME): the machine whose name is being changed.
    @State private var renaming: MeshDeviceCatalog.RosterMember?
    @State private var removingMember: MeshDeviceCatalog.RosterMember?
    /// An admin member being removed: the paper key it takes (MESH-ISSUE.23).
    @State private var recoveringMember: MeshDeviceCatalog.RosterMember?
    @State private var recoveryKey = ""
    @State private var revoking: RevokingGrant?
    /// C51: the Restart Daemon… or Update… being confirmed.
    @State private var computerAction: ComputerAction?
    @State private var adminFailure: String?
    /// C46: the invite sheet, and the pending join being approved or refused.
    @State private var inviting = false
    @State private var approving: MeshDeviceJoin.Row?
    @State private var refusing: MeshDeviceJoin.Row?

    var body: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                if !live {
                    Text("Waiting for this machine's daemon…").font(.caption).foregroundStyle(.secondary)
                }
                if !admin.isAdmin {
                    Text(MeshGrants.Text.notAdmin).font(.caption).foregroundStyle(.secondary)
                }
                if let adminFailure {
                    Text(adminFailure).font(.caption).foregroundStyle(.red).textSelection(.enabled)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if admin.thisMember != nil {
                    Button(MeshDeviceJoin.Text.addDevice) { inviting = true }
                        .accessibilityIdentifier("devices-mesh-add-device")
                }
                pendingJoins
                ForEach(warnings, id: \.self) { warning in
                    Label(warning, systemImage: "exclamationmark.triangle")
                        .font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
                ForEach(Array(catalog.computers.filter { $0.source != .ssh }.enumerated()), id: \.element.id) {
                    index, row in
                    if index > 0 { Divider() }
                    computerRow(row)
                }
                if !catalog.devices.isEmpty {
                    Divider()
                    ForEach(catalog.devices, id: \.id) { row in
                        deviceRow(row)
                    }
                }
            }
        } label: {
            Label("Mesh", systemImage: "point.3.connected.trianglepath.dotted")
        }
        .groupBoxStyle(SettingsGroupBoxStyle())
        .accessibilityIdentifier("devices-mesh")
        .sheet(item: $renaming) { member in
            MeshRenameSheet(member: member, roster: admin.roster.members.map { (id: $0.id, name: $0.name) }) { name in
                await appState.meshRename(member: member.id, name: name)
            }
        }
        .sheet(item: $granting) { member in
            MeshGrantSheet(member: member, targets: admin.targets(for: member)) { preset, target in
                adminFailure = await appState.meshGrant(preset, member: member.id, target: target)
            }
        }
        .confirmationDialog(
            removingMember.map { MeshGrants.Text.named(MeshGrants.Text.removeTitle, $0.name) } ?? "",
            isPresented: Binding(get: { removingMember != nil }, set: { if !$0 { removingMember = nil } }),
            presenting: removingMember
        ) { member in
            Button(MeshGrants.Text.removeConfirm, role: .destructive) {
                removingMember = nil
                Task { await remove(member, recoveryKey: nil) }
            }
            Button("Cancel", role: .cancel) { removingMember = nil }
        } message: { member in
            Text(MeshGrants.Text.named(MeshGrants.Text.removeMessage, member.name))
        }
        .alert(
            recoveringMember.map { MeshGrants.Text.named(MeshGrants.Text.recoveryTitle, $0.name) } ?? "",
            isPresented: Binding(get: { recoveringMember != nil }, set: { if !$0 { recoveringMember = nil } }),
            presenting: recoveringMember
        ) { member in
            SecureField(MeshGrants.Text.recoveryField, text: $recoveryKey)
            Button(MeshGrants.Text.recoveryConfirm, role: .destructive) {
                let key = recoveryKey.trimmingCharacters(in: .whitespacesAndNewlines)
                recoveryKey = ""
                recoveringMember = nil
                Task { await remove(member, recoveryKey: key) }
            }
            .disabled(recoveryKey.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            Button("Cancel", role: .cancel) {
                recoveryKey = ""
                recoveringMember = nil
            }
        } message: { member in
            Text(MeshGrants.Text.named(MeshGrants.Text.recoveryMessage, member.name))
        }
        .sheet(isPresented: $inviting) {
            MeshInviteSheet { await appState.meshDeviceInvite() }
        }
        .sheet(item: $approving) { row in
            MeshApproveSheet(row: row, targets: admin.targets(excluding: row.memberId)) { preset, target in
                adminFailure = await appState.meshApproveDevice(row.memberId, preset: preset, target: target)
            }
        }
        .confirmationDialog(
            refusing.map { MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.refuseTitle, name: $0.name) } ?? "",
            isPresented: Binding(get: { refusing != nil }, set: { if !$0 { refusing = nil } }),
            presenting: refusing
        ) { row in
            Button(MeshDeviceJoin.Text.refuseConfirm, role: .destructive) {
                refusing = nil
                Task { adminFailure = await appState.meshRefuseDevice(row.memberId) }
            }
            Button("Cancel", role: .cancel) { refusing = nil }
        } message: { row in
            Text(MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.refuseMessage, name: row.name))
        }
        .confirmationDialog(
            computerAction.map { MeshGrants.Text.named($0.update ? MeshGrants.Text.updateTitle : MeshGrants.Text.restartTitle, $0.member.name) } ?? "",
            isPresented: Binding(get: { computerAction != nil }, set: { if !$0 { computerAction = nil } }),
            presenting: computerAction
        ) { action in
            Button(action.update ? MeshGrants.Text.updateConfirm : MeshGrants.Text.restartConfirm) {
                computerAction = nil
                let id = action.member.id
                Task {
                    adminFailure = await appState.meshComputerAction(
                        action.update ? .meshUpdate(member: id) : .meshRestart(member: id))
                }
            }
            Button("Cancel", role: .cancel) { computerAction = nil }
        } message: { action in
            Text(MeshGrants.Text.named(
                action.update ? MeshGrants.Text.updateMessage : MeshGrants.Text.restartMessage, action.member.name))
        }
        .confirmationDialog(
            revoking.map { MeshGrants.Text.revoke($0.grant, member: $0.member).title } ?? "",
            isPresented: Binding(get: { revoking != nil }, set: { if !$0 { revoking = nil } }),
            presenting: revoking
        ) { revoke in
            Button(MeshGrants.Text.revokeGrantConfirm, role: .destructive) {
                revoking = nil
                Task { adminFailure = await appState.meshUngrant(revoke.grant.ungrant, memberName: revoke.member) }
            }
            Button("Cancel", role: .cancel) { revoking = nil }
        } message: { revoke in
            Text(MeshGrants.Text.revoke(revoke.grant, member: revoke.member).message)
        }
    }

    /// Remove from Mesh…: an admin member asks for the paper key, then retries with it.
    private func remove(_ member: MeshDeviceCatalog.RosterMember, recoveryKey: String?) async {
        switch await appState.meshRemoveMember(member.id, recoveryKey: recoveryKey) {
        case .removed: adminFailure = nil
        case .needsRecoveryKey: recoveringMember = member
        case .failed(let message): adminFailure = message
        }
    }

    /// The computer whose Restart Daemon… or Update… is being confirmed (C51).
    private struct ComputerAction {
        let member: MeshDeviceCatalog.RosterMember
        let update: Bool
    }

    /// The grant whose Revoke… is being confirmed, and its member's name.
    private struct RevokingGrant {
        let grant: MeshGrants.MemberGrant
        let member: String
    }

    /// The phone and tablet joins waiting for an admin (C46): Approve… and Refuse… on an admin.
    @ViewBuilder private var pendingJoins: some View {
        let rows = MeshDeviceJoin.rows(
            appState.meshPendingDevices, thisMember: admin.thisMember, names: admin.names)
        if !rows.isEmpty {
            Divider()
            Text(MeshDeviceJoin.Text.pendingHeader).font(.headline)
            if !admin.isAdmin {
                Text(MeshDeviceJoin.Text.pendingNotAdmin).font(.caption).foregroundStyle(.secondary)
            }
            ForEach(rows) { row in
                HStack(alignment: .top, spacing: 10) {
                    Image(systemName: "iphone").foregroundStyle(.secondary).frame(width: 20)
                    VStack(alignment: .leading, spacing: 3) {
                        HStack(spacing: 6) {
                            Text(row.name).lineLimit(1)
                            Text(row.fingerprint).font(.system(.caption, design: .monospaced))
                                .foregroundStyle(.secondary).textSelection(.enabled)
                        }
                        Text(MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.usedAt, time: MeshDeviceJoin.time(row.at))
                            + (row.via.map { " \u{00B7} " + MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.via, computer: $0) }
                                ?? ""))
                            .font(.caption).foregroundStyle(.secondary)
                        if admin.isAdmin {
                            HStack(spacing: 8) {
                                Button(MeshDeviceJoin.Text.approve) { approving = row }
                                Button(MeshDeviceJoin.Text.refuse, role: .destructive) { refusing = row }
                            }
                            .controlSize(.small)
                        }
                    }
                }
                .accessibilityIdentifier("devices-mesh-pending-\(row.memberId)")
            }
        }
    }

    /// Under a member's row: on an admin its grants, then Grant… and Remove from Mesh…; on a
    /// computer (`offline` given) also Restart Daemon… and Update… while online, Wake while
    /// offline (C51), shown to any computer whose grants on it allow them (MESH-ADMIN).
    @ViewBuilder private func adminControls(memberId: String?, offline: Bool? = nil) -> some View {
        if let memberId, memberId == admin.thisMember, admin.isAdmin, let member = admin.member(memberId) {
            // This machine: an admin renames it too (MESH-NAME).
            Button(MeshGrants.Text.rename) { renaming = member }
                .controlSize(.small)
                .accessibilityIdentifier("devices-mesh-rename-this")
        } else if let memberId, memberId != admin.thisMember, let member = admin.member(memberId) {
            let actions = computerActions(memberId: memberId, offline: offline)
            if admin.isAdmin {
                ForEach(Array(admin.grants(of: memberId).enumerated()), id: \.offset) { _, grant in
                    HStack(spacing: 6) {
                        Text(MeshAdminActions.describe(grant)).font(.caption).foregroundStyle(.secondary)
                        Button(MeshGrants.Text.revokeGrant, role: .destructive) {
                            revoking = RevokingGrant(grant: grant, member: member.name)
                        }
                        .controlSize(.small)
                    }
                }
            }
            if admin.isAdmin || !actions.isEmpty {
                HStack(spacing: 8) {
                    if actions.contains(.wake) {
                        Button(MeshGrants.Text.wake) {
                            Task { adminFailure = await appState.meshComputerAction(.meshWake(member: memberId)) }
                        }
                    }
                    if actions.contains(.restart) {
                        Button(MeshGrants.Text.restart) { computerAction = ComputerAction(member: member, update: false) }
                    }
                    if actions.contains(.update) {
                        Button(MeshGrants.Text.update) { computerAction = ComputerAction(member: member, update: true) }
                    }
                    if admin.isAdmin {
                        if offline != nil {
                            Button(MeshGrants.Text.rename) { renaming = member }
                        }
                        Button(MeshGrants.Text.grant) { granting = member }
                        Button(MeshGrants.Text.remove, role: .destructive) { removingMember = member }
                    }
                }
                .controlSize(.small)
            }
        }
    }

    private enum ComputerActionKind { case restart, update, wake }

    /// The computer actions this computer may take on `memberId`: an admin all of them, any other
    /// what its effective grants allow on the whole computer (a hint; the target decides).
    private func computerActions(memberId: String, offline: Bool?) -> Set<ComputerActionKind> {
        guard let offline else { return [] }
        let grants = appState.machines.first { $0.machine.meshMemberId == memberId }?.meshGrants
        let allows = { (op: String) in admin.isAdmin || grants?.allowsOnComputer(op) == true }
        if offline { return allows("wake") ? [.wake] : [] }
        var kinds: Set<ComputerActionKind> = []
        if allows("daemon_restart") { kinds.insert(.restart) }
        if allows("daemon_update") { kinds.insert(.update) }
        return kinds
    }

    private func computerRow(_ row: MeshDeviceCatalog.ComputerRow) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "desktopcomputer")
                .foregroundStyle(row.source == .this ? Color.accentColor : .secondary)
                .frame(width: 20)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(row.name).lineLimit(1)
                    if let state = MeshDeviceText.state(row) {
                        Text(state).font(.caption)
                            .foregroundStyle(row.offline ? Color.red : row.state == .error ? .orange : .secondary)
                    }
                }
                if let problem = MeshDeviceText.problem(row) {
                    Text(problem).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                let details = MeshDeviceText.details(row)
                if !details.isEmpty {
                    Text(details.joined(separator: " · ")).font(.caption).foregroundStyle(.secondary)
                }
                if let tried = MeshDeviceText.tried(row) {
                    Text(tried).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                if let membership = MeshDeviceText.membership(admin: row.admin, certNotAfter: row.certNotAfter) {
                    Text(membership).font(.caption).foregroundStyle(.secondary)
                }
                if let member = row.memberId {
                    Text(MeshDeviceText.label(name: row.name, memberId: member))
                        .font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                        .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                }
                if let host = row.sshHost {
                    Text("Also added over SSH as \(host)").font(.caption).foregroundStyle(.secondary)
                }
                adminControls(memberId: row.memberId, offline: row.offline)
                if row.source != .this, let machine = appState.machines.first(where: {
                    $0.machine.meshMemberId != nil && $0.machine.meshMemberId == row.memberId
                }) {
                    MachineHomeButton(machine: machine)
                }
            }
            Spacer()
            if let member = row.memberId, let ssh = mergedSSH[member] {
                Button("Remove SSH entry…", role: .destructive) { removing = ssh }
            }
        }
    }

    private func deviceRow(_ row: MeshDeviceCatalog.DeviceRow) -> some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: "iphone").foregroundStyle(.secondary).frame(width: 20)
            VStack(alignment: .leading, spacing: 3) {
                Text(row.name).lineLimit(1)
                if let membership = MeshDeviceText.membership(admin: row.admin, certNotAfter: row.certNotAfter) {
                    Text(membership).font(.caption).foregroundStyle(.secondary)
                }
                if let member = row.memberId {
                    Text(MeshDeviceText.label(name: row.name, memberId: member))
                        .font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                        .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                    // Its sessions on this computer (C45, ruling 33); a revoke ends them within 1 s.
                    ForEach(MeshDeviceJoin.sessionLines(appState.meshDeviceSessions, member: member)) { line in
                        Text(MeshDeviceJoin.Text.fill(line.text, time: MeshDeviceJoin.time(line.since)))
                            .font(.caption).foregroundStyle(.secondary)
                            .accessibilityIdentifier("devices-mesh-session-\(line.session)")
                    }
                }
                adminControls(memberId: row.memberId)
            }
        }
    }
}

extension MeshDeviceCatalog.RosterMember: Identifiable {}

/// What Devices' admin actions need from the roster (C44): whether this computer is an admin,
/// each member's grants, and the computers a grant can be on.
struct MeshAdminActions {
    let roster: MeshRoster

    var isAdmin: Bool { roster.isAdmin }
    var thisMember: String? { roster.thisMember }

    func member(_ id: String) -> MeshDeviceCatalog.RosterMember? {
        roster.members.first { $0.id == id }
    }

    func grants(of member: String) -> [MeshGrants.MemberGrant] {
        let names = Dictionary(roster.members.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
        return MeshGrants.memberGrants(roster.grants, member: member, names: names)
    }

    /// Every computer, then each roster computer other than the member.
    func targets(for member: MeshDeviceCatalog.RosterMember) -> [(id: String, name: String)] {
        targets(excluding: member.id)
    }

    /// Every computer, then each roster computer still in the mesh other than `memberId`.
    func targets(excluding memberId: String) -> [(id: String, name: String)] {
        [("*computers", MeshGrants.Text.everyComputer)]
            + roster.members.filter { $0.kind == "computer" && $0.id != memberId && !roster.revoked.contains($0.id) }
            .map { ($0.id, $0.name) }
    }

    /// Each roster member's name, by ID.
    var names: [String: String] {
        Dictionary(roster.members.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    /// "Control on Every computer", with its projects and end when it has them.
    static func describe(_ grant: MeshGrants.MemberGrant) -> String {
        var text = "\(grant.label) on \(grant.to)"
        if let projects = grant.projects { text += " (\(projects.joined(separator: ", ")))" }
        if let end = grant.expiresAt {
            text += ", until " + Date(timeIntervalSince1970: TimeInterval(end)).formatted(date: .abbreviated, time: .omitted)
        }
        return text
    }
}

/// Grant a member a preset on one computer or every computer (C42).
private struct MeshGrantSheet: View {
    let member: MeshDeviceCatalog.RosterMember
    let targets: [(id: String, name: String)]
    let grant: (MeshGrants.Preset, String) async -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var preset: MeshGrants.Preset = .view
    @State private var target = "*computers"
    @State private var sending = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(MeshGrants.Text.named(MeshGrants.Text.grantTitle, member.name)).font(.headline)
            Picker("", selection: $preset) {
                ForEach(MeshGrants.Preset.allCases, id: \.self) { Text(MeshGrants.Text.preset($0)).tag($0) }
            }
            .pickerStyle(.radioGroup).labelsHidden()
            Picker(MeshGrants.Text.grantTarget, selection: $target) {
                ForEach(targets, id: \.id) { Text($0.name).tag($0.id) }
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(MeshGrants.Text.grant) {
                    sending = true
                    Task {
                        await grant(preset, target)
                        dismiss()
                    }
                }
                .keyboardShortcut(.defaultAction).disabled(sending)
            }
        }
        .padding(20)
        .frame(width: 400)
    }
}

/// Rename… (MESH-NAME): a new name for a machine, checked as you type as the daemon will check it
/// (`MeshNames.problem`); Rename is off until it passes or while it is the same name. The daemon's
/// refusal shows under the field, and the sheet stays open with the name typed.
private struct MeshRenameSheet: View {
    let member: MeshDeviceCatalog.RosterMember
    let roster: [(id: String, name: String)]
    /// Sends the rename: the daemon's refusal, or nil once it is signed.
    let rename: (String) async -> String?
    @Environment(\.dismiss) private var dismiss
    @State private var draft = ""
    @State private var sending = false
    @State private var refusal: String?

    private var trimmed: String { draft.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var problem: String? { MeshNames.problem(name: draft, member: member.id, roster: roster) }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(MeshGrants.Text.named(MeshGrants.Text.renameTitle, member.name)).font(.headline)
            Text(MeshGrants.Text.renameMessage).font(.callout).foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
            TextField(MeshGrants.Text.renameField, text: $draft)
                .textFieldStyle(.roundedBorder)
                .accessibilityIdentifier("devices-mesh-rename-field")
                .onSubmit(submit)
                .onChange(of: draft) { refusal = nil }
            if let problem, !trimmed.isEmpty {
                Text(problem).font(.caption).foregroundStyle(.red)
            } else if let refusal {
                Text(refusal).font(.caption).foregroundStyle(.red).textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(MeshGrants.Text.renameConfirm, action: submit)
                    .keyboardShortcut(.defaultAction)
                    .disabled(sending || problem != nil || trimmed == member.name)
            }
        }
        .padding(20)
        .frame(width: 400)
        .onAppear { draft = member.name }
    }

    private func submit() {
        guard !sending, problem == nil, trimmed != member.name else { return }
        sending = true
        let name = trimmed
        refusal = nil
        Task {
            let failure = await rename(name)
            sending = false
            if let failure { refusal = failure } else { dismiss() }
        }
    }
}

/// Add a phone or tablet (C46): this computer's single-use invite as a QR, until it expires.
private struct MeshInviteSheet: View {
    @State private var loader: AppState.MeshInviteLoader
    @Environment(\.dismiss) private var dismiss

    init(makeInvite: @escaping () async -> AppState.MeshInviteOutcome) {
        _loader = State(initialValue: AppState.MeshInviteLoader(makeInvite))
    }

    var body: some View {
        VStack(spacing: 14) {
            Text(MeshDeviceJoin.Text.inviteTitle).font(.headline)
            Text(MeshDeviceJoin.Text.inviteHelp).font(.callout).fixedSize(horizontal: false, vertical: true)
            switch loader.outcome {
            case nil:
                ProgressView()
            case .failure(let message)?:
                Text(message).foregroundStyle(.red).textSelection(.enabled)
            case .invite(let invite)?:
                TimelineView(.periodic(from: .now, by: 1)) { context in
                    if context.date.timeIntervalSince1970 >= TimeInterval(invite.expiresAt) {
                        Text(MeshDeviceJoin.Text.inviteExpired)
                    } else if let image = QRCodeImage.make(invite.payload) {
                        Image(nsImage: image).interpolation(.none).resizable().frame(width: 240, height: 240)
                            .padding(14).background(.white)
                            .accessibilityLabel("Mesh invite QR code")
                        Text(MeshDeviceJoin.Text.fill(
                            MeshDeviceJoin.Text.inviteExpires, time: MeshDeviceJoin.time(invite.expiresAt)))
                            .font(.callout).foregroundStyle(.secondary)
                    }
                }
            }
            HStack {
                Spacer()
                Button(MeshDeviceJoin.Text.inviteNew) { Task { await loader.load() } }
                Button(MeshDeviceJoin.Text.inviteDone) { dismiss() }.keyboardShortcut(.cancelAction)
            }
        }
        .multilineTextAlignment(.center)
        .padding(20)
        .frame(width: 380)
        .task { await loader.load() }
    }
}

/// Approve a pending phone or tablet (C46): compare the fingerprint the phone shows (ruling 28),
/// then pick a preset and where it applies (ruling 17).
private struct MeshApproveSheet: View {
    let row: MeshDeviceJoin.Row
    let targets: [(id: String, name: String)]
    let approve: (MeshGrants.Preset, String) async -> Void
    @Environment(\.dismiss) private var dismiss
    @State private var preset: MeshGrants.Preset = .manage
    @State private var target = "*computers"
    @State private var sending = false

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text(MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.approveTitle, name: row.name)).font(.headline)
            Text(row.fingerprint).font(.system(.title2, design: .monospaced)).textSelection(.enabled)
                .accessibilityIdentifier("mesh-approve-fingerprint")
            Text(MeshDeviceJoin.Text.fill(
                row.isMachine ? MeshDeviceJoin.Text.approveCompareMachine : MeshDeviceJoin.Text.approveCompare,
                fingerprint: row.fingerprint, time: MeshDeviceJoin.time(row.at)))
                .fixedSize(horizontal: false, vertical: true)
            if row.isMachine {
                Text(MeshDeviceJoin.Text.approveMachineAccess).fixedSize(horizontal: false, vertical: true)
                if row.returningAdmin {
                    Text(MeshDeviceJoin.Text.approveReturningAdmin).fixedSize(horizontal: false, vertical: true)
                }
            } else {
                Picker("", selection: $preset) {
                    ForEach(MeshGrants.Preset.allCases, id: \.self) { Text(MeshGrants.Text.preset($0)).tag($0) }
                }
                .pickerStyle(.radioGroup).labelsHidden()
                Picker(MeshGrants.Text.grantTarget, selection: $target) {
                    ForEach(targets, id: \.id) { Text($0.name).tag($0.id) }
                }
            }
            HStack {
                Spacer()
                Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
                Button(MeshDeviceJoin.Text.approveConfirm) {
                    sending = true
                    Task {
                        await approve(preset, target)
                        dismiss()
                    }
                }
                .keyboardShortcut(.defaultAction).disabled(sending)
            }
        }
        .padding(20)
        .frame(width: 420)
    }
}

/// Home on a computer's row (MESH-ONE), which the sidebar's Computers section used to hold:
/// the computer's newest Home session when one is open, else the launcher at its Home. Nil is
/// this Mac.
private struct MachineHomeButton: View {
    let machine: MachineState?
    @Environment(AppState.self) private var appState
    @Environment(SettingsState.self) private var settingsState

    var body: some View {
        Button("Home") {
            guard !appState.openNewestHomeSession(on: machine) else { return }
            MachineHomeLauncher.show(machine: machine, appState: appState, settings: settingsState)
        }
        .controlSize(.small)
        // The launcher needs the computer's daemon; an open session doesn't.
        .disabled(appState.newestHomeWorkspaceId(on: machine) == nil
            && machine.map { !$0.state.isDaemonRunning } ?? false)
        .accessibilityIdentifier("devices-home-\(machine?.machine.name ?? "local")")
    }
}

#endif
