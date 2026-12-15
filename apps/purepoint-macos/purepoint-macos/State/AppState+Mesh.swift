import Foundation

/// The mesh's computers as machines (C41) and Settings › Devices over SubscribeMesh (C44).
/// macOS only: the iPad has no local daemon, so it has no virtual sockets.
extension AppState {
    /// How often the roster is read again; a SubscribeMesh snapshot, or an event for a member it
    /// doesn't list, reads it at once.
    static let meshRosterInterval: Duration = .seconds(60)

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

    /// Read the roster now and every `meshRosterInterval`.
    func startMeshRosterRefresh() {
        #if os(macOS)
        guard meshRosterTask == nil else { return }
        meshRosterTask = Task { [weak self] in
            while !Task.isCancelled {
                await self?.refreshMeshRoster()
                try? await Task.sleep(for: Self.meshRosterInterval)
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
        guard roster != meshRoster else { return }
        meshRoster = roster
        reloadMachines()
        #endif
    }

    // MARK: - Settings › Devices (C44)

    /// Start SubscribeMesh for a Devices view; each view calls `meshStreamDisappeared` once.
    func meshStreamAppeared() {
        #if os(macOS)
        meshStreamViewers += 1
        guard meshSubscription == nil else { return }
        let subscription = MeshSubscription()
        meshSubscription = subscription
        Task { [weak self] in
            await subscription.start { frame in
                self?.applyMeshFrame(frame)
            }
        }
        #endif
    }

    func meshStreamDisappeared() {
        #if os(macOS)
        meshStreamViewers = max(0, meshStreamViewers - 1)
        guard meshStreamViewers == 0, let subscription = meshSubscription else { return }
        meshSubscription = nil
        meshStreamLive = false
        Task { await subscription.stop() }
        #endif
    }

    private func applyMeshFrame(_ frame: MeshDeviceCatalog.StreamMessage?) {
        guard let frame else {
            meshStreamLive = false
            meshEntries = [:]
            return
        }
        meshStreamLive = true
        meshEntries = MeshDeviceCatalog.apply(frame, to: meshEntries)
        let listed = Set(meshRoster.members.map(\.id))
        switch frame {
        case .snapshot:
            Task { await refreshMeshRoster() }
        case .event(let entry) where !listed.contains(entry.memberId):
            Task { await refreshMeshRoster() }
        case .event:
            break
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
