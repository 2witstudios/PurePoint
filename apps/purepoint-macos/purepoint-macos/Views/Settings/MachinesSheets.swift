#if os(macOS)
import SwiftUI

// Machines & devices' dialogs on the Mac (V5, V8): adding and joining, approving, renaming, and what a
// phone or tablet may do.

/// The dialog `sheet` names.
struct MachinesSheetView: View {
    private typealias Words = MachinesPage.Words

    let sheet: MachinesSheet
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        switch sheet {
        case .invite(let kind):
            AddMemberSheet(
                kind: kind, page: page, inMesh: appState.meshRoster.thisMember != nil,
                keyWaiting: appState.unsavedRecoveryKey != nil)
        case .saveRecoveryKey:
            if let key = appState.unsavedRecoveryKey {
                SaveRecoveryKeySheet(recoveryKey: key, again: true) {
                    page.sheet = nil
                    appState.unsavedRecoveryKey = nil
                }
            }
        case .join:
            JoinMeshSheet()
        case .approve(let row):
            ApproveSheet(row: row, page: page) { await appState.meshAdminCheck() }
        case .makeAdmin(let member, let name):
            MakeAdminSheet(member: member, name: name, page: page) { await appState.meshAdminCheck(for: member) }
        case .rename(let member):
            RenameSheet(member: member)
        case .customize(let device):
            CustomizeSheet(device: device)
        case .chooseMachines(let device):
            ChooseMachinesSheet(device: device)
        case .removeAdmin(let member, let name):
            RecoveryKeySheet(
                title: MeshGrants.Text.named(MeshGrants.Text.recoveryTitle, name),
                message: MeshGrants.Text.named(MeshGrants.Text.recoveryMessage, name),
                confirm: MeshGrants.Text.recoveryConfirm, isDestructive: true,
                admins: appState.meshRoster.adminChoices(removing: member)
            ) { await page.removeAdmin(member, name: name, recoveryKey: $0, others: $1, appState: appState) }
        case .becomeAdmin(let use):
            let makers = appState.meshRoster.foundingNames
            RecoveryKeySheet(
                title: Words.text(use.title),
                message: Words.text(use.text, admins: makers.isEmpty ? "an admin machine" : makers),
                confirm: use.confirm, admins: appState.meshRoster.adminChoices(removing: nil)
            ) { await page.becomeAdmin(recoveryKey: $0, others: $1, use: use, appState: appState) }
        case .connectionLog(let machine):
            MachineConnectionLogView(machine: machine) { dismiss() }
        }
    }
}

// MARK: - Shared pieces

/// Why a dialog's request was refused, under its fields.
private struct SheetFailure: View {
    let message: String?

    var body: some View {
        if let message {
            Text(message).foregroundStyle(Color(nsColor: Theme.sidebarErrorText)).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .accessibilityIdentifier("machines-sheet-failure")
                .onChange(of: message, initial: true) { announce(message) }
        }
    }
}

/// A code or key to read or copy.
private struct SheetCode: View {
    let code: String
    var identifier: String

    var body: some View {
        Text(code).font(.system(size: 12.5, design: .monospaced)).textSelection(.enabled)
            .fixedSize(horizontal: false, vertical: true)
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(12)
            .background(Color(nsColor: Theme.sidebarChip), in: RoundedRectangle(cornerRadius: 8))
            .accessibilityIdentifier(identifier)
    }
}

private extension Text {
    /// A dialog's explanation, wrapped.
    func sheetText() -> some View {
        foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    }
}

/// Says `message`, which appeared away from the focus, to VoiceOver.
@MainActor private func announce(_ message: String) {
    AccessibilityNotification.Announcement(message).post()
}

/// Runs `action`, except for a key held down: it would confirm again whatever its first press led to.
@MainActor private func unlessHeld(_ action: () -> Void) {
    if let event = NSApp.currentEvent, event.type == .keyDown, event.isARepeat { return }
    action()
}

private extension Set {
    /// Puts `element` in or takes it out, as a checkbox does.
    mutating func set(_ element: Element, _ on: Bool) {
        if on { insert(element) } else { remove(element) }
    }
}

