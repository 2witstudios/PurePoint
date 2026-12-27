import Foundation

/// The words Settings › Machines & devices shows for a mesh row (C44). Pure, so it is tested without a view.
nonisolated enum MeshDeviceText {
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

    /// Why a route was skipped, as the daemon said it; "skipped" for a reason this build doesn't know.
    static func skipped(_ reason: String) -> String {
        switch reason {
        case "identity": "wrong identity"
        case "rule": "not allowed by a rule"
        case "timeout": "timed out"
        case "version": "no common protocol"
        case "unreachable": "unreachable"
        default: "skipped"
        }
    }

    /// "Valid until Dec 15, 2028", or that it expired.
    static func certificate(_ notAfter: Int64, now: Date = Date()) -> String {
        let date = Date(timeIntervalSince1970: TimeInterval(notAfter))
        return date < now ? "Expired \(day(notAfter))" : "Valid until \(day(notAfter))"
    }

    /// "Dec 15, 2028".
    static func day(_ unix: Int64) -> String {
        Date(timeIntervalSince1970: TimeInterval(unix)).formatted(.dateTime.year().month(.abbreviated).day())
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
