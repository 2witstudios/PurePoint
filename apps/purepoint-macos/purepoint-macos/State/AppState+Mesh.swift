import Foundation

/// The mesh's computers as machines (C41) and Settings › Devices over SubscribeMesh (C44), followed
/// for the app's lifetime.
/// macOS only: the iPad has no local daemon, so it has no virtual sockets.
extension AppState {
    /// The machines the roster adds: every computer other than this one, not revoked.
    func meshMachines() -> [Machine] {
        #if os(macOS)
        let computers = meshRoster.computers
        MeshMachines.register(meshRoster.members)
        return computers.map(MeshMachines.machine(for:))
        #else
        return []
        #endif
    }

    /// The sidebar's machines: an SSH machine whose daemon reported a listed mesh member's ID is
    /// that computer, reached through the mesh instead (R14), so it is left out.
    var sidebarMachines: [MachineState] {
        let members = Set(machines.compactMap(\.machine.meshMemberId))
        guard !members.isEmpty else { return machines }
        var reported: [UUID: String] = [:]
        for state in machines where !state.machine.isMesh {
            if let id = state.reportedMachineId { reported[state.machine.id] = id }
        }
        let merged = MeshMachines.mergedSSHMachines(sshMachineIds: reported, meshMemberIds: members)
        return merged.isEmpty ? machines : machines.filter { !merged.contains($0.machine.id) }
    }

    /// The SSH machine merged into each mesh computer, by member ID (R14).
    var mergedSSHMachinesByMember: [String: MachineState] {
        let members = Set(machines.compactMap(\.machine.meshMemberId))
        var reported: [UUID: String] = [:]
        for state in machines where !state.machine.isMesh {
            if let id = state.reportedMachineId { reported[state.machine.id] = id }
        }
        let ids = MeshMachines.mergedSSHMachinesByMember(sshMachineIds: reported, meshMemberIds: members)
        return ids.compactMapValues { id in machines.first { $0.machine.id == id } }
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
        #endif
    }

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

    // MARK: - Settings › Devices (C44)

    private func applyMeshFrame(_ frame: MeshDeviceCatalog.StreamMessage?) {
        guard let frame else {
            meshStreamLive = false
            meshEntries = [:]
            return
        }
        meshStreamLive = true
        meshEntries = MeshDeviceCatalog.apply(frame, to: meshEntries)
        if MeshMachines.rosterMayHaveChanged(
            frame, listed: Set(meshRoster.members.map(\.id)), policyVersion: meshRoster.policyVersion)
        {
            Task { await refreshMeshRoster() }
        }
    }

    /// Settings › Devices' mesh rows: the roster, the stream's entries, and the SSH machines
    /// merged by the machine ID their daemons reported.
    var meshCatalog: MeshDeviceCatalog.Catalog {
        let ssh = machines.filter { !$0.machine.isMesh }.map {
            MeshDeviceCatalog.SSHMachine(
                id: $0.id.uuidString.lowercased(), name: $0.machine.name, host: $0.machine.sshHost,
                machineId: $0.reportedMachineId)
        }
        return MeshDeviceCatalog.build(
            thisMember: meshRoster.thisMember, thisName: localMachineName, roster: meshRoster.members, ssh: ssh,
            lanpPhones: [], entries: meshEntries)
    }
}
