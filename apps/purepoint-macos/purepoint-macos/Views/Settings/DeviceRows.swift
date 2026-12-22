import SwiftUI

extension MachineState {
    /// A short connection status for its Devices row.
    var deviceStatus: String {
        switch state {
        case .connected(.running): "Connected"
        case .connected(.incompatible): "Needs update"
        case .connecting: "Connecting…"
        case .waitingForNetwork: "Waiting for a network"
        case .offline: "Offline"
        case .disconnected: "Not connected"
        }
    }
}

/// A machine's connection controls (MESH-ONE): Connect or Disconnect, Show Hidden Projects,
/// Connection Log, and Dismiss Error under the error it shows.
struct MachineControls: View {
    let machine: MachineState
    let showLog: () -> Void

    var body: some View {
        if let error = machine.actionError {
            HStack(spacing: 6) {
                Text(error).font(.caption).foregroundStyle(.red).textSelection(.enabled)
                    .fixedSize(horizontal: false, vertical: true)
                Button("Dismiss Error") { machine.actionError = nil }
            }
            .controlSize(.small)
        }
        HStack(spacing: 8) {
            if machine.isConnectedOrConnecting {
                Button("Disconnect") { machine.disconnect(remember: true) }
            } else {
                Button("Connect") { machine.connect() }
            }
            if machine.hiddenProjectCount > 0 {
                Button("Show Hidden Projects (\(machine.hiddenProjectCount))") { machine.showHiddenProjects() }
            }
            Button("Connection Log\u{2026}", action: showLog)
        }
        .controlSize(.small)
    }
}
