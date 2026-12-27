import Foundation

// The header, usage popover and plan panel as pure values (CHAT-3.5), derived from the
// conversation snapshot so every host shows the same words and numbers.

/// The status pill.
nonisolated enum AgentChatStatus: Equatable, Sendable {
    case ready
    /// A turn is running; seconds since it started (the daemon's turn time, CHATUI-006).
    case working(seconds: Int)
    /// A Codex review turn is running.
    case reviewing(seconds: Int)
    /// A turn is waiting on an approval, question or plan sign-off.
    case waiting
    case failed
    /// The provider call is being retried (`activity` retrying); seconds since the retries began.
    case retrying(attempt: Int?, maxAttempts: Int?, seconds: Int)
    /// The provider is overloaded; seconds until the next attempt, when the agent says.
    case overloaded(retryIn: Int?)
    /// The provider's rate limit holds the call; seconds until the next attempt.
    case rateLimited(retryIn: Int?)
    /// Earlier messages are being summarized; seconds since it began.
    case compacting(seconds: Int)
    /// The provider reported an error the agent is handling (the notice row says what).
    case error

    /// The pill's colour family: amber waits on the provider, accent is the agent's own work.
    nonisolated enum Tone: Equatable, Sendable { case ready, accent, amber, failed }

    static func derive(
        turn: ConversationTurn?, pendingRequests: Int, activity: ConversationActivity? = nil, nowMs: Int64,
        reviewing: Bool = false
    ) -> AgentChatStatus {
        if turn?.status == "running", pendingRequests > 0 { return .waiting }
        if let activity, let status = Self.status(activity, nowMs: nowMs) { return status }
        guard let turn else { return .ready }
        switch turn.status {
        case "running":
            let start = turn.startedAtMs > 0 ? turn.startedAtMs : nowMs
            let seconds = max(0, Int((nowMs - start) / 1000))
            return reviewing ? .reviewing(seconds: seconds) : .working(seconds: seconds)
        case "failed": return .failed
        default: return .ready
        }
    }

    /// A transient activity's state; nil for `other` (the pill stays as the turn says).
    private static func status(_ activity: ConversationActivity, nowMs: Int64) -> AgentChatStatus? {
        let elapsed = max(0, Int((nowMs - activity.sinceMs) / 1000))
        let retryIn = activity.nextRetryAtMs.map { max(0, Int(($0 - nowMs + 999) / 1000)) }
        switch activity.kind {
        case "retrying": return .retrying(attempt: activity.attempt, maxAttempts: activity.maxAttempts, seconds: elapsed)
        case "overloaded": return .overloaded(retryIn: retryIn)
        case "rate_limited": return .rateLimited(retryIn: retryIn)
        case "compacting": return .compacting(seconds: elapsed)
        case "error": return .error
        default: return nil
        }
    }

    var label: String {
        switch self {
        case .ready: return "Ready"
        case .working(let seconds): return "Working · \(AgentChatFormat.clock(seconds))"
        case .reviewing(let seconds): return "Reviewing · \(AgentChatFormat.clock(seconds))"
        case .waiting: return "Waiting for you"
        case .failed: return "Failed"
        case .retrying(let attempt, let maxAttempts, let seconds):
            let count = attempt.map { attempt in maxAttempts.map { " \(attempt)/\($0)" } ?? " \(attempt)" } ?? ""
            return "Retrying\(count) · \(AgentChatFormat.clock(seconds))"
        case .overloaded(let retryIn): return retryIn.map { "Overloaded · retry in \($0)s" } ?? "Overloaded"
        case .rateLimited(let retryIn): return retryIn.map { "Rate limited · retry in \($0)s" } ?? "Rate limited"
        case .compacting(let seconds): return "Compacting · \(AgentChatFormat.clock(seconds))"
        case .error: return "Error"
        }
    }

    /// "Status: Retrying, attempt 2 of 5"; no ticking numbers.
    var accessibilityLabel: String {
        switch self {
        case .ready: return "Status: Ready"
        case .working: return "Status: Working"
        case .reviewing: return "Status: Reviewing"
        case .waiting: return "Status: Waiting for you"
        case .failed: return "Status: Failed"
        case .retrying(let attempt?, let maxAttempts?, _): return "Status: Retrying, attempt \(attempt) of \(maxAttempts)"
        case .retrying(let attempt?, nil, _): return "Status: Retrying, attempt \(attempt)"
        case .retrying: return "Status: Retrying"
        case .overloaded: return "Status: Overloaded, retrying"
        case .rateLimited: return "Status: Rate limited"
        case .compacting: return "Status: Compacting"
        case .error: return "Status: Error"
        }
    }

    var tone: Tone {
        switch self {
        case .ready: return .ready
        case .working, .reviewing, .waiting, .compacting: return .accent
        case .retrying, .overloaded, .rateLimited: return .amber
        case .failed, .error: return .failed
        }
    }

    /// Whether the label changes every second.
    var ticks: Bool {
        switch self {
        case .working, .reviewing, .retrying, .compacting: return true
        case .overloaded(let retryIn), .rateLimited(let retryIn): return retryIn != nil
        case .ready, .waiting, .failed, .error: return false
        }
    }

    var isWorking: Bool {
        switch self {
        case .working, .reviewing: return true
        default: return false
        }
    }

    /// A transient activity: the pill shows a spinner instead of its dot.
    var isActivity: Bool {
        switch self {
        case .retrying, .overloaded, .rateLimited, .compacting: return true
        case .ready, .working, .reviewing, .waiting, .failed, .error: return false
        }
    }
}

