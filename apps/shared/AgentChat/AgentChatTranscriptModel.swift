import Foundation

// The agent chat transcript's pure rules (CHAT-3.2, CHAT-3.3): how the conversation's items
// become what the transcript draws (user bubbles, agent sections, activity groups, cards), the
// activity summaries and rows, durations, diff rows and banners. No SwiftUI here, so every rule
// runs in `AgentChatTranscriptTests` without an app.

// MARK: - Durations

/// Durations from the daemon's item and turn times (CHATUI-006), never a clock the client
/// started on arrival: reopening a chat shows the same numbers.
nonisolated enum AgentChatDuration {
    /// "12s", "2m 14s", "1h 3m": a thought, a subagent. Never "0s": anything shorter reads "1s".
    static func short(ms: Int64) -> String {
        let seconds = max(1, (max(0, ms) + 500) / 1000)
        if seconds < 60 { return "\(seconds)s" }
        if seconds < 3600 {
            let rest = seconds % 60
            return rest == 0 ? "\(seconds / 60)m" : "\(seconds / 60)m \(rest)s"
        }
        let minutes = (seconds % 3600) / 60
        return minutes == 0 ? "\(seconds / 3600)h" : "\(seconds / 3600)h \(minutes)m"
    }

    /// "0:14", "12:03", "1:02:03": a running command, the working pill.
    static func clock(ms: Int64) -> String {
        let seconds = max(0, ms) / 1000
        let h = seconds / 3600
        let m = (seconds % 3600) / 60
        let s = seconds % 60
        func two(_ n: Int64) -> String { n < 10 ? "0\(n)" : "\(n)" }
        return h > 0 ? "\(h):\(two(m)):\(two(s))" : "\(m):\(two(s))"
    }

    /// "Thought · 12s" once a thought ends, "Thinking · 4s" while it runs; the word alone without
    /// times (REQ-CHATUI-005).
    static func thoughtTitle(_ item: ConversationItem, nowMs: Int64) -> String {
        let word = item.status == .running ? "Thinking" : "Thought"
        guard let ms = elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs, nowMs: nowMs) else { return word }
        return "\(word) · \(short(ms: ms))"
    }

    /// How long something ran: to its end, or to `nowMs` while it runs. Nil without a start.
    static func elapsedMs(startedAtMs: Int64?, endedAtMs: Int64?, nowMs: Int64) -> Int64? {
        guard let startedAtMs else { return nil }
        return max(0, (endedAtMs ?? nowMs) - startedAtMs)
    }
}

// MARK: - Activity

/// What one activity item counts as in a group's summary.
nonisolated enum AgentChatActivityKind: Equatable, Sendable {
    case read, search, command, web, tool

    /// The verb column of an expanded group ("Read", "Searched", "Ran", "Searched web", "Used").
    var verb: String {
        switch self {
        case .read: return "Read"
        case .search: return "Searched"
        case .command: return "Ran"
        case .web: return "Searched web"
        case .tool: return "Used"
        }
    }

    /// The verb while it runs ("Running `cargo test` · 0:14").
    var runningVerb: String {
        switch self {
        case .read: return "Reading"
        case .search: return "Searching"
        case .command: return "Running"
        case .web: return "Searching web"
        case .tool: return "Using"
        }
    }

    /// One part of a summary: "read 3 files", "searched 2", "ran 1", "searched the web 1",
    /// "used 2 tools".
    func phrase(_ count: Int) -> String {
        switch self {
        case .read: return "read \(count) \(count == 1 ? "file" : "files")"
        case .search: return "searched \(count)"
        case .command: return "ran \(count)"
        case .web: return "searched the web \(count)"
        case .tool: return "used \(count) \(count == 1 ? "tool" : "tools")"
        }
    }
}

