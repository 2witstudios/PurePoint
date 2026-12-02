import Foundation

// The header, usage popover and plan panel as pure values (CHAT-3.5), derived from the
// conversation snapshot so every host shows the same words and numbers.

/// The status pill.
nonisolated enum AgentChatStatus: Equatable, Sendable {
    case ready
    /// A turn is running; seconds since it started (the daemon's turn time, CHATUI-006).
    case working(seconds: Int)
    /// A turn is waiting on an approval, question or plan sign-off.
    case waiting
    case failed

    static func derive(turn: ConversationTurn?, pendingRequests: Int, nowMs: Int64) -> AgentChatStatus {
        guard let turn else { return .ready }
        switch turn.status {
        case "running":
            if pendingRequests > 0 { return .waiting }
            let start = turn.startedAtMs > 0 ? turn.startedAtMs : nowMs
            return .working(seconds: max(0, Int((nowMs - start) / 1000)))
        case "failed": return .failed
        default: return .ready
        }
    }

    var label: String {
        switch self {
        case .ready: return "Ready"
        case .working(let seconds): return "Working · \(AgentChatFormat.clock(seconds))"
        case .waiting: return "Waiting for you"
        case .failed: return "Failed"
        }
    }

    var isWorking: Bool { if case .working = self { return true } else { return false } }
}

nonisolated enum AgentChatFormat {
    /// "0:48", "12:05", "1:02:03".
    static func clock(_ seconds: Int) -> String {
        let s = max(0, seconds)
        let hours = s / 3600, minutes = (s % 3600) / 60, rest = s % 60
        if hours > 0 { return String(format: "%d:%02d:%02d", hours, minutes, rest) }
        return String(format: "%d:%02d", minutes, rest)
    }

    /// Token counts: exact below 1000, then "48.2k", "200k", "1.2M".
    static func tokens(_ count: Int) -> String {
        let n = max(0, count)
        if n < 1000 { return "\(n)" }
        if n < 100_000 { return trimmed(Double(n) / 1000) + "k" }
        let thousands = Int((Double(n) / 1000).rounded())
        if thousands < 1000 { return "\(thousands)k" }
        return trimmed(Double(n) / 1_000_000) + "M"
    }

    /// One decimal, without a trailing ".0".
    private static func trimmed(_ value: Double) -> String {
        let rounded = (value * 10).rounded() / 10
        return rounded == rounded.rounded() ? String(Int(rounded)) : String(format: "%.1f", rounded)
    }

    /// "$0.42", "<$0.01" below a cent; other currencies as "0.42 EUR".
    static func cost(_ cost: ConversationCost) -> String {
        let isDollars = cost.currency.uppercased() == "USD"
        if cost.amount > 0, cost.amount < 0.01 { return isDollars ? "<$0.01" : "<0.01 \(cost.currency)" }
        let amount = String(format: "%.2f", max(0, cost.amount))
        return isDollars ? "$\(amount)" : "\(amount) \(cost.currency)"
    }
}

/// How full the context is, for the ring and the popover.
nonisolated struct AgentChatContextUsage: Equatable, Sendable {
    let used: Int
    let window: Int?

    init?(usage: ConversationUsage?) {
        guard let usage else { return nil }
        let window = usage.contextWindow.flatMap { $0 > 0 ? $0 : nil }
        guard usage.contextUsed > 0 || window != nil else { return nil }
        used = max(0, usage.contextUsed)
        self.window = window
    }

    /// 0–100, nil without a window (no ring).
    var percent: Int? {
        guard let window else { return nil }
        return Int((min(1, Double(used) / Double(window)) * 100).rounded())
    }

    var fraction: Double { window.map { min(1, Double(used) / Double($0)) } ?? 0 }

    /// The header's text: "38%" with a window, else the token count.
    var headerText: String { percent.map { "\($0)%" } ?? AgentChatFormat.tokens(used) }

    /// "76k of 200k", or "76k" without a window.
    var summary: String {
        guard let window else { return AgentChatFormat.tokens(used) }
        return "\(AgentChatFormat.tokens(used)) of \(AgentChatFormat.tokens(window))"
    }

    var accessibilityLabel: String {
        guard let percent, let window else { return "Context used: \(AgentChatFormat.tokens(used)) tokens" }
        return "Context used: \(percent) percent of \(AgentChatFormat.tokens(window)) tokens"
    }
}

