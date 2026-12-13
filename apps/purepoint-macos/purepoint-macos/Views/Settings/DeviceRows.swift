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
