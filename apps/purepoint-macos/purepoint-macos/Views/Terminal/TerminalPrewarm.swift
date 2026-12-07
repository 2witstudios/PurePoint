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
    private var armed = false

    /// The pointer is over `row` (nil: over no row). True when a timer must be started for it.
    mutating func hover(_ row: String?) -> Bool {
        guard row != self.row else { return false }
        self.row = row
        armed = row != nil
        return armed
    }

    /// A timer started for `row` fired. True when the pointer is still resting there and the
    /// row has not been prewarmed during this rest.
    mutating func fire(_ row: String) -> Bool {
        guard armed, row == self.row else { return false }
        armed = false
        return true
    }
}
