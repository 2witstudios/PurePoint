import Foundation

// How a terminal's output reaches the main thread (PERF-NAV-6) and when its spinner shows
// (PERF-NAV-2). The attach session buffers off the main thread and feeds a visible terminal
// at most once per frame; a hidden one keeps its bytes until it is shown.

/// Output waiting to be drawn by one terminal, oldest first.
nonisolated struct TerminalFeedBuffer: Sendable {
    /// The daemon replays at most this much on attach (`output_buffer.rs`), so holding more
    /// for a hidden terminal would keep bytes a fresh replay could not.
    static let hiddenCapacity = 4 * 1024 * 1024
    /// The most one feed hands to the terminal, so a large backlog is drawn over several
    /// frames instead of stalling one.
    static let maxBytesPerFeed = 256 * 1024

    let capacity: Int
    private var bytes: [UInt8] = []
    private var hasLiveBytes = false
    /// More arrived than fits. The bytes were dropped (cutting the oldest would split an
    /// escape sequence), and the terminal must be redrawn from the daemon's replay.
    private(set) var overflowed = false

    init(capacity: Int = Self.hiddenCapacity) {
        self.capacity = capacity
    }

    var isEmpty: Bool { bytes.isEmpty }
    var count: Int { bytes.count }

    /// `live`: the bytes are new output, not the replay every attach starts with.
    mutating func append(_ chunk: [UInt8], live: Bool) {
        guard !overflowed, !chunk.isEmpty else { return }
        bytes.append(contentsOf: chunk)
        if live { hasLiveBytes = true }
        if bytes.count > capacity {
            bytes = []
            hasLiveBytes = false
            overflowed = true
        }
    }

    /// Up to `max` of the oldest bytes, and whether any live output is still pending.
    mutating func take(max: Int) -> (bytes: [UInt8], live: Bool)? {
        guard !bytes.isEmpty else { return nil }
        let n = min(max, bytes.count)
        let feed = Array(bytes.prefix(n))
        bytes.removeFirst(n)
        let live = hasLiveBytes
        if bytes.isEmpty { hasLiveBytes = false }
        return (feed, live)
    }

    /// Forget everything, including an overflow (a replay is about to redraw the terminal).
    mutating func reset() {
        bytes = []
        hasLiveBytes = false
        overflowed = false
    }
}

nonisolated enum TerminalFeedClock {
    static let frame: Duration = .milliseconds(16)
    /// How often hidden output may tell the app (the tab bar's unseen-output dot).
    static let hiddenNoteInterval: Duration = .milliseconds(250)

    /// How long to wait so a terminal is fed at most once per frame.
    static func delay(sinceLastFeed elapsed: Duration?) -> Duration {
        guard let elapsed, elapsed < frame else { return .zero }
        return frame - elapsed
    }

    static func shouldNoteHiddenOutput(sinceLastNote elapsed: Duration?) -> Bool {
        guard let elapsed else { return true }
        return elapsed >= hiddenNoteInterval
    }
}

/// A terminal waiting for its first output shows a spinner only once the wait is noticeable;
/// output that arrives sooner draws with no spinner at all.
nonisolated enum TerminalSpinnerPolicy {
    static let delay: Duration = .milliseconds(150)

    static func shouldShow(hasOutput: Bool, elapsed: Duration) -> Bool {
        !hasOutput && elapsed >= delay
    }
}