// MARK: - Adding

/// Add a machine, or a phone or tablet. Outside a mesh it makes one first, and shows its recovery
/// key until it is saved; then the code.
private struct AddMemberSheet: View {
    let kind: DaemonRequest.MeshInviteKind
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState

    @State private var inMesh: Bool
    /// The key was already waiting when this opened.
    @State private var again: Bool

    init(kind: DaemonRequest.MeshInviteKind, page: MachinesPageModel, inMesh: Bool, keyWaiting: Bool) {
        self.kind = kind
        self.page = page
        // The roster says so before the recovery key is saved, so only saving it moves this on.
        _inMesh = State(initialValue: inMesh)
        _again = State(initialValue: keyWaiting)
    }

    var body: some View {
        switch MachinesPage.addStep(unsavedKey: appState.unsavedRecoveryKey, inMesh: inMesh) {
        case .create:
            CreateMeshSheet { page.sheet = .join }
        case .saveKey(let key):
            SaveRecoveryKeySheet(recoveryKey: key, again: again) {
                inMesh = true
                appState.unsavedRecoveryKey = nil
            }
        case .invite:
            InviteSheet(kind: kind, page: page, waiting: appState.pendingJoins) { await appState.meshInvite(for: kind) }
        }
    }
}

private struct CreateMeshSheet: View {
    /// Join the mesh another machine already has, instead of making one.
    let join: () -> Void
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var creating = false
    @State private var failure: String?

    var body: some View {
        SettingsSheet(title: "Connect your machines and devices") {
            Text("PurePoint first makes your mesh: a private network of your own machines, phones and tablets. This Mac becomes its admin, and approves everything that joins.")
                .sheetText()
            Text(MachinesPage.Words.createElsewhere).sheetText()
            Button(MachinesPage.Words.firstJoinTitle, action: join).buttonStyle(SettingsButtonStyle()).disabled(creating)
                .accessibilityIdentifier("machines-create-join")
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).disabled(creating)
            Button("Continue", action: create).keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(creating)
        }
        .interactiveDismissDisabled(creating)
    }

    private func create() {
        creating = true
        failure = nil
        Task {
            failure = await appState.meshCreate()
            creating = false
        }
    }
}

/// The recovery key, shown once: it can't be closed until the person says they saved it.
private struct SaveRecoveryKeySheet: View {
    let recoveryKey: String
    /// Shown before, or missed, and never confirmed as saved.
    let again: Bool
    let done: () -> Void
    @State private var saved = false

    var body: some View {
        SettingsSheet(title: MachinesPage.Words.recoveryKeyTitle) {
            if again { SettingsNotice(title: MachinesPage.Words.recoveryKeyAgain, tone: .warn) }
            Text(MachinesPage.Words.text(MachinesPage.Words.recoveryKeyWhy)).sheetText()
            SheetCode(code: recoveryKey, identifier: "machines-recovery-key")
            SettingsCopyButton(label: "Copy Key", text: recoveryKey)
            Toggle("I've saved the recovery key", isOn: $saved)
        } buttons: {
            Button("Continue", action: done).keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(!saved)
        }
        .interactiveDismissDisabled()
        .background(QuitAsksHere())
    }
}

/// A sheet blocks quitting without a word; this lets the app's own warning ask instead.
private struct QuitAsksHere: NSViewRepresentable {
    private final class Probe: NSView {
        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            window?.preventsApplicationTerminationWhenModal = false
        }
    }

    func makeNSView(context: Context) -> NSView { Probe() }
    func updateNSView(_ view: NSView, context: Context) {}
}

/// A single-use code until it expires: a QR for a phone or tablet, text for a machine. An admin then
/// approves the join, here when this Mac is one.
private struct InviteSheet: View {
    let kind: DaemonRequest.MeshInviteKind
    let page: MachinesPageModel
    /// The joins this code didn't bring: those already waiting when it was made.
    @State private var earlier: Set<String>
    @State private var loader: AppState.MeshInviteLoader
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss

    init(
        kind: DaemonRequest.MeshInviteKind, page: MachinesPageModel, waiting: [MeshDeviceJoin.Row],
        makeInvite: @escaping () async -> AppState.MeshInviteOutcome
    ) {
        self.kind = kind
        self.page = page
        _earlier = State(initialValue: Set(waiting.map(\.memberId)))
        _loader = State(initialValue: AppState.MeshInviteLoader(makeInvite))
    }

    private var arrived: MeshDeviceJoin.Row? {
        MeshDeviceJoin.arrived(appState.pendingJoins, machine: kind == .computer, earlier: earlier)
    }

    /// Why the join that arrived has no Approve… here.
    private var blocked: String? {
        let roster = appState.meshRoster
        return roster.isAdmin ? arrived.flatMap(roster.approvalBlocked) : MeshDeviceJoin.Text.pendingNotAdmin
    }

    var body: some View {
        SettingsSheet(title: kind == .device ? MeshDeviceJoin.Text.inviteTitle : "Add a machine", width: 460) {
            if let arrived {
                SettingsNotice(
                    title: MachinesPage.Words.text(MachinesPage.Words.joinArrived, name: arrived.name),
                    text: arrived.fingerprint, tone: .ok)
                if let blocked { Text(blocked).foregroundStyle(MachinesPage.Tone.warn.color).fixedSize(horizontal: false, vertical: true) }
            }
            if kind == .device {
                Text(MeshDeviceJoin.Text.inviteHelp).sheetText()
            } else {
                steps
            }
            invite
        } buttons: {
            // Also for one more, while the last waits for its approval.
            Button(MeshDeviceJoin.Text.inviteNew) {
                earlier.formUnion(appState.pendingJoins.map(\.memberId))
                Task { await loader.load() }
            }
            .disabled(loader.outcome == nil)
            Button(MeshDeviceJoin.Text.inviteDone) { dismiss() }.keyboardShortcut(.cancelAction)
            if let arrived, blocked == nil {
                Button(MeshDeviceJoin.Text.approve) { page.sheet = .approve(arrived) }
                    .keyboardShortcut(.defaultAction).buttonStyle(SettingsButtonStyle(kind: .primary))
            }
        }
        .task { await loader.load() }
    }

    private var steps: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("1. Install PurePoint on the other machine.").sheetText()
            Text("2. There, open Settings › Machines & devices, choose Join a mesh and paste this code. On a server, run the command instead.")
                .sheetText()
            Text("3. " + appState.meshRoster.approveStep).sheetText()
        }
    }

    @ViewBuilder private var invite: some View {
        switch loader.outcome {
        case nil:
            ProgressView().controlSize(.small).frame(maxWidth: .infinity)
        case .failure(let message)?:
            SheetFailure(message: message)
        case .invite(let invite)?:
            TimelineView(.periodic(from: .now, by: 1)) { context in
                if context.date.timeIntervalSince1970 >= TimeInterval(invite.expiresAt) {
                    Text(MeshDeviceJoin.Text.inviteExpired).sheetText()
                } else {
                    VStack(alignment: kind == .device ? .center : .leading, spacing: 10) {
                        code(invite.payload)
                        Text(MeshDeviceJoin.Text.fill(
                            MeshDeviceJoin.Text.inviteExpires, time: MeshDeviceJoin.time(invite.expiresAt)))
                            .font(.system(size: 11)).foregroundStyle(.secondary)
                    }
                    .frame(maxWidth: .infinity)
                }
            }
        }
    }

    @ViewBuilder private func code(_ payload: String) -> some View {
        if kind == .computer {
            SheetCode(code: payload, identifier: "machines-invite-code")
            HStack(spacing: 8) {
                SettingsCopyButton(label: "Copy Code", text: payload)
                SettingsCopyButton(label: "Copy Command", text: "pu mesh join \(payload)")
            }
        } else if let image = QRCodeImage.make(payload) {
            Image(nsImage: image).interpolation(.none).resizable().frame(width: 240, height: 240)
                .padding(14).background(.white, in: RoundedRectangle(cornerRadius: 10))
                .accessibilityLabel("QR code to scan with the phone or tablet")
        }
    }
}

