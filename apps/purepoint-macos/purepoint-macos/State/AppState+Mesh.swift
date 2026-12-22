import Foundation
import Observation

/// The mesh's computers as machines (C41) and Settings › Devices over SubscribeMesh (C44), followed
/// for the app's lifetime. The Mac reads the roster from its daemon; the iPad has it in its own
/// membership and reaches the machines over its mesh session (`TabletMesh`).
extension AppState {
    /// The machines the roster adds: every computer other than this one, not revoked.
    func meshMachines() -> [Machine] {
        let computers = meshRoster.computers
        MeshMachines.register(meshRoster.members)
        return computers.map(MeshMachines.machine(for:))
    }

    /// The sidebar's machines: an SSH machine enrolled as a listed mesh member is that computer,
    /// reached through the mesh instead (R14), so it is left out.
    var sidebarMachines: [MachineState] {
        let members = Set(machines.compactMap(\.machine.meshMemberId))
        guard !members.isEmpty else { return machines }
        let merged = MeshMachines.mergedSSHMachines(sshMachineIds: enrolledMembers, meshMemberIds: members)
        guard !merged.isEmpty else { return machines }
        return machines.filter { state in
            #if os(iOS)
            // Its row stays while it holds unsaved edits, so they can still be reached.
            if merged.contains(state.id), !state.unsavedFileNames.isEmpty { return true }
            #endif
            return !merged.contains(state.id)
        }
    }

    /// The SSH machine merged into each mesh computer, by member ID (R14).
    var mergedSSHMachinesByMember: [String: MachineState] {
        let members = Set(machines.compactMap(\.machine.meshMemberId))
        let ids = MeshMachines.mergedSSHMachinesByMember(sshMachineIds: enrolledMembers, meshMemberIds: members)
        return ids.compactMapValues { id in machines.first { $0.machine.id == id } }
    }

    #if os(iOS)
    /// The machine `id` is reached as: a merged SSH machine's is its mesh machine (R14).
    func reachedMachine(_ id: UUID) -> MachineState? {
        if let member = mergedSSHMachinesByMember.first(where: { $0.value.id == id })?.key {
            return machines.first { $0.machine.meshMemberId == member }
        }
        return machines.first { $0.id == id }
    }
    #endif

