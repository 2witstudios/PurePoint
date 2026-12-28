import Foundation
import Observation

/// The mesh's computers as machines (C41) and Settings › Machines & devices over SubscribeMesh (C44), followed
/// for the app's lifetime. The Mac reads the roster from its daemon; the iPad has it in its own
/// membership and reaches the machines over its mesh session (`TabletMesh`).
extension AppState {
    /// The machines the roster adds: every computer other than this one, not revoked.
    func meshMachines() -> [Machine] {
        let computers = meshRoster.computers
        MeshMachines.register(meshRoster.members)
        return computers.map(MeshMachines.machine(for:))
    }

    /// Read the roster and follow SubscribeMesh for as long as the app runs (C44, R18: one daemon
    /// stream, no polling). Each snapshot, and an event for an unlisted member, reads the roster
    /// again, so a computer joining, leaving or this one leaving the mesh shows at once.
    func startMeshFollowing() {
        #if os(macOS)
        guard meshSubscription == nil else { return }
        let subscription = MeshSubscription()
        meshSubscription = subscription
        Task { [weak self] in await self?.refreshMeshRoster() }
        Task { [weak self] in
            await subscription.start { frame in
                self?.applyMeshFrame(frame)
            }
        }
        #else
        deviceMesh.onRoster = { [weak self] in self?.applyMembership() }
        deviceMesh.onGrants = { [weak self] in
            for state in self?.machines ?? [] { state.meshPolicyApplied() }
            // Said as each session opens too.
            self?.meshProjectOrder.read()
        }
        AppActivity.shared.onSuspend = { [weak self] in self?.deviceMesh.setForeground(false) }
        deviceMesh.start()
        #endif
    }

    #if os(iOS)
    /// The machines this iPad's membership lists, into the sidebar.
    private func applyMembership() {
        let membership = deviceMesh.membership.membership
        let roster = membership.map { membership in
            let admins = membership.admins
            return MeshRoster(
                thisMember: membership.memberID,
                members: membership.computers.map { computer in
                    MeshDeviceCatalog.RosterMember(
                        id: computer.id, kind: "computer", name: computer.name,
                        admin: admins.contains { $0.memberId == computer.id })
                },
                revoked: [], admins: admins)
        } ?? (deviceMesh.demo == nil ? .none : .demo)
        meshMemberNames = membership?.memberNames ?? [:]
        defer { meshProjectOrder.follow(membership?.hub) }
        let first = !meshRosterLoaded
        meshRosterLoaded = true
        guard first || roster != meshRoster else { return }
        let joined = !first && membership != nil && meshRoster.thisMember != membership?.memberID
        meshRoster = roster
        if joined { PushRegistrar.shared.refresh() }
        reloadMachines()
    }

    /// The mesh's project order, asked of the hub over this iPad's session.
    func hubProjectOrder() -> MeshProjectOrder {
        let order = MeshProjectOrder { request, hub in
            let client = DaemonEndpoint.machine(MeshMachines.uuid(memberId: hub)).makeClient()
            return try await ReplyDeadline.within(MeshMachineConnection.probeTimeout) { try await client.send(request) }
        }
        order.groups = { [weak self] in ProjectGrouping.groups(self?.projectCheckouts ?? [], order: $0) }
        order.show = { [weak self] in self?.projectSettings.order = $0 }
        order.refuse = { [weak self] in self?.showError($0) }
        return order
    }
    #endif

    /// Ask the local daemon for the roster. No answer keeps the last one (a daemon restarting
    /// must not drop every mesh computer); an answer outside a mesh clears it (`NOT_IN_MESH`:
    /// every machine goes).
    @discardableResult
    func refreshMeshRoster() async -> Bool {
        #if os(macOS)
        guard let line = try? await DaemonEndpoint.local.makeClient().sendRaw(.meshStatus),
            let roster = MeshRoster.decode(line)
        else { return false }
        // The first answer prunes what the roster no longer lists, even outside a mesh.
        let first = !meshRosterLoaded
        meshRosterLoaded = true
        guard first || roster != meshRoster else { return true }
        let old = meshRoster
        meshRoster = roster
        #if os(macOS)
        offerConfirming()
        if roster.askWhose { asksWhose = true }
        if roster.unconfirmed.isEmpty { asksWhose = false }
        #endif
        meshMemberNames = roster.memberNames
        reloadMachines()
        if roster.isPolicyApply(after: old) {
            for state in machines { state.meshPolicyApplied() }
        }
        return true
        #else
        return false
        #endif
    }

