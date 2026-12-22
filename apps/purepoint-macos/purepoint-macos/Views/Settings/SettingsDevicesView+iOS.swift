#if os(iOS)
import SwiftUI

/// Settings › Devices on the iPad: its mesh and that mesh's machines. The iPad hosts nothing, so it
/// lists no phones or tablets.
struct SettingsDevicesView: View {
    @Environment(AppState.self) private var appState
    @State private var showAdd = false
    /// The computer whose Connection Log is open.
    @State private var showingLog: MachineState?

    var body: some View {
        VStack(alignment: .leading, spacing: 20) {
            HStack {
                Text("Devices").font(.system(size: 18, weight: .semibold))
                Spacer()
                Button("Add machine…") { showAdd = true }
                    .accessibilityIdentifier("devices-add")
            }
            Text("Machines run agents; this iPad controls them. Join your mesh and its machines appear in the sidebar.")
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)

            MeshDevicesBox(mesh: appState.deviceMesh, machines: appState.machines, showLog: { showingLog = $0 })
        }
        .sheet(isPresented: $showAdd) { AddDeviceSheet() }
        .sheet(item: $showingLog) { machine in
            MachineConnectionLogView(machine: machine) { showingLog = nil }
        }
    }
}
#endif
