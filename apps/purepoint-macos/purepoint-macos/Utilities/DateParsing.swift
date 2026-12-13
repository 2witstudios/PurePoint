import Foundation

/// Shared date parsing for timestamps read from agent transcripts and indexes.
nonisolated enum DateParsing {
    /// Parses an RFC 3339 / ISO 8601 internet date-time, with or without
    /// fractional seconds (e.g. `2026-03-01T09:00:00.123Z`, `2026-03-01T09:00:00Z`,
    /// `2026-03-01T09:00:00+02:00`). Returns nil when the string is not a valid timestamp.
    static func iso8601(_ value: String) -> Date? {
        lock.withLock {
            fractionalSecondsFormatter.date(from: value) ?? plainFormatter.date(from: value)
        }
    }

    // ISO8601DateFormatter is expensive to create and not thread-safe across concurrent
    // callers (the session indexers parse in parallel), so guard the cached pair with a lock.
    private static let lock = NSLock()

    private static let fractionalSecondsFormatter: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter
    }()

    private static let plainFormatter: ISO8601DateFormatter = {
        let formatter = ISO8601DateFormatter()
        formatter.formatOptions = [.withInternetDateTime]
        return formatter
    }()
}