    /// Each SSH machine's enrolled member ID (`machines.json` `member_id`).
    private var enrolledMembers: [UUID: String] {
        var enrolled: [UUID: String] = [:]
        for state in machines where !state.machine.isMesh {
            if let id = state.machine.enrolledMemberId { enrolled[state.machine.id] = id }
        }
        return enrolled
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
            for state in self?.machines ?? [] where state.machine.isMesh { state.meshPolicyApplied() }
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
            MeshRoster(
                thisMember: membership.memberID,
                members: membership.computers.map {
                    MeshDeviceCatalog.RosterMember(id: $0.id, kind: "computer", name: $0.name, admin: false)
                },
                revoked: [])
        } ?? .none
        let first = !meshRosterLoaded
        meshRosterLoaded = true
        guard first || roster != meshRoster else { return }
        meshRoster = roster
        reloadMachines()
    }

    /// An SSH machine that is also a mesh machine is reached through the mesh alone (R14): it stops
    /// pushing over SSH and disconnects, so no project shows and no push arrives twice. A project
    /// with unsaved edits stays, unavailable. Until the machine has taken the withdrawal it stays
    /// connected, and this runs again when it comes up. It connects again when its machine leaves
    /// the mesh.
    func settleMergedMachines() {
        let merged = Set(mergedSSHMachinesByMember.values.map(\.id))
        for state in machines where !state.machine.isMesh {
            if merged.contains(state.id) {
                // Not its state: a connection still queued hasn't changed that.
                guard !state.isUserDisconnecting else { continue }
                Task {
                    guard await PushRegistrar.shared.withdraw(state),
                        self.mergedSSHMachinesByMember.values.contains(where: { $0 === state })
                    else { return }
                    state.disconnect(keepUnsaved: true, forgetting: true)
                }
            } else if state.state == .disconnected, !MachineState.isUserDisconnected(state.id) {
                state.connect()
            }
        }
    }

    /// The iPad follows SubscribeMesh through its mesh daemon's computer (MESH-PROJ.6): the
    /// hub-side project settings arrive there. Called whenever a computer's daemon comes up or
    /// goes away; moves the stream to another computer when that one stops answering.
    func followMeshDaemon() {
        guard followsLocalDaemon else { return }
        let running = machines.map {
            (id: $0.id, running: $0.state.isDaemonRunning, memberId: $0.machine.enrolledMemberId)
        }
        let machine = Self.meshDaemonMachine(running)
        guard machine != meshSubscriptionMachine else { return }
        if let old = meshSubscription { Task { await old.stop() } }
        meshSubscription = nil
        meshSubscriptionMachine = machine
        guard let machine else {
            applyMeshFrame(nil)
            return
        }
        let subscription = MeshSubscription(client: DaemonEndpoint.machine(machine).makeClient())
        meshSubscription = subscription
        Task { [weak self] in
            await subscription.start { frame in
                // A frame from a stream already replaced is not this computer's.
                guard self?.meshSubscription === subscription else { return }
                self?.applyMeshFrame(frame)
            }
        }
    }
    #endif

    /// Ask the local daemon for the roster. No answer keeps the last one (a daemon restarting
    /// must not drop every mesh computer); an answer outside a mesh clears it (`NOT_IN_MESH`:
    /// every mesh row goes, SSH machines stay).
    func refreshMeshRoster() async {
        #if os(macOS)
        guard let line = try? await DaemonEndpoint.local.makeClient().sendRaw(.meshStatus),
            let roster = MeshRoster.decode(line)
        else { return }
        // The first answer prunes what the roster no longer lists, even outside a mesh.
        let first = !meshRosterLoaded
        meshRosterLoaded = true
        guard first || roster != meshRoster else { return }
        let old = meshRoster
        meshRoster = roster
        reloadMachines()
        if roster.isPolicyApply(after: old) {
            for state in machines where state.machine.isMesh { state.meshPolicyApplied() }
        }
        #endif
    }

    // MARK: - Admin actions (C44, C42, C20)

    /// On an admin: grant `preset` to `member` on `target` (a computer's member ID or
    /// `*computers`), as `pu mesh grant --preset` does. Nil when it was granted, else why not.
    func meshGrant(_ preset: MeshGrants.Preset, member: String, target: String) async -> String? {
        #if os(macOS)
        for grant in MeshGrants.grants(preset, from: member, to: target, projects: nil) {
            if let failure = await meshAdminRequest(.meshGrant(grant)) { return failure }
        }
        await meshAdminDone()
        return nil
        #else
        return nil
        #endif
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

    /// On an admin: remove exactly one of `memberName`'s grants (rulings 16 and 19). Nil when the
    /// policy was re-signed, else why not. A grant that had already changed (`MESH_GRANT_NOT_FOUND`)
    /// re-reads the grants and says so in the mesh-errors table's words (a Devices-only row).
    func meshUngrant(_ ungrant: MeshGrants.Ungrant, memberName: String) async -> String? {
        #if os(macOS)
        let reply = await meshAdminReply(.meshUngrant(ungrant))
        if case .error(let code, let message, _) = reply, code == MeshGrants.grantNotFound {
            await meshAdminDone()
            let shown = MeshErrors.present(code: code, computerName: memberName, detail: nil)
            return shown.map { $0.title + ". " + $0.message } ?? message
        }
        if let failure = Self.meshAdminFailure(reply) { return failure }
        await meshAdminDone()
        #endif
        return nil
    }

    /// On an admin: revoke `member` (C20). An admin member needs the paper `recoveryKey`: without
    /// one the daemon answers RECOVERY_KEY_NEEDED, and the caller asks for it.
    func meshRemoveMember(_ member: String, recoveryKey: String? = nil) async -> MeshRemoveOutcome {
        #if os(macOS)
        let reply = await meshAdminReply(.meshRevoke(member: member, recoveryKey: recoveryKey))
        if case .error(let code, _, _) = reply, code == "RECOVERY_KEY_NEEDED", recoveryKey == nil {
            return .needsRecoveryKey
        }
        if let failure = Self.meshAdminFailure(reply) { return .failed(failure) }
        await meshAdminDone()
        #endif
        return .removed
    }

    /// Remove from Mesh…'s outcome: an admin member asks for the paper key first (MESH-ISSUE.23).
    enum MeshRemoveOutcome: Equatable {
        case removed
        case needsRecoveryKey
        case failed(String)
    }

    /// On an admin: restart, update or wake a computer (C51). Nil when its daemon took it, else why
    /// not. Nothing in the roster changes, so it isn't read again.
    func meshComputerAction(_ request: DaemonRequest) async -> String? {
        #if os(macOS)
        if let failure = await meshAdminRequest(request) { return failure }
        #endif
        return nil
    }

    /// On an admin: enrol the SSH machine into the mesh (MESH-SSH). The daemon logs in over SSH,
    /// signs the machine's own join request and records its member ID in `machines.json`, which
    /// the watcher reloads: the machine then shows as its mesh computer (R14). Nil on success,
    /// else why not.
    func meshEnrolMachine(_ machine: MachineState) async -> String? {
        #if os(macOS)
        if let failure = await meshAdminRequest(.meshJoinSSH(machine: machine.machine.name)) { return failure }
        await meshAdminDone()
        reloadMachines()
        #endif
        return nil
    }

    /// Turn Trusted SSH on or off for an SSH machine (D-H5): on, the app forwards its daemon's
    /// owner socket, with full authority; off, it is reached only through the mesh. Nil on
    /// success, else why not.
    func setTrustedSSH(_ machine: MachineState, _ trusted: Bool) -> String? {
        let id = machine.machine.id
        do {
            try MachineRegistryStore.update { machines in
                if let index = machines.firstIndex(where: { $0.id == id }) { machines[index].trusted = trusted }
            }
        } catch {
            return error.localizedDescription
        }
        reloadMachines()
        return nil
    }

    #if os(macOS)
    /// After an admin change: read the roster again (with the test seam, count it instead).
    private func meshAdminDone() async {
        guard meshAdminSendForTesting == nil else {
            meshAdminRefreshesForTesting += 1
            return
        }
        await refreshMeshRoster()
    }

    #endif

    /// The daemon this app's mesh requests and SubscribeMesh go to: this Mac's own; on the iPad,
    /// the first running mesh-enrolled computer's (MESH-PROJ.6), nil while none answers.
    var meshDaemonClient: DaemonClient? {
        #if os(macOS)
        return DaemonEndpoint.local.makeClient()
        #else
        let running = machines.map {
            (id: $0.id, running: $0.state.isDaemonRunning, memberId: $0.machine.enrolledMemberId)
        }
        guard let id = Self.meshDaemonMachine(running) else { return nil }
        return DaemonEndpoint.machine(id).makeClient()
        #endif
    }

    /// The iPad's mesh daemon: the first computer whose daemon is running and that is a mesh
    /// member, since only a member's daemon reaches the hub.
    nonisolated static func meshDaemonMachine(_ machines: [(id: UUID, running: Bool, memberId: String?)]) -> UUID? {
        machines.first { $0.running && $0.memberId != nil }?.id
    }

    /// The mesh daemon's reply line to `request`; nil when it didn't answer.
    private func meshAdminLine(_ request: DaemonRequest) async -> Data? {
        if let send = meshAdminSendForTesting { return await send(request) }
        return try? await meshDaemonClient?.sendRaw(request)
    }

    private func meshAdminReply(_ request: DaemonRequest) async -> DaemonResponse {
        guard let line = await meshAdminLine(request) else {
            let silent = meshAdminSendForTesting == nil && meshDaemonClient == nil
            return .error(code: "", message: silent ? Self.meshNoComputer : Self.meshDaemonSilent)
        }
        return DaemonClient.parse(line)
    }

    private func meshAdminRequest(_ request: DaemonRequest) async -> String? {
        Self.meshAdminFailure(await meshAdminReply(request))
    }

    nonisolated static let meshDaemonSilent = "This machine's PurePoint daemon didn't answer."
    nonisolated static let meshNoComputer = "No machine in your mesh is connected."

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

    /// A new phone or tablet invite (C46), replacing the last one.
    func meshDeviceInvite() async -> MeshInviteOutcome {
        #if os(macOS)
        guard let line = await meshAdminLine(.meshInvite(for: .device)) else { return .failure(Self.meshDaemonSilent) }
        if let invite = MeshDeviceJoin.Invite.decode(line) { return .invite(invite) }
        return .failure(Self.meshAdminFailure(DaemonClient.parse(line)) ?? Self.meshDaemonSilent)
        #else
        return .failure(Self.meshDaemonSilent)
        #endif
    }

    /// On an admin: add a pending member, a device with `preset` on `target` (C46, ruling 17). Nil when it
    /// joined, else why not. The pending list follows the stream (ruling 31).
    func meshApproveDevice(_ member: String, preset: MeshGrants.Preset, target: String) async -> String? {
        #if os(macOS)
        if let failure = await meshAdminRequest(.meshApproval(member: member, preset: preset, to: target)) {
            return failure
        }
        await meshAdminDone()
        #endif
        return nil
    }

    /// On an admin: refuse a pending device (C46). Nil when refused, else why not; the pending list
    /// follows the stream (ruling 31), not this reply.
    func meshRefuseDevice(_ member: String) async -> String? {
        #if os(macOS)
        return await meshAdminRequest(.meshRefuse(member: member))
        #else
        return nil
        #endif
    }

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
        // A mesh lets no phone or tablet change these: the change stays on this iPad.
        if meshAdminSendForTesting == nil, meshDaemonClient == nil { return }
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
        let machine = machines.first { $0.id.uuidString == locationId }
        let location = machine.map { CheckoutLocation.machine($0) } ?? .local(name: localMachineName)
        return ProjectSettings.storedLocation(location, thisMember: meshRoster.thisMember) { id in
            machines.first { $0.id == id }?.machine.meshMemberId
        }
    }

    /// The picker's location for a stored last location, or nil when this client knows no such
    /// location.
    func pickerLocation(stored: String?) -> String? {
        ProjectSettings.pickerLocation(
            stored, thisMember: meshRoster.thisMember,
            machines: machines.map { (id: $0.id, memberId: $0.machine.meshMemberId) })
    }

    // MARK: - Settings › Devices (C44)

    /// One SubscribeMesh frame; nil when the stream ended, which clears what it showed.
    func applyMeshFrame(_ frame: MeshDeviceCatalog.StreamMessage?) {
        guard let frame else {
            meshStreamLive = false
            meshEntries = [:]
            meshPendingDevices = []
            meshJoining = nil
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

    /// Settings › Devices' mesh rows: the roster, the stream's entries, and the SSH machines
    /// merged by the member ID they were enrolled as (R14).
    var meshCatalog: MeshDeviceCatalog.Catalog {
        let ssh = machines.filter { !$0.machine.isMesh }.map {
            MeshDeviceCatalog.SSHMachine(
                id: $0.id.uuidString.lowercased(), name: $0.machine.name, host: $0.machine.sshHost,
                machineId: $0.machine.enrolledMemberId)
        }
        return MeshDeviceCatalog.build(
            thisMember: meshRoster.thisMember, thisName: localMachineName, roster: meshRoster.members, ssh: ssh,
            entries: meshEntries)
    }
}
