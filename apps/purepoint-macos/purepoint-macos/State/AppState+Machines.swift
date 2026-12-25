import Foundation

// What Settings › Machines & devices lists (V5): machines with this one first, then phones and
// tablets, each with its line and status (`MachinesPage`).

/// One machine on the page.
struct MachineItem: Identifiable {
    /// Its member ID; `this-computer` for this Mac outside a mesh.
    let id: String
    let name: String
    let isThis: Bool
    let status: MachinesPage.Status
    /// The few words under its name.
    let line: String
    /// Why it isn't working and what to do; nil while it works.
    var help: MachinesPage.Help?
    /// What the mesh knows of it; nil on the iPad, which has only its own connection to it.
    var row: MeshDeviceCatalog.ComputerRow?
    /// Its connection from this app; nil for this machine.
    var machine: MachineState?

    /// The release its daemon runs, from the mesh or, on the iPad, from the machine itself.
    var daemonVersion: String? { row?.daemonVersion ?? machine?.daemonVersion }

    /// Its status on its own page, where a notice already says that it misses changes.
    var pageStatus: MachinesPage.Status {
        guard var row, row.missesChanges, status.tone != .off else { return status }
        row.missesChanges = false
        return MachinesPage.status(row, disconnected: false)
    }
}

/// One phone or tablet on the page.
struct DeviceItem: Identifiable {
    let id: String
    let name: String
    let access: MachinesPage.Access
    /// Its sessions open on this machine, oldest first.
    let sessions: [MeshDeviceJoin.SessionLine]
    let certNotAfter: Int64?

    var line: String { MachinesPage.line(access, active: !sessions.isEmpty) }
}

extension AppState {
    /// The page's machines.
    func machineItems(now: Date = Date()) -> [MachineItem] {
        #if os(macOS)
        return meshCatalog.computers.map { row in
            if row.source == .this {
                return MachineItem(
                    id: row.id, name: row.name, isThis: true, status: MachinesPage.status(row, disconnected: false),
                    line: MachinesPage.thisMachine + (meshRoster.hub?.isHub == true ? " · hub" : ""), row: row)
            }
            let machine = machines.first { $0.machine.meshMemberId == row.id }
            let disconnected = machine.map { MachineState.isUserDisconnected($0.id) } ?? false
            return MachineItem(
                id: row.id, name: row.name, isThis: false,
                status: MachinesPage.status(row, disconnected: disconnected),
                line: MachinesPage.line(row, disconnected: disconnected, now: now),
                help: disconnected ? nil : MachinesPage.help(row), row: row, machine: machine)
        }
        #else
        return machines.map { machine in
            let status = MachinesPage.status(machine.machine, machine.state)
            return MachineItem(
                id: machine.machine.meshMemberId, name: machine.machine.name, isThis: false, status: status,
                line: status.label, help: MachinesPage.help(machine.machine, machine.state), machine: machine)
        }
        .sorted { $0.name.localizedStandardCompare($1.name) == .orderedAscending }
        #endif
    }

    /// The page's phones and tablets: the roster's, on a Mac. The iPad's roster has none.
    func deviceItems(now: Date = Date()) -> [DeviceItem] {
        meshCatalog.devices.map { row in
            DeviceItem(
                id: row.id, name: row.name,
                access: MachinesPage.access(meshRoster.grants, member: row.id, now: now),
                sessions: MeshDeviceJoin.sessionLines(meshDeviceSessions, member: row.id), certNotAfter: row.certNotAfter)
        }
    }

    /// The joins waiting for an admin, as the page lists them.
    var pendingJoins: [MeshDeviceJoin.Row] {
        MeshDeviceJoin.rows(
            meshPendingDevices, thisMember: meshRoster.thisMember,
            names: Dictionary(meshRoster.members.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first }))
    }

    /// Whether Machines & devices has something for the person to settle: its dot in Settings.
    var machinesNeedAttention: Bool {
        #if os(macOS)
        !meshPendingDevices.isEmpty || meshRoster.conflict != nil || unsavedRecoveryKey != nil
        #else
        false
        #endif
    }
}
