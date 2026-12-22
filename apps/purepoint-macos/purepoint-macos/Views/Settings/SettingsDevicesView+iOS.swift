#if os(iOS)
import SwiftUI

/// Settings › Devices on the iPad: its mesh and that mesh's machines, and the machines it reaches
/// over SSH. Add machine joins a mesh or adds a machine over SSH. The iPad hosts nothing, so it lists no phones or tablets.
struct SettingsDevicesView: View {
    @Environment(AppState.self) private var appState
    @State private var showAdd = false
    @State private var removing: MachineState?
    /// The computer whose Connection Log is open.
    @State private var showingLog: MachineState?

    private var catalog: DeviceCatalog {
        DeviceCatalog.build(
            thisComputer: nil,
            sshComputers: appState.sidebarMachines.filter { !$0.machine.isMesh }.map {
                DeviceCatalog.SSHComputer(id: $0.id.uuidString.lowercased(), name: $0.machine.name, sshHost: $0.machine.sshHost)
            })
    }

    var body: some View {
        let catalog = catalog
        VStack(alignment: .leading, spacing: 20) {
            HStack {
                Text("Devices").font(.system(size: 18, weight: .semibold))
                Spacer()
                Button("Add machine…") { showAdd = true }
                    .accessibilityIdentifier("devices-add")
            }
            Text("Machines run agents; this iPad controls them. Join your mesh and its machines appear in the sidebar, or add any machine over SSH.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)

            MeshDevicesBox(
                mesh: appState.deviceMesh, machines: appState.machines.filter(\.machine.isMesh),
                showLog: { showingLog = $0 })

            GroupBox {
                VStack(alignment: .leading, spacing: 10) {
                    if catalog.computers.isEmpty {
                        Text("No SSH machines. Choose Add machine to add one over SSH.")
                            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                    ForEach(Array(catalog.computers.enumerated()), id: \.element.id) { index, entry in
                        if index > 0 { Divider() }
                        computerRow(entry)
                    }
                }
            } label: {
                Label("Machines over SSH", systemImage: "desktopcomputer")
            }
            .groupBoxStyle(SettingsGroupBoxStyle())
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