// MARK: - Joining

/// Join a mesh: this Mac takes a code from a machine already in it.
private struct JoinMeshSheet: View {
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var pasted = ""
    @State private var joining = false
    @State private var failure: String?

    private var code: String { MachinesPage.joinCode(from: pasted) }

    var body: some View {
        SettingsSheet(title: "Join a mesh") {
            Text(MachinesPage.Words.joinSheetText)
                .sheetText()
            TextField("Code", text: $pasted, axis: .vertical)
                .textFieldStyle(.roundedBorder).font(.system(size: 12.5, design: .monospaced)).lineLimit(2...5)
                .disabled(joining)
                .onChange(of: pasted) { failure = nil }
                .accessibilityIdentifier("machines-join-code")
            Text(MachinesPage.Words.text(MachinesPage.Words.joinSheetAccess)).sheetText()
            Text(MachinesPage.Words.text(MachinesPage.Words.joinSheetOldKey)).sheetText()
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).disabled(joining)
            Button(joining ? MachinesPage.Words.joinWorking : "Join", action: join).keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(joining || code.isEmpty)
        }
        .interactiveDismissDisabled(joining)
    }

    private func join() {
        joining = true
        failure = nil
        Task {
            failure = await appState.meshJoin(code: code)
            joining = false
            if failure == nil { dismiss() }
        }
    }
}

/// Approve…: compare the characters, then, for a phone or tablet, what it may do and where, or for a
/// machine, which is a full member (V5.1), whether it becomes an admin too. It stays open until the
/// daemon answers: a refusal means nobody joined, so it can be tried again.
private struct ApproveSheet: View {
    private typealias Words = MachinesPage.Words
    let row: MeshDeviceJoin.Row
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var preset = MeshGrants.Preset.manage
    @State private var target = MachinesPage.everyMachine
    @State private var wantsAdmin = false
    @State private var check: MeshAdminCheck
    @State private var sending = false
    @State private var failure: String?

    init(row: MeshDeviceJoin.Row, page: MachinesPageModel, ask: @escaping () async -> MeshRoster.InTheWay) {
        self.row = row
        self.page = page
        _check = State(initialValue: MeshAdminCheck(ask))
    }

    private var approval: JoinApproval {
        JoinApproval(row: row, founding: appState.meshRoster.founding, wantsAdmin: wantsAdmin, found: check.found)
    }
    private var canSend: Bool { approval.canSend(busy: sending || check.pause.isOn) }

