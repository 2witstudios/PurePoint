#if os(iOS)
import SwiftUI

/// Settings › Devices on the iPad: the computers it reaches over SSH, and its mesh, where it
/// opens a computer for agents, terminals and Point Guard (C47). Add computer joins a mesh or
/// adds a computer over SSH. The iPad hosts nothing, so it lists no phones or tablets.
struct SettingsDevicesView: View {
    @Environment(AppState.self) private var appState
    @State private var showAdd = false
    @State private var removing: MachineState?
    /// The computer whose Connection Log is open.
    @State private var showingLog: MachineState?

    private var catalog: DeviceCatalog {
        DeviceCatalog.build(
            thisComputer: nil,
            sshComputers: appState.machines.map {
                DeviceCatalog.SSHComputer(id: $0.id.uuidString.lowercased(), name: $0.machine.name, sshHost: $0.machine.sshHost)
            })
    }

    var body: some View {
        let catalog = catalog
        VStack(alignment: .leading, spacing: 20) {
            HStack {
                Text("Devices").font(.system(size: 18, weight: .semibold))
                Spacer()
                Button("Add computer…") { showAdd = true }
                    .accessibilityIdentifier("devices-add")
            }
            Text("Computers run agents; this iPad controls them. Join your mesh to open a computer, or add any computer over SSH.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)

            GroupBox {
                VStack(alignment: .leading, spacing: 10) {
                    if catalog.computers.isEmpty {
                        Text("No SSH computers yet. Choose Add computer to join a mesh or add one over SSH.")
                            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    ForEach(Array(catalog.computers.enumerated()), id: \.element.id) { index, entry in
                        if index > 0 { Divider() }
                        computerRow(entry)
                    }
                }
            } label: {
                Label("Computers", systemImage: "desktopcomputer")
            }
            .groupBoxStyle(SettingsGroupBoxStyle())

            MeshDevicesBox(mesh: appState.deviceMesh)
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
        .sheet(item: $showingLog) { machine in
            MachineConnectionLogView(machine: machine) { showingLog = nil }
        }
    }

    @ViewBuilder private func computerRow(_ entry: DeviceEntry) -> some View {
        if let machine = appState.machines.first(where: { $0.id.uuidString.lowercased() == entry.id }) {
            VStack(alignment: .leading, spacing: 6) {
                HStack(alignment: .top) {
                    DeviceRowLabel(entry: entry, caption: machine.deviceStatus)
                    Spacer()
                    Button("Remove…", role: .destructive) { removing = machine }
                }
                SSHMachineControls(machine: machine, showLog: { showingLog = machine }) {
                    // The iPad has no Home launcher: Home opens the newest Home session, if any.
                    if appState.newestHomeWorkspaceId(on: machine) != nil {
                        Button("Home") { appState.openNewestHomeSession(on: machine) }
                    }
                }
            }
        }
    }
}
#endif
