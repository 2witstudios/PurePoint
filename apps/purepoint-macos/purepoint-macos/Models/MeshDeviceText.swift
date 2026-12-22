import Foundation

/// The words Settings › Devices shows for a mesh row (C44). Pure, so it is tested without a view.
nonisolated enum MeshDeviceText {
    /// C30's label for a remote ID: `<name>:<id>`.
    static func label(name: String, memberId: String) -> String { name + ":" + memberId }

    /// The row's state in a few words: "Checking…" before the first probe, the C43 table's
    /// title when a refusal names a listed code, else the C31 state.
    static func state(_ row: MeshDeviceCatalog.ComputerRow) -> String? {
        if row.source == .this { return "This machine" }
        if row.checking { return "Checking…" }
        guard let state = row.state else { return nil }
        if let error = row.error,
            let shown = MeshErrors.present(code: error.code, computerName: row.name, detail: nil)
        {
            return shown.title
        }
        return switch state {
        case .ok: "Connected"
        case .unreachable: "Can't reach \(row.name)"
        case .timeout: "Timed out"
        case .notGranted: "Not allowed on \(row.name)"
        case .revoked: "Removed from the mesh"
        case .identity: "\(row.name) answered with the wrong identity"
        case .version: "\(row.name) runs an older PurePoint"
        case .expired: "Certificate expired"
        case .notListed: "\(row.name) doesn't know this machine yet"
        case .error: "Error"
        case .current: "This machine"
        }
    }

    /// What went wrong, under the state: the C43 table's message for a listed code, else the
    /// daemon's message with its code. Nil with no error. An `error` row is shown this way and
    /// never as offline (#561 gate ruling).
    static func problem(_ row: MeshDeviceCatalog.ComputerRow) -> String? {
        guard let error = row.error else { return nil }
        // Not a failure: the policy that added this machine is on its way (V9).
        if row.state == .notListed { return "It will once it gets the mesh policy that added this machine." }
        guard let shown = MeshErrors.present(code: error.code, computerName: row.name, detail: nil) else {
            return "\(error.message) (\(error.code))"
        }
        return shown.message
    }

    /// How it is reached and how it answered: route, round trip, versions, last seen.
    static func details(_ row: MeshDeviceCatalog.ComputerRow, now: Date = Date()) -> [String] {
        var parts: [String] = []
        switch row.route {
        case .direct?: parts.append(row.address.map { "Direct · \($0)" } ?? "Direct")
        case .hub?: parts.append("Through the hub")
        case nil: break
        }
        if let rtt = row.rttMs { parts.append("\(rtt) ms") }
        if let version = row.daemonVersion { parts.append("PurePoint \(version)") }
        if let policy = row.policyVersion { parts.append("Policy \(policy)") }
        if row.state != .ok, let seen = row.lastSeen { parts.append("Last seen " + ago(seen, now: now)) }
        return parts
    }

    /// The routes it tried and why each was skipped.
    static func tried(_ row: MeshDeviceCatalog.ComputerRow) -> String? {
        guard !row.tried.isEmpty else { return nil }
        let reasons = row.tried.map { tried -> String in
            let why = switch tried.skipped {
            case "identity": "wrong identity"
            case "rule": "not allowed by a rule"
            case "timeout": "timed out"
            case "version": "no common protocol"
            case "unreachable": "unreachable"
            default: "skipped"
            }
            return tried.candidate + (tried.route == .hub ? " through the hub" : "") + " (\(why))"
        }
        return "Tried " + reasons.joined(separator: ", ")
    }

    /// "Admin", and when the certificate expires.
    static func membership(admin: Bool, certNotAfter: Int64?, now: Date = Date()) -> String? {
        var parts: [String] = []
        if admin { parts.append("Admin") }
        if let expiry = certNotAfter {
            let date = Date(timeIntervalSince1970: TimeInterval(expiry))
            let day = date.formatted(.dateTime.year().month(.abbreviated).day())
            parts.append(date < now ? "Certificate expired \(day)" : "Certificate until \(day)")
        }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// Seconds since `unix`, in words.
    static func ago(_ unix: Int64, now: Date) -> String {
        let seconds = max(0, Int(now.timeIntervalSince1970) - Int(unix))
        switch seconds {
        case ..<60: return "just now"
        case ..<3600: return "\(seconds / 60) min ago"
        case ..<86_400: return "\(seconds / 3600) h ago"
        default: return "\(seconds / 86_400) d ago"
        }
    }
}