/// How full the context is, for the ring and the popover.
nonisolated struct AgentChatContextUsage: Equatable, Sendable {
    let used: Int
    let window: Int?
    /// Where the agent compacts by itself, when it says.
    var compactAt: Int? = nil

    init?(usage: ConversationUsage?) {
        guard let usage else { return nil }
        let window = usage.contextWindow.flatMap { $0 > 0 ? $0 : nil }
        guard usage.contextUsed > 0 || window != nil else { return nil }
        used = max(0, usage.contextUsed)
        self.window = window
        compactAt = usage.compactAt.flatMap { $0 > 0 ? $0 : nil }
    }

    /// The popover's line under the summary: "context used · compacts at 167k".
    var caption: String {
        compactAt.map { "context used · compacts at \(AgentChatFormat.tokens($0))" } ?? "context used"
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
    /// One row per server, with Reconnect or Sign in (`mcp_actions`); empty keeps the summary row.
    var mcpServers: [AgentChatMcpRow] = []
    /// Fetch the context breakdown when the popover opens (`context_breakdown`).
    var canBreakDownContext = false
    /// One bar per usage-limit window.
    var limits = AgentChatLimits(windows: [], nowMs: 0)

    init(snapshot: ConversationSnapshot, nowMs: Int64 = ConversationSnapshot.nowMs()) {
        let session = snapshot.session
        limits = AgentChatLimits(windows: session.rateLimits, nowMs: nowMs)
        context = AgentChatContextUsage(usage: session.usage)
        if let counts = session.usage?.total ?? session.usage?.last {
            tokenRows = [
                Row(label: "Input", value: AgentChatFormat.tokens(counts.inputTokens)),
                Row(label: "Cached", value: AgentChatFormat.tokens(counts.cacheReadTokens)),
                Row(label: "Output", value: AgentChatFormat.tokens(counts.outputTokens)),
            ]
            if counts.reasoningTokens > 0 {
                tokenRows.append(Row(label: "Reasoning", value: AgentChatFormat.tokens(counts.reasoningTokens)))
            }
        }
        if let cost = Self.cost(snapshot) {
            tokenRows.append(Row(label: "Cost this chat", value: cost))
        }
        model = Self.modelLabel(session: session, thread: snapshot.thread)
        mcp = Self.mcp(session.mcpServers)
        mcpServers = snapshot.capabilities.mcpActions ? session.mcpServers.map(AgentChatMcpRow.init) : []
        canBreakDownContext = snapshot.capabilities.contextBreakdown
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
    /// The iPhone's centred context line, read in full: "Project purepoint, branch main, machine Studio".
    static func placeLabel(project: String, branch: String?, machine: String) -> String {
        [("Project", project), ("branch", branch ?? ""), ("machine", machine)]
            .filter { !$0.1.isEmpty }.map { "\($0.0) \($0.1)" }.joined(separator: ", ")
    }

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

// MARK: - CLI parity: limits, MCP, shells, sessions (round 1)

/// The usage-limit windows: the Limits section's bars and the header's Limit chip.
nonisolated struct AgentChatLimits: Equatable, Sendable {
    nonisolated struct Window: Equatable, Sendable, Identifiable {
        let id: String
        let label: String
        /// 0–100, nil when the agent did not say how much is used.
        let percent: Int?
        /// At or past the warning level: the bar and percentage turn amber.
        let warns: Bool
        /// "Resets 4:00 PM", nil when unknown or passed.
        let resets: String?
    }

    let windows: [Window]
    /// "Limit 86%" beside Usage once any window warns; nil hides the chip.
    let chipPercent: Int?
    let hasChip: Bool

    init(
        windows: [ConversationRateLimitWindow], nowMs: Int64, locale: Locale = .current,
        timeZone: TimeZone = .current
    ) {
        self.windows = windows.map { window in
            let status = ConversationRateLimit.status(reported: window.status, utilization: window.utilization)
            return Window(
                id: window.id, label: window.label,
                percent: window.utilization.map { Int((min(1, max(0, $0)) * 100).rounded()) },
                warns: status != "ok",
                resets: AgentChatFormat.resets(atMs: window.resetsAtMs, nowMs: nowMs, locale: locale, timeZone: timeZone))
        }
        let warning = self.windows.filter(\.warns)
        hasChip = !warning.isEmpty
        chipPercent = warning.compactMap(\.percent).max()
    }

    var chipText: String { chipPercent.map { "Limit \($0)%" } ?? "Limit" }

    var chipAccessibilityLabel: String {
        chipPercent.map { "Usage limit \($0) percent used. Show limits" } ?? "Usage limit reached. Show limits"
    }
}

/// One MCP server in the usage popover, with its action.
nonisolated struct AgentChatMcpRow: Equatable, Sendable, Identifiable {
    nonisolated enum Action: Equatable, Sendable { case signIn, reconnect }

    let name: String
    let status: String
    var id: String { name }

    init(_ server: ConversationMcpServer) {
        name = server.name
        status = server.status
    }

    /// "Connected", "Needs sign-in", "Failed", "Connecting…", "Disabled".
    var statusText: String {
        switch status {
        case "connected": return "Connected"
        case "needs_auth": return "Needs sign-in"
        case "failed": return "Failed"
        case "pending": return "Connecting…"
        case "disabled": return "Disabled"
        default: return status.capitalized
        }
    }

    var action: Action? {
        switch status {
        case "needs_auth": return .signIn
        case "failed": return .reconnect
        default: return nil
        }
    }

    var actionLabel: String? {
        switch action {
        case .signIn: return "Sign in"
        case .reconnect: return "Reconnect"
        case nil: return nil
        }
    }

    /// "Sign in to github", "Reconnect sentry".
    var actionAccessibilityLabel: String? {
        switch action {
        case .signIn: return "Sign in to \(name)"
        case .reconnect: return "Reconnect \(name)"
        case nil: return nil
        }
    }

    var conversationAction: ConversationAction? {
        switch action {
        case .signIn: return .mcpAuthenticate(server: name)
        case .reconnect: return .mcpReconnect(server: name)
        case nil: return nil
        }
    }
}

/// The context breakdown (Claude `get_context_usage`): a stacked bar and its categories.
nonisolated struct AgentChatContextBreakdown: Equatable, Sendable {
    nonisolated struct Category: Equatable, Sendable, Identifiable {
        let name: String
        let tokens: Int64
        /// Share of the window (or of the total without one), 0–1.
        let fraction: Double
        let colorHint: String?
        var id: String { name }
    }

    let categories: [Category]
    /// Free space left in the window, nil without one.
    let free: Int64?
    let freeFraction: Double

    init?(_ result: ConversationActionResult) {
        guard case .contextBreakdown(let categories, let total, let window) = result else { return nil }
        let used = max(total, categories.reduce(0) { $0 + max(0, $1.tokens) })
        let scale = Double(max(1, window ?? used))
        self.categories = categories.filter { $0.tokens > 0 }.map {
            Category(name: $0.name, tokens: $0.tokens, fraction: Double($0.tokens) / scale, colorHint: $0.colorHint)
        }
        free = window.map { max(0, $0 - used) }
        freeFraction = free.map { Double($0) / scale } ?? 0
    }

    /// "Context: System prompt 3.1k, Messages 47.6k, free 91k".
    var accessibilityLabel: String {
        var parts = categories.map { "\($0.name) \(AgentChatFormat.tokens(Int($0.tokens)))" }
        if let free { parts.append("free \(AgentChatFormat.tokens(Int(free)))") }
        return "Context: " + parts.joined(separator: ", ")
    }
}

/// Background shells: the header chip and its popover (CL-A).
nonisolated struct AgentChatShells: Equatable, Sendable {
    nonisolated struct Row: Equatable, Sendable, Identifiable {
        let id: String
        /// The command, else the agent's description.
        let title: String
        /// "Running · 12 min".
        let status: String
    }

    let rows: [Row]
    /// Stop is offered (`background_tasks`).
    let canStop: Bool

    init(snapshot: ConversationSnapshot?, nowMs: Int64) {
        let tasks = snapshot?.session.backgroundTasks ?? []
        rows = tasks.filter { $0.kind == "shell" && $0.status == "running" }.map { task in
            let command = task.command.flatMap { $0.isEmpty ? nil : $0 } ?? task.description
            let age = AgentChatFormat.duration(sinceMs: task.startedAtMs, nowMs: nowMs)
            return Row(id: task.id, title: command, status: age.map { "Running · \($0)" } ?? "Running")
        }
        canStop = snapshot?.capabilities.backgroundTasks ?? false
    }

    /// "2 shells"; the chip is hidden at zero.
    var chipText: String? { rows.isEmpty ? nil : rows.count == 1 ? "1 shell" : "\(rows.count) shells" }

    var chipAccessibilityLabel: String {
        rows.count == 1 ? "1 background shell running" : "\(rows.count) background shells running"
    }
}

/// The header's ⋯ menu, gated by capabilities. A host action that is missing hides its item.
nonisolated enum AgentChatMoreItem: String, Equatable, Sendable, CaseIterable, Identifiable {
    case sessions, fork, rename, review, stats, savedPermissions

    var id: String { rawValue }

    var title: String {
        switch self {
        case .sessions: return "Sessions…"
        case .fork: return "Fork this chat"
        case .rename: return "Rename…"
        case .review: return "Review…"
        case .stats: return "Stats"
        case .savedPermissions: return "Saved permissions"
        }
    }

    /// The items for this agent. `canAct` false (View only) keeps what only reads: Sessions,
    /// Stats and Saved permissions. Fork needs a host that can open the new chat; Review… needs
    /// the review picker.
    static func items(
        capabilities: ConversationCapabilities, canAct: Bool, canOpenAgent: Bool, canReview: Bool
    ) -> [AgentChatMoreItem] {
        allCases.filter { item in
            switch item {
            case .sessions: return capabilities.listSessions
            case .fork: return capabilities.fork && canAct && canOpenAgent
            case .rename: return capabilities.rename && canAct
            case .review: return capabilities.reviewTargets && canAct && canReview
            case .stats: return capabilities.stats
            case .savedPermissions: return capabilities.savedPermissions
            }
        }
    }

    /// Why the item waits: Codex refuses a review during a turn.
    func disabledReason(running: Bool) -> String? {
        self == .review ? AgentChatReviewPicker.waitReason(running: running) : nil
    }

    /// Items after the first three sit below a separator (the harness's own).
    var startsGroup: Bool { self == .review || self == .stats }
}

/// One row of Sessions…: newest first by when it last changed (or started), sessions without a
/// time after them in the agent's order; this chat tagged Current with no Open.
nonisolated struct AgentChatSessionRow: Equatable, Sendable, Identifiable {
    let id: String
    /// The session's label (its title, or its first message), first line only; "Untitled" when blank.
    let title: String
    let isCurrent: Bool
    /// "40 min ago", when the agent reports a time.
    var age: String? = nil

    /// "Open Fix stale daemon, 40 min ago".
    var openLabel: String { "Open " + ([title, age].compactMap { $0 }.joined(separator: ", ")) }

    static func rows(
        _ sessions: [ConversationNativeSession], currentId: String?, nowMs: Int64 = ConversationSnapshot.nowMs(),
        locale: Locale = .current, timeZone: TimeZone = .current
    ) -> [AgentChatSessionRow] {
        let ordered = sessions.enumerated().sorted { a, b in
            switch (a.element.updatedAtMs ?? a.element.createdAtMs, b.element.updatedAtMs ?? b.element.createdAtMs) {
            case let (x?, y?) where x != y: return x > y
            case (_?, nil): return true
            case (nil, _?): return false
            default: return a.offset < b.offset
            }
        }
        return ordered.map { _, session in
            let line = session.label.split(whereSeparator: \.isNewline).first
                .map { $0.trimmingCharacters(in: .whitespaces) } ?? ""
            return AgentChatSessionRow(
                id: session.id, title: line.isEmpty ? "Untitled" : line, isCurrent: session.id == currentId,
                age: AgentChatFormat.age(
                    ms: session.updatedAtMs ?? session.createdAtMs, nowMs: nowMs, locale: locale, timeZone: timeZone))
        }
    }
}

/// The Stats popover's rows (OpenCode `stats`). Only what the agent reported.
nonisolated struct AgentChatStatsSummary: Equatable, Sendable {
    typealias Row = AgentChatUsageSummary.Row

    /// "Stats · purepoint · last 30 days".
    let title: String
    let counts: [Row]
    let tokens: [Row]
    let models: [Row]
    let tools: [Row]

    init(_ stats: ConversationStats, project: String?) {
        title = (["Stats", project, stats.period].compactMap { $0 }.filter { !$0.isEmpty }).joined(separator: " · ")
        func number(_ value: Int64) -> String { value.formatted(.number.locale(Locale(identifier: "en_US"))) }
        counts = [("Sessions", stats.sessions), ("Messages", stats.messages), ("Days", stats.days)].compactMap { label, value in
            value.map { Row(label: label, value: number($0)) }
        }
        var tokens: [Row] = []
        if let counts = stats.tokens {
            tokens = [
                Row(label: "Input", value: AgentChatFormat.tokens(counts.inputTokens)),
                Row(label: "Output", value: AgentChatFormat.tokens(counts.outputTokens)),
            ]
            if counts.reasoningTokens > 0 {
                tokens.append(Row(label: "Reasoning", value: AgentChatFormat.tokens(counts.reasoningTokens)))
            }
            tokens.append(Row(
                label: "Cache read · write",
                value: "\(AgentChatFormat.tokens(counts.cacheReadTokens)) · \(AgentChatFormat.tokens(counts.cacheWriteTokens))"))
        }
        if let cost = stats.cost { tokens.append(Row(label: "Cost", value: AgentChatFormat.cost(cost))) }
        self.tokens = tokens
        models = stats.models.map { usage in
            let parts = [
                usage.tokens.map { AgentChatFormat.tokens($0.inputTokens + $0.outputTokens) },
                usage.cost.map(AgentChatFormat.cost),
            ].compactMap { $0 }
            return Row(label: usage.model, value: parts.joined(separator: " · "))
        }
        tools = stats.tools.map { tool in
            let failed = tool.failures.flatMap { $0 > 0 ? " · \(number($0)) failed" : nil } ?? ""
            return Row(label: tool.name, value: "\(number(tool.calls))\(failed)")
        }
    }
}

// MARK: - Panel commands

/// What each panel and button sends, and what it makes of the answer. The views keep only their
/// busy state and announcements, so every send is tested here.
@MainActor
enum AgentChatCommands {
    typealias Perform = (ConversationAction) async -> ConversationActionResult?

    /// What a Sign in or Reconnect did.
    enum McpOutcome: Equatable {
        /// The agent took it.
        case sent
        /// Sign in: the page the agent returned, to open in the browser.
        case open(URL)
        /// The agent refused (the host's error says why).
        case failed
    }

    /// Sessions…: the agent's sessions as rows, or nil when the list could not be read.
    static func sessions(currentId: String?, perform: Perform) async -> [AgentChatSessionRow]? {
        guard case .sessions(let sessions)? = await perform(.listSessions) else { return nil }
        return AgentChatSessionRow.rows(sessions, currentId: currentId)
    }

    /// Open, Fork this chat, Fork from here: the new chat's agent ID, or nil when none started.
    static func spawn(_ action: ConversationAction, perform: Perform) async -> String? {
        guard case .spawned(let agentId)? = await perform(action) else { return nil }
        return agentId
    }

    /// Fork from here: forks at the message and hands it to the new chat's message box.
    static func forkFromHere(_ fork: AgentChatForkFromHere, perform: Perform) async -> String? {
        guard let agentId = await spawn(fork.action, perform: perform) else { return nil }
        AgentChatDraftHandoff.hand(fork.text, to: agentId)
        return agentId
    }

    /// Rename…: the name sent, or nil when it is blank or the agent refused.
    static func rename(_ name: String, perform: Perform) async -> String? {
        let title = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty, await perform(.rename(title: title)) != nil else { return nil }
        return title
    }

    /// Stats, read when opened; nil when the agent gave none.
    static func stats(project: String?, perform: Perform) async -> AgentChatStatsSummary? {
        guard case .stats(let stats)? = await perform(.stats) else { return nil }
        return AgentChatStatsSummary(stats, project: project)
    }

    /// Saved permissions; nil when the list could not be read.
    static func savedPermissions(perform: Perform) async -> [ConversationSavedPermission]? {
        guard case .savedPermissions(let rules)? = await perform(.savedPermissions) else { return nil }
        return rules
    }

    static func revoke(_ rule: ConversationSavedPermission, perform: Perform) async -> Bool {
        await perform(.revokePermission(id: rule.id)) != nil
    }

    /// Stop on a background shell (`stop_task`).
    static func stop(taskId: String, perform: Perform) async -> Bool {
        await perform(.stopTask(taskId: taskId)) != nil
    }

    /// Sign in or Reconnect on an MCP row. Only an http(s) page the agent returns is opened.
    static func mcp(_ row: AgentChatMcpRow, perform: Perform) async -> McpOutcome {
        guard let action = row.conversationAction, let result = await perform(action) else { return .failed }
        if case .authUrl(let link) = result, let url = URL(string: link),
            let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "http"
        {
            return .open(url)
        }
        return .sent
    }

    /// Start review: the picker's target, never while a turn runs.
    static func review(_ picker: AgentChatReviewPicker, running: Bool, perform: Perform) async -> Bool {
        guard picker.canStart(running: running), let target = picker.target else { return false }
        return await perform(.review(target)) != nil
    }

    /// A mode change from the chip or Shift+Tab, always sent: "Mode: Plan" when the agent took
    /// it, nil when it refused (its reason is the chat's error).
    static func changeMode(
        _ mode: String, session: ConversationSessionInfo, setMode: (String) async -> Bool
    ) async -> String? {
        guard await setMode(mode) else { return nil }
        return AgentChatModeCycle.announcement(AgentChatComposerGating.label(current: mode, options: session.modes) ?? mode)
    }

    /// The effort chip: sends the effort (`conversation_set_effort`); "Effort: High".
    static func setEffort(_ effort: String, efforts: [ConversationOption], set: (String) -> Void) -> String {
        set(effort)
        return "Effort: \(AgentChatComposerGating.effortLabel(current: effort, options: efforts))"
    }

    /// An Options row (`conversation_set_setting`): sends a changed value and says it ("Sandbox:
    /// Full access"); nil, sending nothing, when the value is already current.
    static func setSetting(_ row: AgentChatOptionRow, value: String, set: (String, String) -> Void) -> String? {
        guard value != row.current else { return nil }
        set(row.id, value)
        return row.announcement(value: value)
    }

    /// Opening Usage asks for the context breakdown (`context_breakdown`) when the agent offers
    /// one; nil, sending nothing, when it doesn't or the answer has none.
    static func contextBreakdown(_ usage: AgentChatUsageSummary, perform: Perform) async -> AgentChatContextBreakdown? {
        guard usage.canBreakDownContext, let result = await perform(.contextBreakdown) else { return nil }
        return AgentChatContextBreakdown(result)
    }

    /// Review…'s targets: the daemon's list (`conversation_review_sources`) when it answers, else
    /// the host's own (git on the Mac; none on the iPhone).
    static func reviewSource(
        nowMs: Int64, daemon: () async -> AgentChatReviewSourcesReply?, fallback: () async -> AgentChatReviewSource?
    ) async -> AgentChatReviewSource? {
        await AgentChatReviewSource.resolve(nowMs: nowMs, daemon: daemon, fallback: fallback)
    }

    /// Implement plan on the plan card.
    static func implementPlan(itemId: String, perform: Perform) async -> Bool {
        await perform(.implementPlan(itemId: itemId)) != nil
    }
}

// MARK: - Header that never wraps, and the context line

/// How much of the header row fits, from the header's own width. Every item keeps one line at
/// its own width; as the pane narrows, items shorten in a fixed order and then move into ⋯. The
/// title is the only thing that truncates.
nonisolated enum AgentChatHeaderTier: Int, Comparable, Sendable, CaseIterable {
    /// Below 320: the Limit chip is its icon alone.
    case minimal
    /// Below 440: status is its dot; cost, plan, shells and Triggers move into ⋯.
    case tight
    /// Below 600: status keeps only its timer, "Limit 87%" becomes "87%", plan, shells and Triggers shorten.
    case compact
    /// 600 and up: every item with its words.
    case full

    static let fullMinWidth: CGFloat = 600
    static let compactMinWidth: CGFloat = 440
    static let tightMinWidth: CGFloat = 320

    static func of(width: CGFloat) -> AgentChatHeaderTier {
        if width >= fullMinWidth { return .full }
        if width >= compactMinWidth { return .compact }
        if width >= tightMinWidth { return .tight }
        return .minimal
    }

    static func < (a: AgentChatHeaderTier, b: AgentChatHeaderTier) -> Bool { a.rawValue < b.rawValue }

    /// Cost and the plan, shells and Triggers chips stay in the row; below, they are ⋯ menu items.
    var showsSecondaryChips: Bool { self >= .compact }
}

extension AgentChatStatus {
    /// The pill's words at a width; nil leaves the dot (or spinner) alone. Running states keep
    /// their timer to the compact width; Compacting keeps its word to the tight width, since a
    /// compaction otherwise looks like a long call.
    nonisolated func label(tier: AgentChatHeaderTier) -> String? {
        switch tier {
        case .full: return label
        case .compact:
            switch self {
            case .working(let s), .reviewing(let s): return AgentChatFormat.clock(s)
            case .retrying(_, _, let s): return AgentChatFormat.clock(s)
            case .compacting(let s): return "Compacting · \(AgentChatFormat.clock(s))"
            default: return nil
            }
        case .tight:
            if case .compacting = self { return "Compacting" }
            return nil
        case .minimal: return nil
        }
    }
}

extension AgentChatLimits {
    /// The Limit chip's words at a width: "Limit 87%", then "87%", then the icon alone.
    nonisolated func chipText(tier: AgentChatHeaderTier) -> String? {
        switch tier {
        case .full: return chipText
        case .compact, .tight: return chipPercent.map { "\($0)%" } ?? "Limit"
        case .minimal: return nil
        }
    }
}

extension AgentChatPlanProgress {
    /// The compact plan chip: "3/5".
    nonisolated var shortChipText: String { "\(done)/\(total)" }
}

extension AgentChatShells {
    /// The compact shells chip: "2".
    nonisolated var shortChipText: String? { rows.isEmpty ? nil : "\(rows.count)" }
}

/// The context line: the header's bottom border, filled left to right with the share of the
/// context in use, with a mark where the agent compacts when the agent says where that is.
nonisolated struct AgentChatContextLine: Equatable, Sendable {
    /// The fill's colour: green with room, amber from 75% of the way to the mark, red from 95%;
    /// neutral without a mark (the agent does not say where it compacts); accent while compacting.
    nonisolated enum Tone: Equatable, Sendable { case room, near, critical, neutral, compacting }

    /// Share of the window in use, 0–1.
    let fraction: Double
    /// Where the agent compacts, as a share of the window; nil when the agent does not say.
    let mark: Double?
    let tone: Tone
    let used: Int
    let window: Int
    let compactAt: Int?

    static let nearAt = 0.75
    static let criticalAt = 0.95

    /// Nil without a context window: the border stays a plain rule.
    init?(usage: ConversationUsage?, compacting: Bool = false) {
        guard let usage, let window = usage.contextWindow, window > 0 else { return nil }
        let used = max(0, usage.contextUsed)
        self.used = used
        self.window = window
        fraction = min(1, Double(used) / Double(window))
        let compactAt = usage.compactAt.flatMap { $0 > 0 && $0 <= window ? $0 : nil }
        self.compactAt = compactAt
        mark = compactAt.map { Double($0) / Double(window) }
        if compacting {
            tone = .compacting
        } else if let compactAt {
            let toMark = Double(used) / Double(compactAt)
            tone = toMark >= Self.criticalAt ? .critical : toMark >= Self.nearAt ? .near : .room
        } else {
            tone = .neutral
        }
    }

    /// The hover text: "110k of 200k · compacts at 167k (57k left)".
    var helpText: String {
        let base = "\(AgentChatFormat.tokens(used)) of \(AgentChatFormat.tokens(window))"
        guard let compactAt else { return base }
        return base + " · compacts at \(AgentChatFormat.tokens(compactAt)) (\(AgentChatFormat.tokens(max(0, compactAt - used))) left)"
    }

    /// "Context used: 35 percent of 200k tokens. Compacts at 167k."
    var accessibilityLabel: String {
        let percent = Int((fraction * 100).rounded())
        let base = "Context used: \(percent) percent of \(AgentChatFormat.tokens(window)) tokens."
        guard let compactAt else { return base }
        return base + " Compacts at \(AgentChatFormat.tokens(compactAt))."
    }
}

/// What the ⋯ menu adds at the tight width, for the items the row no longer has room for.
nonisolated struct AgentChatHeaderOverflow: Equatable, Sendable {
    nonisolated enum Kind: String, Equatable, Sendable { case computer, usage, triggers, plan, shells }

    nonisolated struct Item: Equatable, Sendable, Identifiable {
        let kind: Kind
        let title: String
        /// The value on the right: "35% · $47.96", "3 of 5", "2".
        let detail: String?
        var id: String { kind.rawValue }
        var accessibilityLabel: String { [title, detail].compactMap { $0 }.joined(separator: ", ") }
    }

    let items: [Item]

    init(
        tier: AgentChatHeaderTier, context: AgentChatContextUsage?, cost: String?, plan: AgentChatPlanProgress?,
        shells: AgentChatShells?, triggers: TriggersChip? = nil, computer: (name: String, trust: ComputerTrust)? = nil
    ) {
        guard !tier.showsSecondaryChips else {
            items = []
            return
        }
        var items = [Item]()
        if let computer {
            items.append(Item(kind: .computer, title: "Apps on \(computer.name)", detail: computer.trust.title))
        }
        let usage = [context?.percent.map { "\($0)%" }, cost].compactMap { $0 }.joined(separator: " · ")
        items.append(Item(kind: .usage, title: "Usage…", detail: usage.isEmpty ? nil : usage))
        if let triggers { items.append(Item(kind: .triggers, title: "Triggers", detail: triggers.detail)) }
        if let plan { items.append(Item(kind: .plan, title: "Plan", detail: plan.countText)) }
        if let count = shells?.shortChipText { items.append(Item(kind: .shells, title: "Background shells", detail: count)) }
        self.items = items
    }
}

/// Compaction, said plainly: the live row while it runs, the divider once it is done.
nonisolated enum AgentChatCompactionText {
    /// The live row's title: "Compacting the conversation · 0:21".
    static func liveTitle(seconds: Int) -> String {
        "Compacting the conversation · \(AgentChatFormat.clock(seconds))"
    }

    /// "Claude is summarizing earlier messages (165k tokens) to free its context. It carries on
    /// when it's done."
    static func liveDetail(agentName: String, contextUsed: Int?) -> String {
        let tokens = contextUsed.flatMap { $0 > 0 ? " (\(AgentChatFormat.tokens($0)) tokens)" : nil } ?? ""
        return "\(agentName) is summarizing earlier messages\(tokens) to free its context. It carries on when it's done."
    }

    /// "Compacted automatically · 165.2k → 13.6k tokens · 0:24", "Compacted · 38.6k → 13.6k tokens ·
    /// 0:05"; "Earlier messages summarized" when the agent says nothing about it.
    static func divider(_ stats: ConversationCompactionStats?) -> String {
        guard let stats else { return "Earlier messages summarized" }
        var parts = [stats.trigger == "auto" ? "Compacted automatically" : "Compacted"]
        if let before = stats.tokensBefore, let after = stats.tokensAfter {
            parts.append("\(AgentChatFormat.tokens(before)) → \(AgentChatFormat.tokens(after)) tokens")
        }
        if let ms = stats.durationMs { parts.append(AgentChatFormat.clock(Int((ms + 500) / 1000))) }
        return parts.count == 1 && stats.trigger == nil ? "Earlier messages summarized" : parts.joined(separator: " · ")
    }

    /// The divider read in full: "Compacted automatically, 165.2k to 13.6k tokens, 24 seconds".
    static func dividerAccessibilityLabel(_ stats: ConversationCompactionStats?) -> String {
        divider(stats).replacingOccurrences(of: " → ", with: " to ").replacingOccurrences(of: " · ", with: ", ")
    }

    /// The live compaction, from the session's activity; nil when the agent is not compacting.
    static func compactingSince(_ activity: ConversationActivity?) -> Int64? {
        guard let activity, activity.kind == "compacting" else { return nil }
        return activity.sinceMs
    }
}

/// A compaction in progress: when it started and how much context it is summarizing.
nonisolated struct AgentChatCompacting: Equatable, Hashable, Sendable {
    let sinceMs: Int64
    var contextUsed: Int? = nil

    /// The snapshot's live compaction; nil when the agent is not compacting.
    static func from(_ snapshot: ConversationSnapshot?) -> AgentChatCompacting? {
        AgentChatCompactionText.compactingSince(snapshot?.session.activity).map {
            AgentChatCompacting(sinceMs: $0, contextUsed: snapshot?.session.usage?.contextUsed)
        }
    }
}
