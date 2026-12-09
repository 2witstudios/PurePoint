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
        /// A Mac this iPad paired with by code.
        case pairedComputer
        case phone
        case tablet

        var isComputer: Bool { self == .thisComputer || self == .sshComputer || self == .pairedComputer }
    }

    let id: String
    let name: String
    let kind: Kind
    let routes: [DeviceRoute]
    /// Secondary line: the SSH destination or the endpoint to show.
    var detail: String?

    var symbol: String {
        switch kind {
        case .thisComputer, .pairedComputer: "desktopcomputer"
        case .sshComputer: "server.rack"
        case .phone: "iphone"
        case .tablet: "ipad"
        }
    }
}

/// Devices grouped as the one Devices place lists them (LANP-12/13): Computers run agents;
/// Phones & tablets control computers.
nonisolated struct DeviceCatalog: Equatable, Sendable {
    nonisolated struct SSHComputer: Sendable { let id: String; let name: String; let sshHost: String }
    nonisolated struct PairedComputer: Sendable { let id: String; let name: String; let endpoints: [String] }
    nonisolated struct Controller: Sendable { let id: String; let name: String }

    var computers: [DeviceEntry] = []
    var phonesAndTablets: [DeviceEntry] = []

    /// `thisComputer` is this Mac with its listening endpoints (nil on iPad). Computers list
    /// this Mac first, then SSH-added and paired computers; controllers are paired phones and
    /// tablets, a tablet when its name says iPad (the name the device paired with).
    static func build(thisComputer: (name: String, endpoints: [String])?,
                      sshComputers: [SSHComputer] = [],
                      pairedComputers: [PairedComputer] = [],
                      controllers: [Controller] = []) -> DeviceCatalog {
        var catalog = DeviceCatalog()
        if let thisComputer {
            catalog.computers.append(DeviceEntry(
                id: "this-computer", name: thisComputer.name, kind: .thisComputer,
                routes: DeviceRoute.routes(for: thisComputer.endpoints)))
        }
        catalog.computers += sshComputers.map {
            DeviceEntry(id: $0.id, name: $0.name, kind: .sshComputer, routes: [.ssh], detail: $0.sshHost)
        }
        catalog.computers += pairedComputers.map {
            DeviceEntry(id: $0.id, name: $0.name, kind: .pairedComputer,
                        routes: DeviceRoute.routes(for: $0.endpoints), detail: $0.endpoints.first)
        }
        catalog.phonesAndTablets = controllers.map {
            DeviceEntry(id: $0.id, name: $0.name,
                        kind: $0.name.localizedCaseInsensitiveContains("ipad") ? .tablet : .phone, routes: [])
        }
        return catalog
    }
}

/// The text form of a pairing code, for Copy on the Mac and Paste or typing on a phone or
/// tablet. Matches `pu phone pair --text` and the iPhone's `PairingCode.pastePrefix`.
nonisolated enum DevicePairingText {
    static let prefix = "purepoint-pair:"

    static func text(payload: String) -> String { prefix + payload }

    /// The QR JSON inside pasted or typed text: surrounding whitespace trimmed and the
    /// `purepoint-pair:` prefix dropped when present. Validation stays with the code parser.
    static func json(from text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.hasPrefix(prefix) ? String(trimmed.dropFirst(prefix.count)) : trimmed
    }
}