/// The usage popover's rows. Every row is omitted when the agent did not send its data.
nonisolated struct AgentChatUsageSummary: Equatable, Sendable {
    nonisolated struct Row: Equatable, Sendable {
        let label: String
        let value: String
    }

    nonisolated struct Mcp: Equatable, Sendable {
        let text: String
        let allConnected: Bool
    }

    var context: AgentChatContextUsage?
    var tokenRows: [Row] = []
    var model: String?
    var mcp: Mcp?
    var account: String?
    var canCompact = false

    init(snapshot: ConversationSnapshot) {
        let session = snapshot.session
        context = AgentChatContextUsage(usage: session.usage)
        if let counts = session.usage?.total ?? session.usage?.last {
            tokenRows = [
                Row(label: "Input", value: AgentChatFormat.tokens(counts.inputTokens)),
                Row(label: "Cached", value: AgentChatFormat.tokens(counts.cacheReadTokens)),
                Row(label: "Output", value: AgentChatFormat.tokens(counts.outputTokens)),
            ]
        }
        if let cost = Self.cost(snapshot) {
            tokenRows.append(Row(label: "Cost this chat", value: cost))
        }
        model = Self.modelLabel(session: session, thread: snapshot.thread)
        mcp = Self.mcp(session.mcpServers)
        account = session.account?.plan.flatMap { $0.isEmpty ? nil : $0 }
        canCompact = snapshot.capabilities.compact
    }

    /// The header's cost: only with the `cost` capability and a reported cost (CHATUI-032).
    static func cost(_ snapshot: ConversationSnapshot) -> String? {
        guard snapshot.capabilities.cost, let cost = snapshot.session.usage?.cost else { return nil }
        return AgentChatFormat.cost(cost)
    }

    static func modelLabel(session: ConversationSessionInfo, thread: ConversationThread?) -> String? {
        if let current = session.currentModel, !current.isEmpty {
            return session.models.first { $0.id == current }?.label ?? current
        }
        return thread?.model.flatMap { $0.isEmpty ? nil : $0 }
    }

    /// "3 connected", or "2 of 3 connected"; nil with no servers.
    static func mcp(_ servers: [ConversationMcpServer]) -> Mcp? {
        guard !servers.isEmpty else { return nil }
        let connected = servers.filter { $0.status == "connected" }.count
        let all = connected == servers.count
        return Mcp(text: all ? "\(connected) connected" : "\(connected) of \(servers.count) connected", allConnected: all)
    }
}

/// The header's title and subtitle.
nonisolated enum AgentChatHeaderText {
    /// The session title, else "New chat · {Agent}" before the first message, else the agent's name.
    static func title(
        sessionTitle: String?, agentName: String, isEmpty: Bool, fallbackTitle: String? = nil
    ) -> String {
        if let sessionTitle, !sessionTitle.trimmingCharacters(in: .whitespaces).isEmpty { return sessionTitle }
        return isEmpty ? "New chat · \(agentName)" : (fallbackTitle ?? agentName)
    }

    /// "{Agent} · {project} · {branch}", leaving out what is unknown.
    static func subtitle(agentName: String, project: String?, branch: String?) -> String {
        [agentName, project, branch].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
    }
}

/// The plan panel: the newest plan item's steps.
nonisolated struct AgentChatPlanProgress: Equatable, Sendable {
    nonisolated enum StepState: Equatable, Sendable { case done, active, todo }

    nonisolated struct Step: Equatable, Sendable {
        let text: String
        let state: StepState
    }

    let steps: [Step]

    init?(items: [ConversationItem]) {
        for item in items.reversed() where item.parentItemId == nil {
            if case .plan(let entries) = item.body {
                guard !entries.isEmpty else { return nil }
                steps = entries.map { entry in
                    let state: StepState =
                        entry.status == "completed" ? .done : entry.status == "in_progress" ? .active : .todo
                    return Step(text: entry.text, state: state)
                }
                return
            }
        }
        return nil
    }

    var done: Int { steps.filter { $0.state == .done }.count }
    var total: Int { steps.count }
    var fraction: Double { total == 0 ? 0 : Double(done) / Double(total) }
    /// "3 of 5".
    var countText: String { "\(done) of \(total)" }
    /// The narrow layout's button: "Plan · 3 of 5".
    var chipText: String { "Plan · \(countText)" }
}

nonisolated enum AgentChatLayout {
    /// The transcript column, the gap and the plan panel side by side (CHATUI-008, REQ-CHATUI-055).
    static let planPanelMinWidth: CGFloat = 1040

    static func showsPlanBeside(width: CGFloat) -> Bool { width >= planPanelMinWidth }
}