    // MARK: - Admin actions (C44, C42, C20)

    /// On an admin: leave `member` with exactly `ops` on `targets` (machine IDs, or
    /// `MachinesPage.everyMachine`), signing the new grants before the old ones go. Nil when the
    /// roster says so, else why not and which access is in force.
    ///
    /// The old grants are read again before each removal: the first signature on a mesh made with
    /// v0.17 rewrites its preset grants, and the daemon removes only a grant exactly equal to the
    /// one it is sent.
    func meshSetAccess(_ member: String, ops: [String], targets: [String]) async -> String? {
        #if os(macOS)
        func pending() -> (missing: [MeshGrants.Grant], stale: [MeshGrants.Ungrant]) {
            var missing: [MeshGrants.Grant] = []
            var stale: [MeshGrants.Ungrant] = []
            for change in MachinesPage.changes(meshRoster.grants, member: member, ops: ops, targets: targets) {
                switch change {
                case .add(let grant): missing.append(grant)
                case .remove(let ungrant): stale.append(ungrant)
                }
            }
            return (missing, stale)
        }
        func kept(why: String, certain: Bool = true) -> String {
            let names = Dictionary(meshRoster.members.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
            let access = MachinesPage.access(meshRoster.grants, member: member, now: Date())
            return MachinesPage.accessKept(
                access, name: names[member] ?? member, names: names, why: why, certain: certain)
        }

        var (missing, stale) = pending()
        if !missing.isEmpty {
            for grant in missing {
                if let failure = await meshAdminRequest(.meshGrant(grant)) {
                    // With several machines, some may have their new access already.
                    return kept(why: failure, certain: await meshAdminDone())
                }
            }
            guard await meshAdminDone() else { return kept(why: Self.meshDaemonSilent) }
            (missing, stale) = pending()
        }
        while missing.isEmpty, !stale.isEmpty {
            // Every grant, not `stale`, which lists two equal ones once: removing one is progress.
            let held = meshRoster.grants.filter { $0.from == member }
            var refusal: String?
            for ungrant in stale {
                let reply = await meshAdminReply(.meshUngrant(ungrant))
                // Gone, or rewritten since the roster was read: reading it again says which.
                if case .error(MeshGrants.grantNotFound, _, _) = reply { continue }
                refusal = Self.meshAdminFailure(reply)
                if refusal != nil { break }
            }
            guard await meshAdminDone() else {
                return kept(why: refusal ?? Self.meshDaemonSilent, certain: false)
            }
            (missing, stale) = pending()
            if stale.isEmpty { break }
            if let refusal { return kept(why: refusal) }
            if meshRoster.grants.filter({ $0.from == member }) == held { return kept(why: MachinesPage.Words.accessNotRemoved) }
        }
        // Another admin's change took the new access away meanwhile: the old one stays.
        if !missing.isEmpty {
            return kept(why: MachinesPage.Words.accessChanged)
        }
        #endif
        return nil
    }

    /// The grant a toast showing `message` offers: on an admin, for a recorded `not_granted`
    /// refusal a grant can fix, from this computer to the refusing member (ruling 17).
    func meshGrantDraft(for message: String) -> ToastMessage.GrantDraft? {
        guard meshRoster.isAdmin, let refusal = MeshRefusals.find(in: message),
            let grant = MeshGrants.draft(code: refusal.code, detail: refusal.detail, thisMember: meshRoster.thisMember)
        else { return nil }
        let words = MeshGrants.Text.draft(grant, name: MeshNames.name(memberId: grant.to) ?? grant.to)
        return .init(grant: grant, title: words.title, message: words.message)
    }

    /// Grant… on the toast: take it down and ask the admin to confirm its grant.
    func reviewToastGrant() {
        guard let draft = toast?.grant else { return }
        dismissToast()
        pendingMeshGrant = draft
    }

    /// The admin confirmed `draft`, the one the dialog showed: sign it, and say so if the daemon
    /// refused. It never reads `pendingMeshGrant`, which the closing dialog has already cleared.
    func confirmMeshGrant(_ draft: ToastMessage.GrantDraft) async {
        if pendingMeshGrant == draft { pendingMeshGrant = nil }
        if let failure = await meshGrant(draft.grant) { showError(failure) }
    }

    /// Rename… (MESH-NAME): on an admin, give `member` the roster name `name` and re-sign.
    /// A refusal's message, or nil once the policy is signed and the roster read again.
    func meshRename(member: String, name: String) async -> String? {
        #if os(macOS)
        if let failure = await meshAdminRequest(.meshRename(member: member, name: name)) { return failure }
        await meshAdminDone()
        #endif
        return nil
    }

    /// On an admin: sign one drafted grant (ruling 17's Grant… on a refusal). Nil when signed.
    func meshGrant(_ grant: MeshGrants.Grant) async -> String? {
        #if os(macOS)
        if let failure = await meshAdminRequest(.meshGrant(grant)) { return failure }
        await meshAdminDone()
        #endif
        return nil
    }

    /// On an admin: revoke `member` (C20). An admin the recovery key made needs that key: the daemon
    /// answers RECOVERY_KEY_NEEDED, and the caller asks for it (`meshRemoveAdmin`).
    func meshRemoveMember(_ member: String) async -> MeshRemoveOutcome {
        #if os(macOS)
        let reply = await meshAdminReply(.meshRevoke(member: member))
        if case .error("RECOVERY_KEY_NEEDED", _, _) = reply { return .needsRecoveryKey }
        if let failure = Self.meshAdminFailure(reply) { return .failed(failure) }
        await meshAdminDone()
        #endif
        return .removed
    }

    /// Remove from Mesh…'s outcome: an admin the recovery key made asks for that key (MESH-ISSUE.23).
    enum MeshRemoveOutcome: Equatable {
        case removed
        case needsRecoveryKey
        case failed(String)
    }

    /// Asks `member` to update, or how its update goes: the Mac through its own daemon, the iPad on its
    /// session with the machine.
    func sendMachineUpdate(_ ask: MachineUpdates.Ask, to member: String) async throws -> DaemonResponse {
        #if os(macOS)
        let request: DaemonRequest = ask == .update ? .meshUpdate(member: member) : .meshUpdateStatus(member: member)
        #else
        let request: DaemonRequest = ask == .update ? .daemonUpdate : .daemonUpdateStatus
        #endif
        if let send = meshAdminSendForTesting {
            guard let line = await send(request) else { throw MachineOpenProjectError(message: Self.meshDaemonSilent) }
            return DaemonClient.parse(line)
        }
        #if os(macOS)
        let client = DaemonEndpoint.local.makeClient()
        #else
        let client = DaemonEndpoint.machine(MeshMachines.uuid(memberId: member)).makeClient()
        #endif
        return try await ReplyDeadline.within(ask == .update ? 45 : 15) { try await client.send(request) }
    }

    /// The text of the question before `member` updates (C8): what runs there now, and what happens
    /// to it.
    func machineUpdateQuestion(_ machine: MachineState?, name: String) async -> String {
        MachineUpdatePage.question(await machine?.runningNow(), name: name)
    }

    /// On an admin: restart or wake a computer (C51). Nil when its daemon took it, else why
    /// not. Nothing in the roster changes, so it isn't read again.
    func meshComputerAction(_ request: DaemonRequest) async -> String? {
        #if os(macOS)
        if let failure = await meshAdminRequest(request) { return failure }
        #endif
        return nil
    }

    #if os(macOS)
    /// After an admin change: read the roster again (with the test seam, count it and ask the
    /// test instead). False when the daemon didn't answer.
    @discardableResult
    private func meshAdminDone() async -> Bool {
        guard meshAdminSendForTesting == nil else {
            meshAdminRefreshesForTesting += 1
            return meshAdminRefreshForTesting?() ?? true
        }
        return await refreshMeshRoster()
    }

    #endif

    /// This computer's daemon's reply line to `request`; nil when it didn't answer, as on the iPad,
    /// which has none.
    private func meshAdminLine(_ request: DaemonRequest) async -> Data? {
        if let send = meshAdminSendForTesting { return await send(request) }
        #if os(macOS)
        return try? await DaemonEndpoint.local.makeClient().sendRaw(request)
        #else
        return nil
        #endif
    }

    private func meshAdminReply(_ request: DaemonRequest) async -> DaemonResponse {
        guard let line = await meshAdminLine(request) else {
            return .error(code: "", message: Self.meshDaemonSilent)
        }
        return DaemonClient.parse(line)
    }

    private func meshAdminRequest(_ request: DaemonRequest) async -> String? {
        Self.meshAdminFailure(await meshAdminReply(request))
    }

    nonisolated static let meshDaemonSilent = MachinesPage.Words.daemonSilent

    // MARK: - Phones and tablets (C46)

    enum MeshInviteOutcome: Equatable {
        case invite(MeshDeviceJoin.Invite)
        case failure(String)
    }

    /// The invite sheet's code. Each new invite replaces the daemon's last one, so only the answer
    /// to the latest request is shown: an older one landing after it is a code the daemon no longer
    /// accepts (New code clicked before the first answer, or twice quickly).
    @MainActor @Observable final class MeshInviteLoader {
        /// Nil while the latest request waits.
        private(set) var outcome: MeshInviteOutcome?
        @ObservationIgnored private var latest = 0
        @ObservationIgnored private let makeInvite: () async -> MeshInviteOutcome

        init(_ makeInvite: @escaping () async -> MeshInviteOutcome) {
            self.makeInvite = makeInvite
        }

        func load() async {
            latest += 1
            let request = latest
            outcome = nil
            let answer = await makeInvite()
            guard request == latest else { return }
            outcome = answer
        }
    }

    /// A new invite for a machine, or for a phone or tablet (C46, V8), replacing the last of its kind.
    func meshInvite(for kind: DaemonRequest.MeshInviteKind) async -> MeshInviteOutcome {
        #if os(macOS)
        guard let line = await meshAdminLine(.meshInvite(for: kind)) else { return .failure(Self.meshDaemonSilent) }
        if let invite = MeshDeviceJoin.Invite.decode(line) { return .invite(invite) }
        return .failure(Self.meshAdminFailure(DaemonClient.parse(line)) ?? Self.meshDaemonSilent)
        #else
        return .failure(Self.meshDaemonSilent)
        #endif
    }

    enum MeshApproveOutcome: Equatable {
        /// `withoutAdmin`: it was to be an admin too, and why it isn't one.
        case joined(withoutAdmin: String?)
        /// Nobody joined, so it can be tried again.
        case refused(MeshRoster.AdminRefusal)
    }

    /// On an admin: add a pending member, a device with `preset` on `target` (C46, ruling 17), a machine
    /// as an admin too if asked. The pending list follows the stream (ruling 31).
    func meshApprove(
        _ row: MeshDeviceJoin.Row, preset: MeshGrants.Preset, target: String, admin: Bool = false, anyway: Bool = false
    ) async -> MeshApproveOutcome {
        #if os(macOS)
        let request = DaemonRequest.meshApproval(
            member: row.memberId, preset: preset, to: target, admin: admin, anyway: anyway)
        let line: Data
        switch await meshChanged(request, answer: "mesh_policy_result") {
        case .done(let answer): line = answer
        case .failed(let code, let message, let detail):
            // A refusal names the machine holding the join, never the one joining.
            return .refused(meshRoster.adminRefusal(
                code: code, message: message, detail: detail, about: row.via ?? localMachineName))
        }
        struct Reply: Decodable {
            struct Failure: Decodable { let code: String; let message: String; let detail: Lossy<MeshErrors.Detail>? }
            let admin_error: Lossy<Failure>?
        }
        await meshAdminDone()
        if let unmade = (try? JSONDecoder().decode(Reply.self, from: line))?.admin_error {
            let failure = unmade.value
            return .joined(withoutAdmin: meshRoster.joinedWithoutAdmin(
                name: row.name, code: failure?.code ?? "", message: failure?.message ?? MachinesPage.Words.answerUnread,
                detail: failure?.detail?.value))
        }
        #endif
        return .joined(withoutAdmin: nil)
    }

    #if os(macOS)
    /// The person says that `members` may answer for them on this Mac: exactly those that were shown.
    /// Nil when it is so, else why not.
    func meshConfirm(_ members: [String]) async -> String? {
        let failure = await meshAdminRequest(.meshConfirm(members: members))
        await meshAdminDone()
        return failure
    }

    /// The person says that `member` isn't theirs, or not any more: it stays in the mesh (HAND-5.15).
    /// Nil when it is so, else why not.
    func meshNotMine(_ member: String) async -> String? {
        let failure = await meshAdminRequest(.meshNotMine(member: member))
        await meshAdminDone()
        return failure
    }

    /// The person closed "Which of these are yours?", and isn't asked again on this Mac.
    func meshAskedWhose() async {
        asksWhose = false
        guard meshRoster.askWhose else { return }
        _ = await meshAdminRequest(.meshAskedWhose)
        await meshAdminDone()
    }

    /// Who is offered beside a question here: they couldn't answer it from there.
    private func offerConfirming() {
        let roster = meshRoster
        chatConfirming.confirm = { [weak self] in await self?.meshConfirm([$0]) }
        chatConfirming.notMine = { [weak self] in await self?.meshNotMine($0) }
        let offers = roster.unconfirmed.filter { roster.tried.contains($0.id) }.map { member in
            AgentChatConfirming.Offer(
                id: member.id, name: member.name,
                kind: member.kind == "device" ? MachinesPage.Words.kindDevice : MachinesPage.Words.kindMachine,
                notes: roster.letInByAgents(member.id),
                means: MachinesPage.Words.confirmMeans(isDevice: member.kind == "device"))
        }
        if chatConfirming.offers != offers { chatConfirming.offers = offers }
    }
    #endif

    /// On an admin: refuse a pending device (C46). Nil when refused, else why not; the pending list
    /// follows the stream (ruling 31), not this reply.
    func meshRefuseDevice(_ member: String) async -> String? {
        #if os(macOS)
        return await meshAdminRequest(.meshRefuse(member: member))
        #else
        return nil
        #endif
    }

    #if os(macOS)
    // MARK: - This Mac's own membership (V5, V8)

    /// Make a mesh with this Mac as its admin. Nil when made, with its recovery key in
    /// `unsavedRecoveryKey` and Settings open to show it; else why not.
    func meshCreate() async -> String? {
        struct Reply: Decodable { let recovery_key: String? }
        guard let line = await meshAdminLine(.meshCreate()) else { return Self.meshDaemonSilent }
        if let failure = Self.meshAdminFailure(DaemonClient.parse(line)) { return failure }
        guard let key = (try? JSONDecoder().decode(Reply.self, from: line))?.recovery_key else {
            return Self.meshDaemonSilent
        }
        unsavedRecoveryKey = key
        // The person may have left Settings while the mesh was being made.
        openSettings(.devices)
        await meshAdminDone()
        return nil
    }

    /// Ask to join the mesh `code` is for; it then waits for an admin (`meshJoining`, from the
    /// stream). Nil when it was asked, else why not.
    func meshJoin(code: String) async -> String? {
        await meshAdminRequest(.meshJoin(code: code))
    }

    /// Leave the mesh, once the person confirmed it. It always gives up the root: a Mac that is no
    /// longer an admin may still hold it, and the daemon then refuses to leave without this. It
    /// changes nothing for one that holds none.
    func meshLeave() async -> String? {
        await meshChange(.meshLeave(forgetRoot: true))
    }

    /// Stop a join that waits, or clear one that has ended. Such a machine holds no root.
    func meshStopJoining() async -> String? {
        await meshChange(.meshLeave(forgetRoot: false))
    }

    // MARK: - Admins (MESH-ISSUE.23)

    /// The machines that stand in the way of a new admin (up to 10 seconds), `member` when it is in the
    /// mesh already. A check that fails names
    /// none: making the admin checks again, and says why it can't.
    func meshAdminCheck(for member: String? = nil) async -> MeshRoster.InTheWay {
        guard let line = await meshAdminLine(.meshAdminCheck) else { return .init() }
        return meshRoster.inTheWay(try? JSONDecoder().decode(MeshErrors.Detail.self, from: line), newAdmin: member)
    }

    /// What came of a change to the mesh.
    private enum MeshChanged {
        case done(Data)
        case failed(code: String, message: String, detail: MeshErrors.Detail?)
    }

    /// Sends `request`, whose `answer` is a reply of that type. Without one, or with one this build
    /// can't read, the change may have gone through all the same.
    private func meshChanged(_ request: DaemonRequest, answer: String) async -> MeshChanged {
        struct Reply: Decodable { let type: String }
        typealias Words = MachinesPage.Words
        guard let line = await meshAdminLine(request) else {
            return .failed(code: "", message: Words.daemonSilent + " " + Words.maybeDone, detail: nil)
        }
        if case .error(let code, let message, let detail) = DaemonClient.parse(line) {
            return .failed(code: code, message: message, detail: detail)
        }
        guard (try? JSONDecoder().decode(Reply.self, from: line))?.type == answer else {
            return .failed(code: "", message: Words.answerUnread + " " + Words.maybeDone, detail: nil)
        }
        return .done(line)
    }

    /// Make `member`, called `name`, an admin, `anyway` past machines that can't be reached. Nil once it
    /// is one.
    func meshAddAdmin(_ member: String, name: String, anyway: Bool) async -> MeshRoster.AdminRefusal? {
        let reply = await meshChanged(.meshAddAdmin(member: member, anyway: anyway), answer: "mesh_policy_result")
        await meshAdminDone()
        guard case .failed(let code, let message, let detail) = reply else { return nil }
        return meshRoster.adminRefusal(code: code, message: message, detail: detail, about: name, newAdmin: member)
    }

    /// End the role of an admin another one added, this Mac included. Nil once it is none.
    func meshStopAdmin(_ member: String) async -> String? {
        let name = meshRoster.name(of: member)
        let reply = await meshChanged(.meshStopAdmin(member: member), answer: "mesh_policy_result")
        await meshAdminDone()
        guard case .failed(let code, let message, let detail) = reply else { return nil }
        return meshRoster.refusalLine(code: code, message: message, detail: detail, about: name)
    }

    /// Make this Mac an admin with the recovery key, `others` saying who stays one. Nil once done.
    func meshBecomeAdmin(recoveryKey: String, others: MeshKeepAndDrop) async -> MeshRoster.RecoveryRefusal? {
        await meshUseRecoveryKey(
            .meshRecover(recoveryKey: recoveryKey, others: others), answer: "mesh_result", about: localMachineName)
    }

    /// Remove `member`, called `name`, an admin the recovery key made, with that key. Nil once removed.
    func meshRemoveAdmin(
        _ member: String, name: String, recoveryKey: String, others: MeshKeepAndDrop
    ) async -> MeshRoster.RecoveryRefusal? {
        await meshUseRecoveryKey(
            .meshRevoke(member: member, recoveryKey: recoveryKey, others: others), answer: "mesh_policy_result",
            about: name, removing: member)
    }

    private func meshUseRecoveryKey(
        _ request: DaemonRequest, answer: String, about: String, removing: String? = nil
    ) async -> MeshRoster.RecoveryRefusal? {
        let reply = await meshChanged(request, answer: answer)
        // Also after a refusal: the admins may have changed, and their names with them.
        await meshAdminDone()
        guard case .failed(let code, let message, let detail) = reply else { return nil }
        return meshRoster.recoveryRefusal(
            code: code, message: message, detail: detail, about: about, removing: removing)
    }

    /// On an admin: make this Mac the hub, or have none.
    func meshSetHub(_ on: Bool) async -> String? {
        await meshChange(.meshHubSet(member: on ? meshRoster.thisMember : nil))
    }

    /// On an admin: settle a policy conflict by signing the policy in force here again. Renaming
    /// this Mac to the name it has changes nothing else.
    func meshSignAgain() async -> String? {
        guard let me = meshRoster.thisMember else { return nil }
        return await meshRename(member: me, name: meshRoster.name(of: me))
    }

    private func meshChange(_ request: DaemonRequest) async -> String? {
        let failure = await meshAdminRequest(request)
        // Also after a refusal: a new hub can be signed here and still not reach the old one.
        await meshAdminDone()
        return failure
    }
    #endif

    /// Why an admin request failed, in the errors table's words where it has them (the decode
    /// already says it as the C43 line); nil for any reply but an error.
    nonisolated static func meshAdminFailure(_ reply: DaemonResponse) -> String? {
        guard case .error(_, let message, _) = reply else { return nil }
        return message
    }

    // MARK: - Hub-side project settings (MESH-PROJ.6)

    /// Ask the local daemon for `change` (it forwards it to the hub), showing it at once. A refusal
    /// puts back the document the daemon last sent and says why.
    func updateProjectSettings(_ change: ProjectSettings.Change) {
        projectSettings = change.applied(to: projectSettings)
        // An app not following a daemon (a test) sends only where it was told to.
        guard followsLocalDaemon || meshAdminSendForTesting != nil else { return }
        #if os(iOS)
        // This iPad has no daemon to ask. A move goes to the hub (`MeshProjectOrder`); the rest stays here.
        if meshAdminSendForTesting == nil { return }
        #endif
        Task {
            guard let failure = await meshAdminRequest(.projectSettingsUpdate(change)) else { return }
            projectSettings = daemonProjectSettings
            showError(failure)
        }
    }

    /// The value a location (`local`, or a machine ID) is stored as in the hub-side settings, which every client
    /// of the mesh reads (`ProjectSettings.storedLocation`).
    func storedLocation(of locationId: String) -> String {
        ProjectSettings.storedLocation(
            memberId: machines.first { $0.id.uuidString == locationId }?.machine.meshMemberId,
            thisMember: meshRoster.thisMember)
    }

    /// The picker's location for a stored last location, or nil when this client knows no such
    /// location.
    func pickerLocation(stored: String?) -> String? {
        ProjectSettings.pickerLocation(
            stored, thisMember: meshRoster.thisMember,
            machines: machines.map { (id: $0.id, memberId: $0.machine.meshMemberId) })
    }

    // MARK: - Settings › Machines & devices (C44)

    /// One SubscribeMesh frame; nil when the stream ended, which clears what it showed. This
    /// machine's own join stays: it still waits for an admin, and the next snapshot replaces it.
    func applyMeshFrame(_ frame: MeshDeviceCatalog.StreamMessage?) {
        guard let frame else {
            meshStreamLive = false
            meshEntries = [:]
            meshPendingDevices = []
            meshDeviceSessions = []
            return
        }
        meshStreamLive = true
        meshEntries = MeshDeviceCatalog.apply(frame, to: meshEntries)
        let pending = MeshDeviceJoin.pending(after: frame, current: meshPendingDevices)
        if pending != meshPendingDevices { meshPendingDevices = pending }
        let joining = MeshDeviceJoin.joining(after: frame, current: meshJoining)
        if joining != meshJoining { meshJoining = joining }
        let sessions = MeshDeviceJoin.sessions(after: frame, current: meshDeviceSessions)
        if sessions != meshDeviceSessions { meshDeviceSessions = sessions }
        // Only the frames that carry the document replace it: an unrelated frame must not undo
        // an optimistic change still waiting for the daemon.
        if let settings = ProjectSettings.carried(by: frame),
            settings != daemonProjectSettings || settings != projectSettings
        {
            daemonProjectSettings = settings
            projectSettings = settings
        }
        if MeshMachines.rosterMayHaveChanged(
            frame, listed: Set(meshRoster.members.map(\.id)), policyVersion: meshRoster.policyVersion)
        {
            Task { await refreshMeshRoster() }
        }
    }

    /// Settings › Machines & devices' mesh rows: the roster and the stream's entries.
    var meshCatalog: MeshDeviceCatalog.Catalog {
        MeshDeviceCatalog.build(
            thisMember: meshRoster.thisMember, thisName: localMachineName, roster: meshRoster.current,
            entries: meshEntries, addedAdmins: meshRoster.addedAdmins)
    }
}

#if os(iOS)
extension MeshRoster {
    /// The demo's machines, with this iPad as a member: a roster without it lists no computers.
    static let demo = MeshRoster(
        thisMember: "demo-ipad",
        members: DemoContent.machines.map { MeshDeviceCatalog.RosterMember(id: $0.id, kind: "computer", name: $0.name, admin: false) },
        revoked: [])
}
#endif
