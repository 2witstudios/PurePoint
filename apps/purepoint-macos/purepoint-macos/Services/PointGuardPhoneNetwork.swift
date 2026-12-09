#if os(macOS)
import Foundation
import SystemConfiguration

/// How the bridge offers phone and tablet access (LANP-7): the listener environment it is
/// launched with and the "Allow phones on this network" setting.
nonisolated enum PointGuardPhoneNetwork {
    /// UserDefaults key for "Allow phones on this network". Absent means on (plan D1).
    static let allowsLANKey = "pointGuardAllowPhonesOnNetwork"

    /// Listener settings the app owns; inherited values are always dropped first.
    static let environmentNames = ["PI_MOBILE_HOST", "PI_MOBILE_HOSTS", "PI_MOBILE_LAN", "PI_MOBILE_LOCAL_NAME"]

    static func allowsLAN(_ defaults: UserDefaults) -> Bool {
        defaults.object(forKey: allowsLANKey) as? Bool ?? true
    }

    /// `base` with the bridge's listener settings: the verified tailnet address as an
    /// explicit host, `PI_MOBILE_LAN=off` when phones on this network are turned off (the
    /// bridge then listens on tailnet addresses only), else this Mac's Bonjour name so the
    /// pairing code carries `<name>.local`. With LAN on the bridge finds and rebinds the
    /// private-network addresses itself.
    static func environment(_ base: [String: String], tailnet: String?, allowsLAN: Bool,
                            localName: String?) -> [String: String] {
        var environment = base
        for name in environmentNames { environment.removeValue(forKey: name) }
        if let tailnet = tailnet?.trimmingCharacters(in: .whitespacesAndNewlines), !tailnet.isEmpty {
            environment["PI_MOBILE_HOSTS"] = tailnet
        }
        if !allowsLAN {
            environment["PI_MOBILE_LAN"] = "off"
        } else if let name = localName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
            environment["PI_MOBILE_LOCAL_NAME"] = name
        }
        return environment
    }

    /// This Mac's Bonjour LocalHostName (`studio`, without `.local`), or nil.
    static func localHostName() -> String? {
        guard let name = SCDynamicStoreCopyLocalHostName(nil) as String? else { return nil }
        return name.isEmpty ? nil : name
    }

    /// Why phones and tablets cannot reach this Mac right now, or nil when they can (or the
    /// bridge has not reported yet). The bridge's own recovery wins; without one, LAN off and
    /// no tailnet is the only case that mentions Tailscale.
    static func reachabilityMessage(ready: Bool, endpoints: [String], recovery: String?, allowsLAN: Bool) -> String? {
        guard ready else { return nil }
        if let recovery, !recovery.isEmpty { return recovery }
        guard endpoints.isEmpty else { return nil }
        return allowsLAN
            ? "No Wi-Fi or wired network address is available on this Mac. Join a network or connect Tailscale; phone access starts automatically."
            : "Phones on this network are turned off, and Tailscale is not connected. Connect Tailscale, or turn on Allow phones on this network in Point Guard settings."
    }
    /// The caption under "Allow phones on this network". While a change waits for Apply and
    /// restart (`pending`), it says the running bridge still uses the other setting.
    static func caption(allowsLAN: Bool, pending: Bool, computer: String) -> String {
        switch (allowsLAN, pending) {
        case (true, false):
            return "Phones and tablets on the same Wi-Fi or Tailscale network can reach this \(computer). Turn off to allow Tailscale only."
        case (false, false):
            return "Only phones and tablets on your Tailscale network can reach this \(computer)."
        case (true, true):
            return "Saved. Phones and tablets on this network can reach this \(computer) after Point Guard restarts."
        case (false, true):
            return "Saved. Phones and tablets on this network can still reach this \(computer) until Point Guard restarts."
        }
    }

    /// Whether changing the setting to `allowed` needs a restart: only when a launch already
    /// passed a different value to the bridge (nil: no launch has read it yet).
    static func needsRestart(launched: Bool?, allowed: Bool) -> Bool {
        launched.map { $0 != allowed } ?? false
    }
}
#endif