    var body: some View {
        SettingsSheet(title: MeshDeviceJoin.Text.fill(MeshDeviceJoin.Text.approveTitle, name: row.name)) {
            Text(row.fingerprint).font(.system(size: 24, weight: .semibold, design: .monospaced)).textSelection(.enabled)
                .accessibilityIdentifier("mesh-approve-fingerprint")
            Text(MeshDeviceJoin.Text.fill(
                row.isMachine ? MeshDeviceJoin.Text.approveCompareMachine : MeshDeviceJoin.Text.approveCompare,
                fingerprint: row.fingerprint, time: MeshDeviceJoin.time(row.at)))
                .sheetText()
            if row.isMachine {
                Text(MeshDeviceJoin.Text.approveMachineAccess).sheetText()
                if row.returningAdmin {
                    SettingsNotice(title: MeshDeviceJoin.Text.approveReturningAdmin, tone: .warn)
                } else {
                    adminChoice
                }
            } else {
                PresetChoices(selection: $preset)
                Picker("Which machines", selection: $target) {
                    Text(MeshGrants.Text.everyComputer).tag(MachinesPage.everyMachine)
                    ForEach(appState.meshRoster.current.filter { $0.kind == "computer" }, id: \.id) {
                        Text($0.name).tag($0.id)
                    }
                }
            }
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).disabled(sending)
            Button(confirm) { unlessHeld(approve) }.keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .disabled(!canSend)
        }
        .interactiveDismissDisabled(sending)
        // This Mac may become one that can make admins while the dialog is open.
        .task(id: approval.canChoose) { if approval.canChoose { await check.run() } }
    }

    private var confirm: String {
        if sending { return Words.approveWorking }
        return approval.anyway ? Words.adminApproveAnyway : MeshDeviceJoin.Text.approveConfirm
    }

    @ViewBuilder private var adminChoice: some View {
        let makers = appState.meshRoster.foundingNames
        if approval.canChoose {
            Toggle(isOn: Binding(get: { approval.admin }, set: { wantsAdmin = $0 })) {
                VStack(alignment: .leading, spacing: 2) {
                    Text(Words.text(Words.adminApprove, name: row.name))
                    Text(Words.adminApproveText).font(.system(size: 11)).foregroundStyle(.secondary)
                }
                .fixedSize(horizontal: false, vertical: true)
            }
            .disabled(sending || check.isBlocked)
            .accessibilityIdentifier("machines-approve-admin")
            if approval.admin || check.isBlocked { AdminCheckNotes(check: check, busy: sending) }
        } else if row.needsUpdate {
            Text(Words.adminApproveUpdate).sheetText()
        } else if !makers.isEmpty {
            Text(Words.text(Words.adminApproveElsewhere, admins: makers)).sheetText()
        }
    }

    private func approve() {
        guard canSend else { return }
        let approval = approval
        sending = true
        failure = nil
        Task {
            let refusal = await page.approve(
                row, preset: preset, target: target, admin: approval.admin, anyway: approval.anyway, appState: appState)
            sending = false
            switch refusal {
            case nil: dismiss()
            case .machines(let machines)?: check.show(machines)
            case .line(let line)?:
                failure = line
                // The machines may have changed, and going ahead anyway was meant for those listed.
                if self.approval.canChoose { await check.run() }
            }
        }
    }
}

// MARK: - Making an admin

/// What a check for machines that would miss a new admin found, with Check Again; nothing once every
/// machine answered well.
private struct AdminCheckNotes: View {
    private typealias Words = MachinesPage.Words
    let check: MeshAdminCheck
    let busy: Bool

    var body: some View {
        Group { notes }
            .onChange(of: check.found, initial: true) {
                let said = check.found.map(sentences) ?? []
                if !said.isEmpty { announce(said.map(\.words).joined(separator: " ")) }
            }
    }

    /// What was found, a sentence each.
    private func sentences(_ found: MeshRoster.InTheWay) -> [(words: String, tone: MachinesPage.Tone)] {
        func words(_ words: String, _ names: [String]) -> String {
            Words.text(words, names: MeshNameList.joined(names, .and))
        }
        return (found.needsUpdate.isEmpty ? [] : [(words(Words.adminNeedsUpdate, found.needsUpdate), .error)])
            + (found.newAdmin.map { [(words(Words.adminNotThere, [$0]), .error)] } ?? [])
            + (found.unreachable.isEmpty ? [] : [(words(Words.adminUnreachable, found.unreachable), .warn)])
    }

    @ViewBuilder private var notes: some View {
        if let found = check.found {
            if !found.isEmpty {
                VStack(alignment: .leading, spacing: 8) {
                    ForEach(sentences(found), id: \.words) { SettingsNotice(title: $0.words, tone: $0.tone) }
                    Button(Words.adminCheckAgain) { Task { await check.run() } }
                        .buttonStyle(SettingsButtonStyle()).disabled(busy)
                        .accessibilityIdentifier("machines-check-again")
                }
            }
        } else {
            HStack(spacing: 8) {
                ProgressView().controlSize(.small)
                Text(Words.adminChecking).sheetText()
            }
            .accessibilityElement(children: .combine)
        }
    }
}

/// Make Admin… on a machine's page. It stays open until the daemon made it one, or says why not.
private struct MakeAdminSheet: View {
    private typealias Words = MachinesPage.Words
    let member: String
    let name: String
    let page: MachinesPageModel
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var check: MeshAdminCheck
    @State private var sending = false
    @State private var failure: String?

    init(member: String, name: String, page: MachinesPageModel, ask: @escaping () async -> MeshRoster.InTheWay) {
        self.member = member
        self.name = name
        self.page = page
        _check = State(initialValue: MeshAdminCheck(ask))
    }

