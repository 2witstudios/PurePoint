#if os(macOS)
import SwiftUI

/// Settings › Devices on the Mac (LANP-12): the one place that lists, adds and gives access
/// to devices. Computers (this Mac, SSH-added computers) run agents; phones and tablets
/// control this Mac with the access set here. Routes show how each is reached.
struct SettingsDevicesView: View {
    @Environment(AppState.self) private var appState

    var body: some View {
        DevicesList(service: appState.pointGuardService, chat: appState.pointGuardChat)
    }
}

private struct DevicesList: View {
    @Environment(AppState.self) private var appState
    @ObservedObject var service: PointGuardServiceModel
    @ObservedObject var chat: PiChatModel
    @State private var showAdd = false
    @State private var removing: MachineState?

    private var catalog: DeviceCatalog {
        DeviceCatalog.build(
            thisComputer: (name: appState.localMachineName, endpoints: service.endpoints),
            // Mesh computers have their own group below; an SSH machine that is one of them (R14)
            // shows there, on its mesh row.
            sshComputers: sshMachines.map {
                DeviceCatalog.SSHComputer(id: $0.id.uuidString.lowercased(), name: $0.machine.name, sshHost: $0.machine.sshHost)
            },
            controllers: service.devices.compactMap { device in
                device["deviceId"].text.map { DeviceCatalog.Controller(id: $0, name: device["name"].text ?? "Phone") }
            })
    }

    private var sshMachines: [MachineState] { appState.sidebarMachines.filter { !$0.machine.isMesh } }

    var body: some View {
        let catalog = catalog
        VStack(alignment: .leading, spacing: 20) {
            HStack {
                Text("Devices").font(.system(size: 18, weight: .semibold))
                Spacer()
                Button("Add device…") { showAdd = true }
                    .accessibilityIdentifier("devices-add")
            }
            Text("Computers run agents. Phones and tablets control them with the access you choose.")
                .font(.callout).foregroundStyle(.secondary)
            if let error = service.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }
            if service.hasPendingEnrollmentCleanup {
                Button("Retry pending pairing revocations") { Task { await service.retryEnrollmentCleanup() } }
            }

            GroupBox {
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(catalog.computers.enumerated()), id: \.element.id) { index, entry in
                        if index > 0 { Divider() }
                        computerRow(entry)
                    }
                }
            } label: {
                Label("Computers", systemImage: "desktopcomputer")
            }
            .groupBoxStyle(SettingsGroupBoxStyle())

            if appState.meshRoster.thisMember != nil {
                MeshDevicesGroup(
                    catalog: appState.meshCatalog, live: appState.meshStreamLive,
                    warnings: appState.meshRoster.unboundSocketWarnings,
                    mergedSSH: appState.mergedSSHMachinesByMember, removing: $removing)
            }

            GroupBox {
                VStack(alignment: .leading, spacing: 10) {
                    if let routes = DeviceRoute.summary(for: service.endpoints) {
                        Text("Phones and tablets reach this Mac over \(routes).")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    if catalog.phonesAndTablets.isEmpty {
                        Text(service.ready
                             ? "No phones or tablets yet. Choose Add device to pair one on the same Wi-Fi or Tailscale network."
                             : "Start Point Guard to see and add phones and tablets.")
                            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    ForEach(catalog.phonesAndTablets) { entry in
                        if let device = service.devices.first(where: { $0["deviceId"].text == entry.id }) {
                            Divider()
                            controllerRow(entry, device)
                        }
                    }
                }
            } label: {
                Label("Phones & tablets", systemImage: "iphone")
            }
            .groupBoxStyle(SettingsGroupBoxStyle())
        }
        // The bridge rechecks network interfaces every 10 s; follow its routes while visible.
        .task {
            service.start(chat: chat)
            while !Task.isCancelled {
                if service.ready { await service.refresh() }
                try? await Task.sleep(for: .seconds(10))
            }
        }
        .sheet(isPresented: $showAdd) { AddDeviceSheet() }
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
    }

    @ViewBuilder private func computerRow(_ entry: DeviceEntry) -> some View {
        switch entry.kind {
        case .thisComputer:
            VStack(alignment: .leading, spacing: 4) {
                HStack(alignment: .top) {
                    DeviceRowLabel(entry: entry, caption: "This Mac · runs Point Guard", highlighted: true)
                    Spacer()
                    if !service.ready { Text(service.phase).font(.caption).foregroundStyle(.secondary) }
                }
                if let message = service.reachabilityMessage {
                    Text(message).font(.caption).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true).textSelection(.enabled)
                }
            }
        default:
            if let machine = appState.machines.first(where: { $0.id.uuidString.lowercased() == entry.id }) {
                HStack(alignment: .top) {
                    DeviceRowLabel(entry: entry, caption: machine.deviceStatus)
                    Spacer()
                    Button("Remove…", role: .destructive) { removing = machine }
                }
            }
        }
    }

    private func controllerRow(_ entry: DeviceEntry, _ device: PiJSONValue) -> some View {
        let id = entry.id
        let busy = service.deviceUpdates.contains(id)
        let manages: Bool = { if case .bool(let allowed) = device["workspaceManagement"] { return allowed }; return false }()
        let level = PointGuardPhoneAccess.Level(terminals: device["terminals"].text ?? "off", workspaceManagement: manages)
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 12) {
                DeviceRowLabel(entry: entry)
                Spacer()
                Picker("Access", selection: Binding(
                    get: { level },
                    set: { next in Task { await service.setAccess(id, to: next) } }
                )) {
                    ForEach(PointGuardPhoneAccess.Level.allCases) { Text($0.title).tag($0) }
                }
                .labelsHidden().pickerStyle(.menu).fixedSize()
                .disabled(busy)
                Button("Revoke", role: .destructive) { Task { await service.revokeDevice(id) } }
                    .disabled(busy)
            }
            Text(PointGuardPhoneAccess.summary(terminals: level.terminals, workspaceManagement: level.workspaceManagement))
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            homeToggle(device, id: id, machineId: "local", name: "this Mac", busy: busy)
            // Point Guard keys homes by SSH machine, merged ones included so a grant can be turned
            // off; a mesh computer's home is C42's `machine_home`.
            ForEach(MeshMachines.homeGrantMachines(appState.machines.map(\.machine)), id: \.id) { machine in
                homeToggle(device, id: id, machineId: machine.id.uuidString.lowercased(), name: machine.name, busy: busy)
            }
        }
    }

    private func homeToggle(_ device: PiJSONValue, id: String, machineId: String, name: String, busy: Bool) -> some View {
        Toggle("Home on \(name)", isOn: Binding(
            get: { device["machineHomes"][machineId].text != nil },
            set: { enabled in Task { await service.setHomeAccess(id, machineId: machineId, enabled: enabled) } }
        ))
        .disabled(busy)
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

    var body: some View {
        GroupBox {
            VStack(alignment: .leading, spacing: 10) {
                if !live {
                    Text("Waiting for this computer's daemon…").font(.caption).foregroundStyle(.secondary)
                }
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
                if !catalog.devices.filter({ $0.source == .mesh }).isEmpty {
                    Divider()
                    ForEach(catalog.devices.filter { $0.source == .mesh }, id: \.id) { row in
                        deviceRow(row)
                    }
                }
            }
        } label: {
            Label("Mesh", systemImage: "point.3.connected.trianglepath.dotted")
        }
        .groupBoxStyle(SettingsGroupBoxStyle())
        .accessibilityIdentifier("devices-mesh")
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
                }
            }
        }
    }
}
#endif