nonisolated enum AgentChatActivity {
    /// The kind an item counts as, or nil when it is not activity (text, a file change, ...).
    static func kind(of item: ConversationItem) -> AgentChatActivityKind? {
        switch item.body {
        case .command: return .command
        case .webSearch: return .web
        case .tool(let name, let category, _, _, _):
            switch category {
            case "read": return .read
            case "search": return .search
            case "execute": return .command
            case "fetch": return name.lowercased().contains("search") ? .web : .tool
            default: return .tool
            }
        default: return nil
        }
    }

    /// Whether the item failed: its status, or a command's non-zero exit.
    static func failed(_ item: ConversationItem) -> Bool {
        if item.status == .failed { return true }
        if case .command(_, _, let exitCode) = item.body, let exitCode, exitCode != 0 { return true }
        return false
    }

    /// "Read 3 files, searched 2, ran 1": counts in order of first appearance, the first word
    /// capitalised, with ", 1 failed" when any failed (REQ-CHATUI-007). Items that are not
    /// activity (a thought between two reads) are not counted.
    static func summary(_ items: [ConversationItem]) -> String {
        var order: [AgentChatActivityKind] = []
        var counts: [AgentChatActivityKind: Int] = [:]
        var failures = 0
        for item in items {
            guard let kind = kind(of: item) else { continue }
            if counts[kind] == nil { order.append(kind) }
            counts[kind, default: 0] += 1
            if failed(item) { failures += 1 }
        }
        var parts = order.map { $0.phrase(counts[$0] ?? 0) }
        if failures > 0 { parts.append("\(failures) failed") }
        let text = parts.joined(separator: ", ")
        return text.prefix(1).uppercased() + text.dropFirst()
    }

    /// One row of an expanded group: verb · target · meta.
    static func row(_ item: ConversationItem, projectRoot: String? = nil, nowMs: Int64) -> AgentChatActivityRow? {
        guard let kind = kind(of: item) else { return nil }
        return AgentChatActivityRow(
            id: item.id, kind: kind, verb: kind.verb, target: target(item, projectRoot: projectRoot),
            meta: meta(item, kind: kind, nowMs: nowMs), failed: failed(item))
    }

    /// What the item worked on: a path relative to the project, a pattern, the command's first
    /// line, a query, the tool's name.
    static func target(_ item: ConversationItem, projectRoot: String? = nil) -> String {
        switch item.body {
        case .command(let command, _, _):
            return firstLine(command)
        case .webSearch(let query, _):
            return query
        case .tool(let name, let category, let title, _, _):
            let text = title.isEmpty ? name : firstLine(title)
            return category == "read" || category == "edit" ? relativePath(text, to: projectRoot) : text
        case .fileChange(let changes):
            return changes.map { relativePath($0.path, to: projectRoot) }.joined(separator: ", ")
        default:
            return ""
        }
    }

    /// What is known about how it went: "264 lines", "6 matches", "exit 1", "4 results",
    /// "running 0:14", "failed"; nil when nothing is.
    static func meta(_ item: ConversationItem, kind: AgentChatActivityKind, nowMs: Int64) -> String? {
        if item.status == .running {
            guard let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: nil, nowMs: nowMs)
            else { return "running" }
            return "running \(AgentChatDuration.clock(ms: ms))"
        }
        switch item.body {
        case .command(_, _, let exitCode):
            if let exitCode, exitCode != 0 { return "exit \(exitCode)" }
            return item.status == .failed ? "failed" : nil
        case .webSearch(_, let results):
            if item.status == .failed { return "failed" }
            return results.isEmpty ? nil : "\(results.count) \(results.count == 1 ? "result" : "results")"
        case .tool(_, _, _, _, let output):
            if item.status == .failed { return "failed" }
            switch kind {
            case .read:
                let count = lineCount(output)
                return count == 0 ? nil : "\(count) \(count == 1 ? "line" : "lines")"
            case .search:
                guard let count = matchCount(output) else { return nil }
                return "\(count) \(count == 1 ? "match" : "matches")"
            default:
                return nil
            }
        default:
            return item.status == .failed ? "failed" : nil
        }
    }

    /// Lines a read returned, without the trailing empty line.
    static func lineCount(_ output: String) -> Int {
        var lines = output.split(separator: "\n", omittingEmptySubsequences: false)
        while let last = lines.last, last.trimmingCharacters(in: .whitespaces).isEmpty { lines.removeLast() }
        return lines.count
    }

    /// Matches a search returned: the count it states ("Found 3 files"), none for "No files
    /// found", else one per non-empty line. Nil for no output.
    static func matchCount(_ output: String) -> Int? {
        let lines = output.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
        guard let first = lines.first else { return nil }
        let words = first.split(separator: " ")
        if words.count >= 2, words[0] == "Found", let count = Int(words[1]) { return count }
        if lines.count == 1, first.hasPrefix("No ") { return 0 }
        return lines.count
    }

    static func firstLine(_ text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        return trimmed.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? ""
    }

    /// `path` relative to `root` when inside it; unchanged otherwise.
    static func relativePath(_ path: String, to root: String?) -> String {
        guard let root, !root.isEmpty else { return path }
        let base = root.hasSuffix("/") ? root : root + "/"
        return path.hasPrefix(base) ? String(path.dropFirst(base.count)) : path
    }
}