    private var confirm: String {
        if sending { return Words.adminWorking }
        return check.needsAnyway ? Words.adminAnyway : Words.adminConfirm
    }

    var body: some View {
        SettingsSheet(title: Words.text(Words.adminMakeTitle, name: name)) {
            Text(Words.text(Words.adminMakeText, name: name)).sheetText()
            // Their version isn't known here.
            if appState.meshRoster.current.contains(where: { $0.kind == "device" }) {
                Text(Words.adminMakeDevices).sheetText()
            }
            AdminCheckNotes(check: check, busy: sending)
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).disabled(sending)
            Button(confirm) { unlessHeld(make) }.keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .disabled(sending || !check.canMake)
        }
        .interactiveDismissDisabled(sending)
        .task { await check.run() }
    }

    private func make() {
        guard !sending, check.canMake else { return }
        let anyway = check.needsAnyway
        sending = true
        failure = nil
        Task {
            let refusal = await page.makeAdmin(member, name: name, anyway: anyway, appState: appState)
            sending = false
            switch refusal {
            case nil: dismiss()
            case .machines(let machines)?: check.show(machines)
            case .line(let line)?:
                failure = line
                // The machines may have changed, and going ahead anyway was meant for those listed.
                await check.run()
            }
        }
    }
}

/// View, Control or Full access, each with what it means.
private struct PresetChoices: View {
    @Binding var selection: MeshGrants.Preset

    var body: some View {
        Picker("", selection: $selection) {
            ForEach(MeshGrants.Preset.allCases, id: \.self) { preset in
                Text("\(preset.title): \(MachinesPage.help(preset))").tag(preset)
            }
        }
        .pickerStyle(.radioGroup).labelsHidden()
        .accessibilityLabel("What it can do")
    }
}

// MARK: - Changing

/// Rename…: a new name for a machine, checked as you type as the daemon will check it
/// (`MeshNames.problem`); the daemon's refusal shows under the field, with the name still typed.
private struct RenameSheet: View {
    let member: String
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var draft: String?
    @State private var sending = false
    @State private var refusal: String?

    private var current: String { appState.meshRoster.name(of: member) }
    private var name: String { (draft ?? current).trimmingCharacters(in: .whitespacesAndNewlines) }
    private var problem: String? {
        MeshNames.problem(name: name, member: member, roster: appState.meshRoster.members.map { (id: $0.id, name: $0.name) })
    }

    var body: some View {
        SettingsSheet(title: MeshGrants.Text.named(MeshGrants.Text.renameTitle, current)) {
            Text(MeshGrants.Text.renameMessage).sheetText()
            TextField(MeshGrants.Text.renameField, text: Binding(get: { draft ?? current }, set: { draft = $0 }))
                .textFieldStyle(.roundedBorder)
                .accessibilityIdentifier("machines-rename-field")
                .onSubmit(submit)
                .onChange(of: draft) { refusal = nil }
            SheetFailure(message: name.isEmpty ? nil : problem ?? refusal)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button(MeshGrants.Text.renameConfirm, action: submit).keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .disabled(sending || problem != nil || name == current)
        }
    }

    private func submit() {
        guard !sending, problem == nil, name != current else { return }
        sending = true
        Task {
            refusal = await appState.meshRename(member: member, name: name)
            sending = false
            if refusal == nil { dismiss() }
        }
    }
}

/// Customize…: the exact operations, for a device whose access no level describes.
private struct CustomizeSheet: View {
    let device: DeviceItem
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var ops: Set<String>
    @State private var sending = false
    @State private var failure: String?

    init(device: DeviceItem) {
        self.device = device
        _ops = State(initialValue: device.access.ops)
    }

