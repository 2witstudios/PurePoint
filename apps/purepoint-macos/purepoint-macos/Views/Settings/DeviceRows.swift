import SwiftUI

/// The parts every Settings › Devices row shares on Mac and iPad (LANP-12/13).

/// How a device is reached, as small status badges (never controls).
struct DeviceRouteBadges: View {
    let routes: [DeviceRoute]

    var body: some View {
        HStack(spacing: 4) {
            ForEach(routes, id: \.self) { route in
                Label(route.title, systemImage: route.symbol)
                    .font(.system(size: 10, weight: .medium))
                    .padding(.horizontal, 6).padding(.vertical, 2)
                    .background(Color.secondary.opacity(0.12), in: Capsule())
                    .foregroundStyle(.secondary)
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(routes.isEmpty ? "No routes" : "Reached over " + routes.map(\.title).joined(separator: " and "))
    }
}

/// Icon, name, optional secondary line and route badges for one device.
struct DeviceRowLabel: View {
    let entry: DeviceEntry
    var caption: String?
    var highlighted = false

    var body: some View {
        HStack(alignment: .top, spacing: 10) {
            Image(systemName: entry.symbol)
                .foregroundStyle(highlighted ? Color.accentColor : .secondary)
                .frame(width: 20)
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 6) {
                    Text(entry.name).lineLimit(1)
                    if !entry.routes.isEmpty { DeviceRouteBadges(routes: entry.routes) }
                }
                if let caption {
                    Text(caption).font(.caption).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
                if let detail = entry.detail {
                    Text(detail).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                        .lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                }
            }
        }
    }
}

extension MachineState {
    /// A short connection status for its Devices row.
    var deviceStatus: String {
        switch state {
        case .connected(let availability): availability == .running ? "Connected" : "Connected · daemon not running"
        case .connecting: "Connecting…"
        case .waitingForNetwork: "Waiting for a network"
        case .offline: "Offline"
        case .disconnected: "Not connected"
        }
    }
}

/// An SSH computer's connection controls (MESH-ONE), moved from its sidebar row: `leading`
/// (the Mac's Home), Connect or Disconnect, Start Daemon while it is stopped, Show Hidden
/// Projects, Connection Log, and Dismiss Error under the error it shows.
struct SSHMachineControls<Leading: View>: View {
    let machine: MachineState
    let showLog: () -> Void
    @ViewBuilder var leading: () -> Leading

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
            leading()
            if machine.isConnectedOrConnecting {
                Button("Disconnect") { machine.disconnect(remember: true) }
            } else {
                Button("Connect") { machine.connect() }
            }
            if machine.state == .connected(.stopped) {
                Button(machine.isStartingDaemon ? "Starting Daemon\u{2026}" : "Start Daemon") { machine.startDaemon() }
                    .disabled(machine.isStartingDaemon)
            }
            if machine.hiddenProjectCount > 0 {
                Button("Show Hidden Projects (\(machine.hiddenProjectCount))") { machine.showHiddenProjects() }
            }
            Button("Connection Log\u{2026}", action: showLog)
        }
        .controlSize(.small)
    }
}

extension SSHMachineControls where Leading == EmptyView {
    init(machine: MachineState, showLog: @escaping () -> Void) {
        self.init(machine: machine, showLog: showLog) { EmptyView() }
    }
}
