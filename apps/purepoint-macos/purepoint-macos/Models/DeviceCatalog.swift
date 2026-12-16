import Foundation

/// How a device is reached (LANP-12/13). Shown as status only; routes are never managed
/// on their own. Labels follow the bridge's address rule (`bridge/endpoints.js` `hostClass`):
/// tailnet addresses and `*.ts.net` are Tailscale; private-network addresses and the Bonjour
/// `.local` name are the local network, shown as Wi-Fi.
nonisolated enum DeviceRoute: String, CaseIterable, Sendable {
    case wifi, tailscale, ssh

    var title: String {
        switch self {
        case .wifi: "Wi-Fi"
        case .tailscale: "Tailscale"
        case .ssh: "SSH"
        }
    }

    var symbol: String {
        switch self {
        case .wifi: "wifi"
        case .tailscale: "network"
        case .ssh: "terminal"
        }
    }

    /// The route an endpoint (`wss://host:port/v1`, or a bare host) uses; nil for loopback,
    /// public and malformed hosts, which are never phone routes.
    static func of(endpoint: String) -> DeviceRoute? {
        let host: String
        if endpoint.contains("://") {
            guard let parsed = URLComponents(string: endpoint)?.host, !parsed.isEmpty else { return nil }
            host = parsed
        } else {
            host = endpoint
        }
        return of(host: host.trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased())
    }

    /// Unique routes of `endpoints`, in the order they first appear (the bridge orders
    /// endpoints `.local` first, then LAN IPs, then tailnet).
    static func routes(for endpoints: [String]) -> [DeviceRoute] {
        var seen: [DeviceRoute] = []
        for route in endpoints.compactMap(of(endpoint:)) where !seen.contains(route) { seen.append(route) }
        return seen
    }

    /// "Wi-Fi · Tailscale", or nil when nothing listens.
    static func summary(for endpoints: [String]) -> String? {
        let routes = routes(for: endpoints)
        return routes.isEmpty ? nil : routes.map(\.title).joined(separator: " · ")
    }

    /// Labels follow the shared address rule (`PiConnectionAddress.hostClass`, tested against
    /// `address-rule/vectors.json`), so routes cannot drift from what the apps accept.
    private static func of(host: String) -> DeviceRoute? {
        switch PiConnectionAddress.hostClass(host) {
        case .tailnet: .tailscale
        case .privateNetwork, .local: .wifi
        case .loopback, nil: nil
        }
    }
}

/// One entry in Settings › Devices.
nonisolated struct DeviceEntry: Identifiable, Equatable, Sendable {
    nonisolated enum Kind: Equatable, Sendable {
        /// The Mac this app runs on, which hosts Point Guard.
        case thisComputer
        /// A computer added over SSH (`~/.pu/machines.json`).
        case sshComputer
    }

    let id: String
    let name: String
    let kind: Kind
    let routes: [DeviceRoute]
    /// Secondary line: the SSH destination or the endpoint to show.
    var detail: String?

    var symbol: String {
        switch kind {
        case .thisComputer: "desktopcomputer"
        case .sshComputer: "server.rack"
        }
    }
}

/// The computers Settings › Devices lists: this computer and those added over SSH. Phones and tablets are mesh devices, listed from the roster
/// (`MeshDeviceCatalog`, C47: no LANP pairing).
nonisolated struct DeviceCatalog: Equatable, Sendable {
    nonisolated struct SSHComputer: Sendable { let id: String; let name: String; let sshHost: String }

    var computers: [DeviceEntry] = []

    /// `thisComputer` is this Mac with its listening endpoints (nil on iPad). Computers list
    /// this Mac first, then SSH-added computers.
    static func build(thisComputer: (name: String, endpoints: [String])?,
                      sshComputers: [SSHComputer] = []) -> DeviceCatalog {
        var catalog = DeviceCatalog()
        if let thisComputer {
            catalog.computers.append(DeviceEntry(
                id: "this-computer", name: thisComputer.name, kind: .thisComputer,
                routes: DeviceRoute.routes(for: thisComputer.endpoints)))
        }
        catalog.computers += sshComputers.map {
            DeviceEntry(id: $0.id, name: $0.name, kind: .sshComputer, routes: [.ssh], detail: $0.sshHost)
        }
        return catalog
    }
}