    private var groups: [MachinesPage.OpGroup] { MachinesPage.customizeGroups(held: device.access.ops) }
    private var targets: [String] {
        device.access.targets.isEmpty ? [MachinesPage.everyMachine] : device.access.targets
    }
    /// Whether it differs between machines, or is limited to projects or a date, which saving ends.
    private var isMixed: Bool {
        held.contains { $0.projects != nil || $0.expiresAt != nil } || Set(held.map(\.ungrant.exact.ops)).count > 1
    }
    private var held: [MeshGrants.MemberGrant] {
        MeshGrants.memberGrants(
            appState.meshRoster.grants, member: device.id,
            names: Dictionary(appState.meshRoster.members.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
        )
    }

    var body: some View {
        SettingsSheet(title: "What \(device.name) can do", width: 520) {
            Text("Each is one thing PurePoint lets it ask for. Most people only need View, Control or Full access.").sheetText()
            if isMixed {
                SettingsNotice(
                    title: "Its access isn't the same everywhere now",
                    text: held.map(MachinesPage.describe).joined(separator: "\n")
                        + "\nSaving gives it what is checked here on each of these machines, with no limit.", tone: .warn)
            }
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(groups, id: \.name) { group in
                        VStack(alignment: .leading, spacing: 5) {
                            Text(group.name).font(.system(size: 12, weight: .semibold))
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: 200), alignment: .leading)], alignment: .leading, spacing: 5) {
                                ForEach(group.ops, id: \.self) { op in
                                    Toggle(isOn: allowed(op)) {
                                        Text(op).font(.system(size: 11.5, design: .monospaced)).lineLimit(1)
                                    }
                                }
                            }
                        }
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            .frame(height: 320)
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button("Save", action: save).keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary)).disabled(sending)
        }
    }

    private func allowed(_ op: String) -> Binding<Bool> {
        Binding(get: { ops.contains(op) }, set: { ops.set(op, $0) })
    }

    private func save() {
        sending = true
        Task {
            // In the list's order, so the same choice always signs the same grant.
            failure = await appState.meshSetAccess(
                device.id, ops: groups.flatMap(\.ops).filter(ops.contains), targets: targets)
            sending = false
            if failure == nil { dismiss() }
        }
    }
}

/// Which machines a phone or tablet may use: every one, later ones too, or a chosen few.
private struct ChooseMachinesSheet: View {
    let device: DeviceItem
    @Environment(AppState.self) private var appState
    @Environment(\.dismiss) private var dismiss
    @State private var every: Bool
    @State private var chosen: Set<String>
    @State private var sending = false
    @State private var failure: String?

    init(device: DeviceItem) {
        self.device = device
        let every = device.access.targets == [MachinesPage.everyMachine]
        _every = State(initialValue: every)
        _chosen = State(initialValue: every ? [] : Set(device.access.targets))
    }

    private var machines: [MeshDeviceCatalog.RosterMember] {
        appState.meshRoster.current.filter { $0.kind == "computer" }
    }

    var body: some View {
        SettingsSheet(title: "Which machines can \(device.name) use?") {
            Picker("", selection: $every) {
                Text("Every machine, and any you add later").tag(true)
                Text("Only these").tag(false)
            }
            .pickerStyle(.radioGroup).labelsHidden()
            VStack(alignment: .leading, spacing: 6) {
                ForEach(machines, id: \.id) { machine in
                    Toggle(machine.name, isOn: Binding(
                        get: { every || chosen.contains(machine.id) },
                        set: { chosen.set(machine.id, $0) }))
                }
            }
            .padding(.leading, 20)
            .disabled(every)
            if device.access.level == .custom {
                Text("Whatever it may do on any machine now, it may then do on each of these, with no project or date limit.").sheetText()
            }
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            Button("Save", action: save).keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: .primary))
                .disabled(sending || (!every && !machines.contains { chosen.contains($0.id) }))
        }
    }

    private func save() {
        sending = true
        let targets = every ? [MachinesPage.everyMachine] : machines.map(\.id).filter(chosen.contains)
        let ops = if case .preset(let preset) = device.access.level { preset.ops } else { device.access.ops.sorted() }
        Task {
            failure = await appState.meshSetAccess(device.id, ops: ops, targets: targets)
            sending = false
            if failure == nil { dismiss() }
        }
    }
}

