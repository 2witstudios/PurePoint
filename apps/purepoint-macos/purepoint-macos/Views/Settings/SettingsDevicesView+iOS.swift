#if os(iOS)
import SwiftUI

/// Settings › Devices on the iPad (LANP-13): the computers this iPad controls, which Mac
/// Point Guard uses, and this iPad's access there. Add computer pairs a Mac by code or adds
/// any computer over SSH. The iPad hosts nothing, so it lists no phones or tablets.
struct SettingsDevicesView: View {
    @Environment(AppState.self) private var appState

    var body: some View {
        DevicesList(chat: appState.pointGuardChat)
    }
}

private struct DevicesList: View {
    @Environment(AppState.self) private var appState
    @ObservedObject var chat: PiChatModel
    @State private var showAdd = false
    @State private var renaming: PiPairedMac?
    @State private var machineName = ""
    @State private var removing: MachineState?

    private var catalog: DeviceCatalog {
        DeviceCatalog.build(
            thisComputer: nil,
            sshComputers: appState.machines.map {
                DeviceCatalog.SSHComputer(id: $0.id.uuidString.lowercased(), name: $0.machine.name, sshHost: $0.machine.sshHost)
            },
            pairedComputers: chat.pairedMacs.machines.map {
                DeviceCatalog.PairedComputer(id: $0.id, name: $0.name, endpoints: $0.allEndpoints)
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
            Text("Computers run agents; this iPad controls them. Pair a Mac with a code on the same Wi-Fi or Tailscale network, or add any computer over SSH.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if let error = chat.error { Text(error).foregroundStyle(.red).textSelection(.enabled) }

            GroupBox {
                VStack(alignment: .leading, spacing: 10) {
                    if catalog.computers.isEmpty {
                        Text("No computers yet. Choose Add computer to pair a Mac or add one over SSH.")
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

            if chat.pairedMacs.selected != nil {
                GroupBox {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack {
                            Label(chat.connectionStatus, systemImage: chat.connected ? "checkmark.circle" : "circle")
                            Spacer()
                            if chat.connected {
                                Button("Disconnect") { chat.disconnect() }
                                Button("Reconnect") { chat.disconnect(); chat.connect() }
                            } else if !chat.repairRequired {
                                Button("Connect / Retry") { chat.connect() }
                            }
                        }
                        if chat.connected, let grant = chat.terminalsGrant {
                            HStack {
                                Text("Agents and terminals")
                                Spacer()
                                Text(Self.grantName(grant)).foregroundStyle(.secondary)
                            }
                            .help("Your Mac sets this iPad's access in Settings › Devices.")
                        }
                    }
                } label: {
                    Label("Point Guard on \(chat.pairedMacs.selected?.name ?? "your Mac")", systemImage: "checkmark.shield")
                }
                .groupBoxStyle(SettingsGroupBoxStyle())
            }
        }
        .sheet(isPresented: $showAdd) { AddDeviceSheet() }
        .alert("Mac name", isPresented: Binding(get: { renaming != nil }, set: { if !$0 { renaming = nil } })) {
            TextField("Name", text: $machineName)
            Button("Save") {
                if let machine = renaming { chat.renameMac(machine.id, name: machineName) }
                renaming = nil
            }.disabled(PiPairedMac.normalizedName(machineName).isEmpty)
            Button("Cancel", role: .cancel) { renaming = nil }
        } message: {
            Text("Choose a name to recognize this Mac on your iPad. Up to 60 characters.")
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
    }

    @ViewBuilder private func computerRow(_ entry: DeviceEntry) -> some View {
        switch entry.kind {
        case .pairedComputer:
            if let machine = chat.pairedMacs.machines.first(where: { $0.id == entry.id }) {
                pairedMacRow(entry, machine)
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

    private func pairedMacRow(_ entry: DeviceEntry, _ machine: PiPairedMac) -> some View {
        let selected = chat.pairedMacs.selectedId == machine.id
        return HStack(alignment: .top) {
            DeviceRowLabel(entry: entry, caption: "Mac · runs Point Guard", highlighted: selected)
            Spacer()
            if selected {
                Text(chat.connected ? "Connected" : chat.repairRequired ? "Re-pair required" : "Selected")
                    .foregroundStyle(chat.repairRequired ? Color.red : .secondary)
            } else {
                Button("Connect") { chat.selectMac(machine.id) }
            }
            Button("Rename") { machineName = machine.name; renaming = machine }
            Button("Forget", role: .destructive) { chat.forgetMac(machine.id) }
                .help("Remove this Mac and its credential from this iPad. Revoke the iPad in Settings › Devices on the Mac too.")
        }
    }

    private static func grantName(_ grant: String) -> String {
        switch grant {
        case "view": return "View"
        case "control": return "Control"
        default: return "Off"
        }
    }
}
#endif
