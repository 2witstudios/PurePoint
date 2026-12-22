import Foundation

/// The LANP address rule (LANP-1) the mesh models check endpoints with (`MeshInvite`,
/// `MeshMembershipModel`, `DeviceCatalog`). The iPhone app holds an identical copy
/// (`purepoint-mobile/PurePoint/MeshAddressRule.swift`).
// Nonisolated so the iPad's shared device-trust record can validate endpoints off the main actor.
// BEGIN shared address rule (LANP-1). Keep identical to `MeshAddressRule` in
// purepoint-mobile/PurePoint/MeshAddressRule.swift; both are checked against
// purepoint-mobile/address-rule/vectors.json, as is the bridge's endpoints.js.
/// Loopback, private-network (10/8, 172.16/12, 192.168/16, fc00::/7), tailnet (100.64/10,
/// fd7a:115c:a1e0::/48, `*.ts.net`) and single-label `.local` hosts are accepted. Public,
/// link-local, wildcard, multicast, zone-scoped, IPv4-mapped and malformed hosts are not.
/// An address never establishes identity: every endpoint still needs the pinned certificate
/// and the expected hostId.
nonisolated enum MeshAddressRule {
    enum HostClass: String, Sendable { case loopback, privateNetwork = "private", tailnet, local }
    static let maxEndpoints = 8

    static func url(_ input: String) -> URL? {
        guard let url = URL(string: input.trimmingCharacters(in: .whitespacesAndNewlines)),
              ["ws", "wss"].contains(url.scheme?.lowercased() ?? ""), let raw = url.host,
              url.user == nil, url.password == nil, url.query == nil, url.fragment == nil, url.path == "/v1" else { return nil }
        return hostClass(bareHost(raw)) == nil ? nil : url
    }

    /// The class of an endpoint URL's host, or nil when it has none or it is not allowed.
    static func hostClass(ofEndpoint endpoint: String) -> HostClass? {
        guard let raw = URL(string: endpoint)?.host else { return nil }
        return hostClass(bareHost(raw))
    }

    /// A URL host without the brackets of an IPv6 literal.
    private static func bareHost(_ raw: String) -> String {
        raw.hasPrefix("[") && raw.hasSuffix("]") ? String(raw.dropFirst().dropLast()) : raw
    }

    /// The class of a URL host given without brackets, or nil when it is not an allowed endpoint.
    static func hostClass(_ raw: String) -> HostClass? {
        let host = raw.lowercased()
        if host == "127.0.0.1" || host == "::1" || host == "localhost" { return .loopback }
        var v4 = in_addr()
        if inet_pton(AF_INET, host, &v4) == 1 {
            guard strictIPv4(host) else { return nil }
            let b = withUnsafeBytes(of: &v4) { Array($0) } // network byte order
            if b[0] == 100 && b[1] & 0xC0 == 64 { return .tailnet }
            if b[0] == 10 || (b[0] == 172 && b[1] & 0xF0 == 16) || (b[0] == 192 && b[1] == 168) { return .privateNetwork }
            return nil
        }
        var v6 = in6_addr()
        if inet_pton(AF_INET6, host, &v6) == 1 {
            // Zone IDs, IPv4-mapped and embedded dotted forms are never endpoints.
            guard !host.contains("%"), !host.contains(".") else { return nil }
            let b = withUnsafeBytes(of: &v6) { Array($0) }
            if b[0] == 0xFD && b[1] == 0x7A && b[2] == 0x11 && b[3] == 0x5C && b[4] == 0xA1 && b[5] == 0xE0 { return .tailnet }
            return b[0] & 0xFE == 0xFC ? .privateNetwork : nil
        }
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.allSatisfy(validLabel) else { return nil }
        if labels.count == 2 && labels[1] == "local" { return .local }
        if labels.count >= 3 && host.hasSuffix(".ts.net") { return .tailnet }
        return nil
    }

    /// The endpoint list of one pairing: 1–8 WSS endpoints that each pass the rule, are unique
    /// by `identity` (as the bridge compares normalized URLs) and include the single
    /// compatibility `endpoint`. The original strings are kept; only the comparison is canonical.
    static func validEndpoints(_ endpoints: [String], including endpoint: String) -> Bool {
        guard (1...maxEndpoints).contains(endpoints.count), endpoints.allSatisfy({ url($0)?.scheme == "wss" }) else { return false }
        let identities = endpoints.compactMap(identity)
        guard identities.count == endpoints.count, Set(identities).count == identities.count,
              let compatibility = identity(endpoint) else { return false }
        return identities.contains(compatibility)
    }

    /// The canonical form two endpoint strings are compared by: scheme and host lowercased,
    /// IPv6 literals in their compressed form, the default port dropped.
    static func identity(_ endpoint: String) -> String? {
        guard let url = url(endpoint), let scheme = url.scheme?.lowercased(), let raw = url.host else { return nil }
        var host = bareHost(raw).lowercased()
        var v6 = in6_addr()
        if inet_pton(AF_INET6, host, &v6) == 1 {
            var buffer = [CChar](repeating: 0, count: Int(INET6_ADDRSTRLEN))
            guard inet_ntop(AF_INET6, &v6, &buffer, socklen_t(buffer.count)) != nil else { return nil }
            host = "[" + String(decoding: buffer.prefix { $0 != 0 }.map { UInt8(bitPattern: $0) }, as: UTF8.self) + "]"
        }
        let defaultPort = scheme == "wss" ? 443 : 80
        let port = url.port.map { $0 == defaultPort ? "" : ":\($0)" } ?? ""
        return scheme + "://" + host + port + url.path
    }

    /// Four decimal octets 0–255 without leading zeros.
    private static func strictIPv4(_ host: String) -> Bool {
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        return parts.count == 4 && parts.allSatisfy { part in
            (1...3).contains(part.utf8.count) && part.utf8.allSatisfy { (48...57).contains($0) }
                && (part == "0" || part.utf8.first != 48) && (Int(part) ?? 256) <= 255
        }
    }

    /// A DNS label: 1–63 lowercase letters, digits or inner hyphens.
    private static func validLabel(_ label: Substring) -> Bool {
        let bytes = Array(label.utf8)
        func alnum(_ c: UInt8) -> Bool { (48...57).contains(c) || (97...122).contains(c) }
        guard (1...63).contains(bytes.count), let first = bytes.first, let last = bytes.last, alnum(first), alnum(last) else { return false }
        return bytes.allSatisfy { alnum($0) || $0 == 45 }
    }
}
// END shared address rule