/// Asks for the mesh's recovery key and says why one was refused. It lists every machine that stays an
/// admin, and the person can untick any but this Mac. When the admins changed meanwhile the key wasn't
/// used: it lists them again, with the key still typed in.
private struct RecoveryKeySheet: View {
    let title: String
    let message: String
    let confirm: String
    var isDestructive = false
    let submit: (String, MeshKeepAndDrop) async -> MeshRoster.RecoveryRefusal?
    @Environment(\.dismiss) private var dismiss
    @State private var key = ""
    /// The other admins as the person sees them, which is what is sent.
    @State private var staying: StayingAdmins
    /// The list just changed.
    @State private var pause = ConfirmPause()
    @State private var sending = false
    @State private var failure: String?

    init(
        title: String, message: String, confirm: String, isDestructive: Bool = false,
        admins: [MeshRoster.AdminChoice],
        submit: @escaping (String, MeshKeepAndDrop) async -> MeshRoster.RecoveryRefusal?
    ) {
        self.title = title
        self.message = message
        self.confirm = confirm
        self.isDestructive = isDestructive
        self.submit = submit
        _staying = State(initialValue: StayingAdmins(admins: admins))
    }

    private var canSend: Bool { staying.canSend(key: key, busy: sending || pause.isOn) }

    var body: some View {
        SettingsSheet(title: title) {
            Text(message).sheetText()
            SecureField(MeshGrants.Text.recoveryField, text: $key).textFieldStyle(.roundedBorder)
                // Never off, which would take the focus: what is typed while it is sent isn't sent.
                .onChange(of: key) { failure = nil }
                .accessibilityIdentifier("machines-recovery-field")
            if !staying.admins.isEmpty { StayingAdminsList(staying: $staying).disabled(sending) }
            SheetFailure(message: failure)
        } buttons: {
            Button("Cancel") { dismiss() }.keyboardShortcut(.cancelAction).disabled(sending)
            Button(sending ? MachinesPage.Words.recoveryWorking : confirm) { unlessHeld(send) }
                .keyboardShortcut(.defaultAction)
                .buttonStyle(SettingsButtonStyle(kind: isDestructive ? .destructive : .primary))
                .disabled(!canSend)
        }
        .interactiveDismissDisabled(sending)
    }

    private func send() {
        guard canSend else { return }
        let key = key.trimmingCharacters(in: .whitespacesAndNewlines)
        sending = true
        failure = nil
        Task {
            let refusal = await submit(key, staying.others)
            defer { sending = false }
            guard let refusal else { return dismiss() }
            failure = refusal.line
            if let now = refusal.admins {
                pause.start()
                staying.relist(now)
            }
        }
    }
}

/// Every machine that is still an admin once the recovery key is used, this Mac first.
private struct StayingAdminsList: View {
    private typealias Words = MachinesPage.Words
    @Binding var staying: StayingAdmins

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            VStack(alignment: .leading, spacing: 2) {
                Text(Words.keepTitle).font(.system(size: 12, weight: .semibold)).accessibilityAddTraits(.isHeader)
                Text(Words.keepText).font(.system(size: 11)).sheetText()
            }
            // The buttons stay on a small screen however many there are.
            if staying.admins.count > 5 {
                ScrollView { rows }.frame(height: 240)
            } else {
                rows
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("machines-staying-admins")
    }

    private var rows: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !staying.asksAboutHere {
                row(MachinesPage.thisMachine, Words.keepHere, isOn: .constant(true)).disabled(true)
            }
            ForEach(staying.admins) { admin in
                row(
                    admin.name, admin.note(isNew: staying.added.contains(admin.id)), warning: admin.warning,
                    isOn: Binding(
                        get: { !staying.dropped.contains(admin.id) }, set: { staying.dropped.set(admin.id, !$0) }))
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }

    private func row(_ name: String, _ note: String, warning: String? = nil, isOn: Binding<Bool>) -> some View {
        Toggle(isOn: isOn) {
            VStack(alignment: .leading, spacing: 2) {
                Text(name)
                Text(note).font(.system(size: 11)).foregroundStyle(.secondary)
                if let warning { Text(warning).font(.system(size: 11)) }
            }
            .fixedSize(horizontal: false, vertical: true)
        }
    }
}
#endif
