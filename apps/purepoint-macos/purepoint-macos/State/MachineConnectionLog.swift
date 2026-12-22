import Foundation

/// One failure in a machine's connection log: when it happened, its short name, the reason, and
/// how long the machine took to connect again (MACH-018).
nonisolated struct MachineConnectionLogEntry: Identifiable, Equatable, Sendable {
    let id: Int
    let time: Date
    /// The mesh table's title (C43), "Offline" or "Network".
    let title: String
    let message: String
    /// The same failure again, before the machine recovered.
    var repeats = 0
    /// How long after `time` the machine connected again; nil while it is still down, or when
    /// the outage ended without a recovery (the user disconnected).
    var recoveredAfter: TimeInterval?
    /// The machine has not connected again since, and the user has not disconnected it.
    var isOpen = true
}

/// A machine's in-memory connection log: the last 50 failures and their recoveries, oldest
/// first (MACH-018). Each distinct failure of an outage is an entry (a dropped link, then a
/// refusal, say); the same failure repeated only counts again.
nonisolated struct MachineConnectionLog: Equatable, Sendable {
    static let capacity = 50

    private(set) var entries: [MachineConnectionLogEntry] = []
    private var nextId = 0

    var newestFirst: [MachineConnectionLogEntry] { entries.reversed() }

    /// Whether the machine is down since the newest entry.
    var isDown: Bool { entries.last?.isOpen == true }

    /// A failed attempt or a dropped connection.
    mutating func recordFailure(title: String, message: String, at time: Date) {
        if let last = entries.indices.last, entries[last].isOpen, entries[last].title == title,
            entries[last].message == message
        {
            entries[last].repeats += 1
            return
        }
        nextId += 1
        entries.append(MachineConnectionLogEntry(id: nextId, time: time, title: title, message: message))
        if entries.count > Self.capacity { entries.removeFirst(entries.count - Self.capacity) }
    }

    /// The machine connected again: every failure of the outage is recovered.
    mutating func recordRecovery(at time: Date) {
        for index in entries.indices where entries[index].isOpen {
            entries[index].isOpen = false
            entries[index].recoveredAfter = max(0, time.timeIntervalSince(entries[index].time))
        }
    }

    /// The user disconnected: the outage ends without a recovery.
    mutating func recordEnded() {
        for index in entries.indices where entries[index].isOpen {
            entries[index].isOpen = false
        }
    }

    /// The log's words for an entry's outcome.
    static func outcome(of entry: MachineConnectionLogEntry) -> String {
        if let recoveredAfter = entry.recoveredAfter { return "Recovered after " + duration(recoveredAfter) }
        return entry.isOpen ? "Not recovered yet" : "Disconnected before recovering"
    }

    /// "<1 s", "12 s", "3 min 4 s", "2 h 5 min".
    static func duration(_ seconds: TimeInterval) -> String {
        guard seconds >= 1 else { return "<1 s" }
        let total = Int(seconds.rounded())
        if total < 60 { return "\(total) s" }
        if total < 3600 { return total % 60 == 0 ? "\(total / 60) min" : "\(total / 60) min \(total % 60) s" }
        let minutes = (total % 3600) / 60
        return minutes == 0 ? "\(total / 3600) h" : "\(total / 3600) h \(minutes) min"
    }
}