nonisolated struct AgentChatActivityRow: Equatable, Identifiable, Sendable {
    let id: String
    let kind: AgentChatActivityKind
    let verb: String
    let target: String
    let meta: String?
    let failed: Bool
}

// MARK: - Transcript

/// One request per visit to the top. Geometry can change several times during a page load.
nonisolated struct AgentChatHistoryPaging {
    private var requestedAtTop = false
    private var loading = false

    mutating func request(atTop: Bool, cursor: String?) -> String? {
        if !atTop {
            requestedAtTop = false
            return nil
        }
        if loading {
            requestedAtTop = true
            return nil
        }
        guard let cursor, !requestedAtTop else { return nil }
        requestedAtTop = true
        loading = true
        return cursor
    }

    mutating func finish() {
        loading = false
    }

    static func restoredOffset(offset: CGFloat, oldHeight: CGFloat, newHeight: CGFloat) -> CGFloat? {
        guard newHeight > oldHeight else { return nil }
        return offset + (newHeight - oldHeight)
    }
}

/// A tool card reveals its details only after the reader activates its header.
nonisolated struct AgentChatToolDisclosure {
    private(set) var isOpen = false

    mutating func toggle() {
        isOpen.toggle()
    }
}

/// One thing in an agent's section, in order.
nonisolated enum AgentChatBlock: Equatable, Identifiable, Sendable {
    /// Assistant text, drawn as markdown.
    case text(ConversationItem)
    /// "Thought · 12s", or "Thinking" while it runs.
    case thought(ConversationItem)
    /// Consecutive activity folded into one summary line. May hold the thoughts between them.
    case activity(id: String, items: [ConversationItem])
    /// A running tool at the end of the activity: its own header, ticking.
    case live(ConversationItem)
    /// A command on its own (nothing else around it): command, duration, last output, exit.
    case command(ConversationItem)
    case fileChange(ConversationItem)
    /// A subagent with the items done under it and its final reply.
    case subagent(ConversationItem, children: [ConversationItem], reply: String?, nested: [AgentChatBlock])
    case plan(ConversationItem)
    case notice(ConversationItem)

    var id: String {
        switch self {
        case .activity(let id, _): return "group-" + id
        case .text(let item), .thought(let item), .live(let item), .command(let item), .fileChange(let item),
            .plan(let item), .notice(let item), .subagent(let item, _, _, _):
            return item.id
        }
    }
}

/// One entry of the transcript column.
nonisolated enum AgentChatEntry: Equatable, Identifiable, Sendable {
    case user(ConversationItem)
    /// Everything the agent did between two user messages (or in one turn), beside the logo.
    case agent(id: String, blocks: [AgentChatBlock])
    /// "Earlier messages summarized".
    case compaction(ConversationItem)

    var id: String {
        switch self {
        case .user(let item), .compaction(let item): return item.id
        case .agent(let id, _): return "agent-" + id
        }
    }
}

