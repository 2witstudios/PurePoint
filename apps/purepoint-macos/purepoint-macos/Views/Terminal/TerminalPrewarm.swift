import Foundation

// Hover prewarm (PERF-NAV-2): resting the pointer on a sidebar row creates and attaches its
// agents' terminals off screen, so the click finds them drawn. Mac only; the iPad has no hover.

nonisolated enum TerminalPrewarm {
    /// An agent whose terminal can be drawn now and is not already cached. A suspended agent
    /// has no terminal until it is resumed, a chat agent has none at all, and an agent on a
    /// disconnected machine cannot be reached.
    static func isEligible(_ agent: AgentModel?, hasView: Bool, isUnavailable: Bool) -> Bool {
        guard let agent, !hasView, !isUnavailable else { return false }
        return agent.status.isAlive && !agent.suspended && !agent.isChat
    }
}

/// Prewarmed terminals that have not been shown yet, least recently prewarmed first.
nonisolated struct TerminalPrewarmSet: Sendable {
    static let defaultCapacity = 4

    let capacity: Int
    private(set) var ids: [String] = []

    init(capacity: Int = Self.defaultCapacity) {
        self.capacity = capacity
    }

    func contains(_ id: String) -> Bool { ids.contains(id) }

    /// Records a prewarm as the most recent; returns the prewarms to tear down.
    mutating func insert(_ id: String) -> [String] {
        ids.removeAll { $0 == id }
        ids.append(id)
        let excess = max(0, ids.count - capacity)
        let evicted = Array(ids.prefix(excess))
        ids.removeFirst(excess)
        return evicted
    }

    /// The terminal was shown (or removed): it is an ordinary cached view now.
    mutating func remove(_ id: String) {
        ids.removeAll { $0 == id }
    }
}

/// The sidebar's hover timer: which row the pointer rests on and whether its prewarm is due.
nonisolated struct SidebarHoverPrewarm: Sendable {
    static let delay: Duration = .milliseconds(80)

    private var row: String?
    /// Counts rests, so a timer from an earlier rest on the same row never fires for a later one.
    private var rest = 0
    /// The rest whose timer may still prewarm, until it fires or the pointer moves on.
    private var armed: Int?

    /// The pointer is over `row` (nil: over no row). Returns the rest a timer must be started
    /// for, or nil when none is needed.
    mutating func hover(_ row: String?) -> Int? {
        guard row != self.row else { return nil }
        self.row = row
        rest += 1
        armed = row == nil ? nil : rest
        return armed
    }

    /// The timer started for `rest` fired. True when the pointer is still in that same rest
    /// and it has not prewarmed yet.
    mutating func fire(_ rest: Int) -> Bool {
        guard let armed, armed == rest else { return false }
        self.armed = nil
        return true
    }
}
