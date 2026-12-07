import Foundation

// How a terminal's output reaches the main thread (PERF-NAV-6) and when its spinner shows
// (PERF-NAV-2). The attach session buffers off the main thread and feeds a visible terminal
// at most once per frame; a hidden one keeps its bytes until it is shown.

/// Output waiting to be drawn by one terminal, oldest first.
nonisolated struct TerminalFeedBuffer: Sendable {
    /// The most the daemon replays on attach (`output_buffer.rs`).
    static let daemonReplayCap = 4 * 1024 * 1024
    /// What a hidden terminal holds before it gives up and asks for a fresh replay: a whole
    /// replay plus as much live output again, so attaching a long-running agent off screen
    /// (a prewarm, a background tab) never overflows on its replay or its first live bytes.
    static let hiddenCapacity = 2 * daemonReplayCap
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
    /// `capped`: false while the terminal is on screen and drained every frame, where
    /// dropping bytes would only trade a slow main thread for a replay that is slower still.
    mutating func append(_ chunk: [UInt8], live: Bool, capped: Bool = true) {
        guard !overflowed, !chunk.isEmpty else { return }
        bytes.append(contentsOf: chunk)
        if live { hasLiveBytes = true }
        if capped, bytes.count > capacity {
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