nonisolated enum AgentChatTranscriptBuilder {
    /// The transcript for `items` (CHATUI-005: the client groups, the daemon sends one item per
    /// thing the agent did). Items done under a subagent appear only in its card (REQ-CHATUI-014).
    static func entries(_ items: [ConversationItem]) -> [AgentChatEntry] {
        let ids = Set(items.map(\.id))
        var children: [String: [ConversationItem]] = [:]
        var top: [ConversationItem] = []
        for item in items {
            if let parent = item.parentItemId {
                // An orphan (its subagent outside the window) is not drawn in the main column.
                if ids.contains(parent) { children[parent, default: []].append(item) }
            } else {
                top.append(item)
            }
        }

        var entries: [AgentChatEntry] = []
        var section: [ConversationItem] = []
        var sectionTurn: String?

        func flush() {
            guard let first = section.first else { return }
            let blocks = self.blocks(section, children: children)
            if !blocks.isEmpty { entries.append(.agent(id: first.id, blocks: blocks)) }
            section = []
            sectionTurn = nil
        }

        for item in top {
            switch item.body {
            case .userMessage:
                flush()
                entries.append(.user(item))
            case .compaction:
                flush()
                entries.append(.compaction(item))
            case .unknown:
                continue
            default:
                // An agent speaking unprompted starts its own section (a new turn, no bubble).
                if !section.isEmpty, let turn = item.turnId, let sectionTurn, turn != sectionTurn { flush() }
                if section.isEmpty { sectionTurn = item.turnId }
                section.append(item)
            }
        }
        flush()
        return entries
    }

    /// The blocks of one section, from its items in order.
    static func blocks(_ items: [ConversationItem], children: [String: [ConversationItem]] = [:]) -> [AgentChatBlock] {
        var blocks: [AgentChatBlock] = []
        var run: [ConversationItem] = []
        var heldThoughts: [ConversationItem] = []

        func closeRun() {
            blocks.append(contentsOf: activityBlocks(run))
            run = []
            blocks.append(contentsOf: heldThoughts.map(AgentChatBlock.thought))
            heldThoughts = []
        }

        for item in items {
            if AgentChatActivity.kind(of: item) != nil {
                if let last = run.last, last.turnId != item.turnId { closeRun() }
                // Thoughts between two activity items stay inside the group.
                run.append(contentsOf: heldThoughts)
                heldThoughts = []
                run.append(item)
                continue
            }
            if case .reasoning = item.body, !run.isEmpty {
                heldThoughts.append(item)
                continue
            }
            closeRun()
            switch item.body {
            case .assistantMessage(let text):
                if !text.isEmpty { blocks.append(.text(item)) }
            case .reasoning(let text):
                // An ended thought with neither text nor times says nothing.
                if !text.isEmpty || item.status == .running || item.startedAtMs != nil { blocks.append(.thought(item)) }
            case .fileChange(let changes):
                if !changes.isEmpty { blocks.append(.fileChange(item)) }
            case .subagent:
                blocks.append(subagentBlock(item, children: children))
            case .plan(let entries):
                if !entries.isEmpty { blocks.append(.plan(item)) }
            case .notice(_, let text):
                if !text.isEmpty { blocks.append(.notice(item)) }
            default:
                break
            }
        }
        closeRun()
        return blocks
    }

    private static func subagentBlock(_ item: ConversationItem, children: [String: [ConversationItem]]) -> AgentChatBlock {
        let directChildren = children[item.id] ?? []
        let nested = directChildren.compactMap { child -> AgentChatBlock? in
            guard case .subagent = child.body else { return nil }
            return subagentBlock(child, children: children)
        }
        return .subagent(item, children: directChildren, reply: reply(directChildren), nested: nested)
    }

    /// A run of activity: running items at its end on their own lines (REQ-CHATUI-009), the rest
    /// as one group, or a command card when the run is one command.
    static func activityBlocks(_ run: [ConversationItem]) -> [AgentChatBlock] {
        var rest = run
        var live: [ConversationItem] = []
        while let last = rest.last {
            if case .reasoning = last.body {
                rest.removeLast()
                continue
            }
            guard last.status == .running else { break }
            live.insert(rest.removeLast(), at: 0)
        }
        // Thoughts left at the end of the group go back where they were: after it.
        let trailing = run[rest.count...].filter { if case .reasoning = $0.body { return true } else { return false } }
        var blocks: [AgentChatBlock] = []
        let counted = rest.filter { AgentChatActivity.kind(of: $0) != nil }
        if counted.count == 1, rest.count == 1, case .command = counted[0].body {
            blocks.append(.command(counted[0]))
        } else if let first = counted.first {
            blocks.append(.activity(id: first.id, items: rest))
        }
        for item in live {
            if case .command = item.body {
                blocks.append(.command(item))
            } else {
                blocks.append(.live(item))
            }
        }
        blocks.append(contentsOf: trailing.map(AgentChatBlock.thought))
        return blocks
    }

    /// A subagent's final reply: the last thing it said.
    static func reply(_ children: [ConversationItem]) -> String? {
        for item in children.reversed() {
            if case .assistantMessage(let text) = item.body, !text.isEmpty { return text }
        }
        return nil
    }

    /// Whether the newest item already shows the agent at work (a running line, "Thinking", a
    /// running subagent), so no separate working indicator is needed.
    static func showsLiveActivity(_ items: [ConversationItem]) -> Bool {
        guard let last = items.last(where: { $0.parentItemId == nil }) else { return false }
        if last.status == .running { return true }
        return items.contains { $0.parentItemId != nil && $0.status == .running }
    }
}

// MARK: - Subagents

nonisolated enum AgentChatSubagent {
    static func endedAtMs(_ item: ConversationItem, turn: ConversationTurn?) -> Int64? {
        if let end = item.endedAtMs { return end }
        guard let turn, item.turnId == turn.id else { return nil }
        return turn.endedAtMs
    }

    /// "Explore agent · Map the chat UI", or the title alone when the agent type is unknown.
    static func title(_ item: ConversationItem) -> String {
        guard case .subagent(let title, let agent) = item.body else { return "" }
        guard let agent, !agent.isEmpty else { return title }
        let type = agent.prefix(1).uppercased() + agent.dropFirst()
        let label = type.lowercased().hasSuffix("agent") ? type : type + " agent"
        return title.isEmpty ? label : "\(label) · \(title)"
    }

    /// A subagent's activity or file change as a compact verb-and-target row.
    static func row(_ item: ConversationItem, projectRoot: String? = nil, nowMs: Int64) -> AgentChatActivityRow? {
        if let row = AgentChatActivity.row(item, projectRoot: projectRoot, nowMs: nowMs) { return row }
        if case .fileChange(let changes) = item.body, let first = changes.first {
            return AgentChatActivityRow(
                id: item.id, kind: .tool, verb: AgentChatDiff.verb(kind: first.kind),
                target: AgentChatActivity.target(item, projectRoot: projectRoot), meta: nil,
                failed: item.status == .failed)
        }
        return nil
    }
}

// MARK: - Diffs

nonisolated struct AgentChatDiffLine: Equatable, Sendable {
    enum Kind: Equatable, Sendable { case header, context, added, removed }
    let kind: Kind
    /// Without its `+`, `-` or space prefix; the whole header for a header.
    let text: String
    /// The line number shown: the new file's for added and context lines, the old file's for
    /// removed ones; nil without hunks and for headers.
    let number: Int?
}

nonisolated enum AgentChatDiff {
    /// Preview rows, including hunk headers and context, before "N more lines".
    static let collapsedLineLimit = 24
    /// Lines an expanded card shows at most; past this the file opens in the editor.
    static let expandedLineLimit = 400

    /// "Edited", "Created", "Deleted".
    static func verb(kind: String) -> String {
        switch kind {
        case "add": return "Created"
        case "delete": return "Deleted"
        default: return "Edited"
        }
    }

    /// The rows of a change: numbered from its hunks when the agent gave them, else the diff's
    /// lines with no numbers.
    static func lines(_ change: ConversationFileChange) -> [AgentChatDiffLine] {
        if !change.hunks.isEmpty {
            var result: [AgentChatDiffLine] = []
            for hunk in change.hunks {
                result.append(AgentChatDiffLine(
                    kind: .header,
                    text: "@@ -\(hunk.oldStart),\(hunk.oldLines) +\(hunk.newStart),\(hunk.newLines) @@", number: nil))
                var old = hunk.oldStart
                var new = hunk.newStart
                for line in hunk.lines {
                    switch line.first {
                    case "+":
                        result.append(AgentChatDiffLine(kind: .added, text: String(line.dropFirst()), number: new))
                        new += 1
                    case "-":
                        result.append(AgentChatDiffLine(kind: .removed, text: String(line.dropFirst()), number: old))
                        old += 1
                    case "\\":
                        continue  // "\ No newline at end of file"
                    default:
                        result.append(AgentChatDiffLine(kind: .context, text: String(line.dropFirst()), number: new))
                        old += 1
                        new += 1
                    }
                }
            }
            return result
        }
        var result: [AgentChatDiffLine] = []
        var lines = change.diff.split(separator: "\n", omittingEmptySubsequences: false).map(String.init)
        while lines.last == "" { lines.removeLast() }
        // Without structured hunks, a unified patch may still carry its two file headers.
        // Inside a hunk, the same prefixes can be actual changed text.
        if lines.count >= 3, lines[0].hasPrefix("--- "), lines[1].hasPrefix("+++ "), lines[2].hasPrefix("@@") {
            lines.removeFirst(2)
        }
        for line in lines {
            if line.hasPrefix("\\ No newline at end of file") { continue }
            if line.hasPrefix("@@") {
                result.append(AgentChatDiffLine(kind: .header, text: line, number: nil))
            } else if line.hasPrefix("+") {
                result.append(AgentChatDiffLine(kind: .added, text: String(line.dropFirst()), number: nil))
            } else if line.hasPrefix("-") {
                result.append(AgentChatDiffLine(kind: .removed, text: String(line.dropFirst()), number: nil))
            } else {
                result.append(AgentChatDiffLine(kind: .context, text: String(line.dropFirst(line.hasPrefix(" ") ? 1 : 0)), number: nil))
            }
        }
        return result
    }

    /// Added and removed line counts.
    static func counts(_ lines: [AgentChatDiffLine]) -> (added: Int, removed: Int) {
        (lines.filter { $0.kind == .added }.count, lines.filter { $0.kind == .removed }.count)
    }

    /// The rows to draw and how many more the expander names: "38 more lines".
    static func visible(_ lines: [AgentChatDiffLine], expanded: Bool) -> (shown: ArraySlice<AgentChatDiffLine>, more: Int) {
        let count = min(lines.count, expanded ? expandedLineLimit : collapsedLineLimit)
        return (lines.prefix(count), expanded ? 0 : lines.count - count)
    }

    /// The highlighter's language for a path: its extension ("swift", "rs", "tsx"), or "".
    static func language(forPath path: String) -> String {
        let name = path.split(separator: "/").last.map(String.init) ?? path
        guard let dot = name.lastIndex(of: "."), dot != name.startIndex else {
            switch name.lowercased() {
            case "dockerfile", "makefile": return name.lowercased()
            default: return ""
            }
        }
        return String(name[name.index(after: dot)...]).lowercased()
    }
}

// MARK: - Banners

/// A condition the person must act on, shown above the composer (States.dc.html).
nonisolated enum AgentChatBanner: Equatable, Sendable {
    /// "Usage limit reached · resets at 4:00 PM"; no time (and no "Notify me") when the reset
    /// time is unknown or already passed.
    case usageLimit(resetsAtMs: Int64?)
    /// "Lost connection to Claude" with Retry.
    case lostConnection
    /// "Message failed" with Retry once an auth failure has been resolved.
    case retryAfterSignIn
    /// "Codex isn’t signed in" with Sign in.
    case signIn

    /// The banner for this state, or nil (REQ-CHATUI-018 to 022). Sign-in wins over a usage
    /// limit, which wins over a lost connection. A completed turn proves the agent is signed in
    /// and clears every banner but a limit the agent still reports.
    static func derive(
        turn: ConversationTurn?, rateLimit: ConversationRateLimit?, signedIn: Bool? = nil, nowMs: Int64
    ) -> AgentChatBanner? {
        let failed = turn?.status == "failed"
        let completed = turn?.status == "completed"
        let authFailure = failed && turn?.failure == "auth"
        if authFailure && signedIn != true { return .signIn }
        if signedIn == false && !completed { return .signIn }
        let limitedTurn = failed && turn?.failure == "usage_limit"
        let limited = rateLimit?.status == "limited"
        if limitedTurn || limited {
            let reset = (limitedTurn ? turn?.retryAtMs : nil) ?? rateLimit?.resetsAtMs
            return .usageLimit(resetsAtMs: reset.flatMap { $0 > nowMs ? $0 : nil })
        }
        if failed { return authFailure ? .retryAfterSignIn : .lostConnection }
        return nil
    }

    /// "Usage limit reached · resets at 4:00 PM" in the viewer's locale; the weekday too when the
    /// reset is not today.
    static func usageLimitTitle(
        resetsAtMs: Int64?, nowMs: Int64, locale: Locale = .current, timeZone: TimeZone = .current
    ) -> String {
        guard let resetsAtMs, resetsAtMs > nowMs else { return "Usage limit reached" }
        let reset = Date(timeIntervalSince1970: Double(resetsAtMs) / 1000)
        let now = Date(timeIntervalSince1970: Double(nowMs) / 1000)
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        calendar.locale = locale
        var style = Date.FormatStyle(date: .omitted, time: .shortened, locale: locale, calendar: calendar, timeZone: timeZone)
        if !calendar.isDate(reset, inSameDayAs: now) { style = style.weekday(.abbreviated) }
        return "Usage limit reached · resets at \(reset.formatted(style))"
    }

    /// "Lost connection to Claude".
    static func lostConnectionTitle(agentName: String) -> String { "Lost connection to \(agentName)" }

    /// "Codex isn’t signed in".
    static func signInTitle(agentName: String) -> String { "\(agentName) isn’t signed in" }

    /// The command that signs the agent in, run in a terminal agent; nil for an agent with no
    /// known one (the banner then has no button).
    static func loginCommand(agentType: String) -> String? {
        switch agentType {
        case "claude": return "claude auth login"
        case "codex": return "codex login"
        case "opencode": return "opencode auth login"
        default: return nil
        }
    }
}

// MARK: - Following

/// Whether the transcript follows new output (CHATUI-009): it does while the reader is at the
/// bottom, stops the moment they scroll, and resumes when they come back to the bottom or jump
/// to the latest.
nonisolated struct AgentChatFollowState: Equatable, Sendable {
    /// How near the bottom still counts as at the bottom.
    static let tolerance: CGFloat = 32

    private(set) var isFollowing = true
    private(set) var isUserScrolling = false

    /// New output scrolls the transcript.
    var shouldFollowNewOutput: Bool { isFollowing && !isUserScrolling }
    /// The reader is away from the latest: offer the way back.
    var showsJumpToLatest: Bool { !isFollowing }

    mutating func userBeganScrolling() {
        isUserScrolling = true
        isFollowing = false
    }

    mutating func userEndedScrolling(distanceFromBottom: CGFloat) {
        isUserScrolling = false
        isFollowing = distanceFromBottom <= Self.tolerance
    }

    /// Whether a new position brings following back: at the bottom, not mid-gesture. A position
    /// never stops following; only the reader's gesture does.
    func resumes(atDistanceFromBottom distance: CGFloat) -> Bool {
        !isFollowing && !isUserScrolling && distance <= Self.tolerance
    }

    mutating func jumpToLatest() {
        isFollowing = true
        isUserScrolling = false
    }

    static func distanceFromBottom(contentHeight: CGFloat, viewportHeight: CGFloat, offsetY: CGFloat) -> CGFloat {
        max(0, contentHeight - (offsetY + viewportHeight))
    }
}
