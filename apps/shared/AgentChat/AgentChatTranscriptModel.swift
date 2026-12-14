import Foundation
import ImageIO
import Observation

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

    /// "Thought 12s" once a thought ends, "Thinking 4s" while it runs; the word alone without
    /// times (REQ-CHATUI-005).
    static func thoughtTitle(_ item: ConversationItem, nowMs: Int64) -> String {
        let word = item.status == .running ? "Thinking" : "Thought"
        guard let ms = elapsedMs(
            startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs,
            nowMs: item.status == .running ? nowMs : item.startedAtMs ?? nowMs
        ), item.status == .running || item.endedAtMs != nil else { return word }
        return "\(word) \(short(ms: ms))"
    }

    /// "2 minutes 14 seconds", "1 hour 2 minutes": a duration read aloud.
    static func spoken(ms: Int64) -> String {
        let seconds = max(1, (max(0, ms) + 500) / 1000)
        func unit(_ n: Int64, _ word: String) -> String { "\(n) \(word)\(n == 1 ? "" : "s")" }
        if seconds < 60 { return unit(seconds, "second") }
        if seconds < 3600 {
            let rest = seconds % 60
            return rest == 0 ? unit(seconds / 60, "minute") : unit(seconds / 60, "minute") + " " + unit(rest, "second")
        }
        let minutes = (seconds % 3600) / 60
        return minutes == 0 ? unit(seconds / 3600, "hour") : unit(seconds / 3600, "hour") + " " + unit(minutes, "minute")
    }

    /// How long something ran: to its end, or to `nowMs` while it runs. Nil without a start.
    static func elapsedMs(startedAtMs: Int64?, endedAtMs: Int64?, nowMs: Int64) -> Int64? {
        guard let startedAtMs else { return nil }
        return max(0, (endedAtMs ?? nowMs) - startedAtMs)
    }
}

// MARK: - Activity

/// What one activity item counts as in a group's summary.
nonisolated enum AgentChatActivityKind: Hashable, Sendable {
    case read, search, command, web, tool, edit

    /// The verb column of an expanded group ("Read", "Searched", "Ran", "Searched web", "Used").
    var verb: String {
        switch self {
        case .read: return "Read"
        case .search: return "Searched"
        case .command: return "Ran"
        case .web: return "Searched web"
        case .tool: return "Used"
        case .edit: return "Edited"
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
        case .edit: return "Editing"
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
        case .edit: return "edited \(count) \(count == 1 ? "file" : "files")"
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
            case "edit": return .edit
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

    private enum SummaryKind: Hashable {
        case activity(AgentChatActivityKind), thought, created, deleted

        func phrase(_ count: Int) -> String {
            switch self {
            case .activity(let kind): return kind.phrase(count)
            case .thought: return count == 1 ? "thought" : "thought \(count) times"
            case .created: return "created \(count) \(count == 1 ? "file" : "files")"
            case .deleted: return "deleted \(count) \(count == 1 ? "file" : "files")"
            }
        }

        init(change: ConversationFileChange) {
            switch change.kind {
            case "add": self = .created
            case "delete": self = .deleted
            default: self = .activity(.edit)
            }
        }
    }

    /// A group heading, in order of the first occurrence of each kind of work.
    static func summaryParts(_ items: [ConversationItem]) -> [AgentChatActivityLabel] {
        var order: [SummaryKind] = []
        var counts: [SummaryKind: Int] = [:]
        var edits: [SummaryKind: (paths: Set<String>, added: Int, removed: Int)] = [:]
        var thoughtDuration: Int64?
        var failures = 0

        func record(_ kind: SummaryKind) {
            if counts[kind] == nil { order.append(kind) }
            counts[kind, default: 0] += 1
        }

        func recordEdit(_ kind: SummaryKind, path: String, added: Int = 0, removed: Int = 0) {
            record(kind)
            var total = edits[kind, default: ([], 0, 0)]
            total.paths.insert(path)
            total.added += added
            total.removed += removed
            edits[kind] = total
        }

        for item in items {
            if failed(item) { failures += 1 }
            switch item.body {
            case .reasoning:
                record(.thought)
                if let start = item.startedAtMs, let end = item.endedAtMs {
                    thoughtDuration = (thoughtDuration ?? 0) + max(0, end - start)
                }
            case .fileChange(let changes):
                for change in changes {
                    let counts = AgentChatDiff.counts(of: change)
                    recordEdit(SummaryKind(change: change), path: change.path, added: counts.added, removed: counts.removed)
                }
            default:
                if let kind = kind(of: item) {
                    if kind == .edit, case .tool(_, _, let title, _, _) = item.body {
                        if firstLine(title).isEmpty { record(.activity(.tool)) }
                        else { recordEdit(.activity(kind), path: target(item)) }
                    } else {
                        record(.activity(kind))
                    }
                }
            }
        }

        var result: [AgentChatActivityLabel] = []
        for kind in order {
            let edit = edits[kind]
            let phrase = kind.phrase(edit?.paths.count ?? counts[kind, default: 0])
            result.append(.plain(result.isEmpty ? phrase.prefix(1).uppercased() + phrase.dropFirst() : ", " + phrase))
            if kind == .thought, let thoughtDuration {
                result.append(.plain(" " + AgentChatDuration.short(ms: thoughtDuration)))
            }
            if let edit {
                result.append(contentsOf: lineCounts(added: edit.added, removed: edit.removed))
            }
        }
        if failures > 0 {
            if !result.isEmpty { result.append(.plain(", ")) }
            result.append(.failure("\(failures) failed"))
        }
        return result
    }

    static func summary(_ items: [ConversationItem]) -> String {
        summaryParts(items).map(\.text).joined()
    }

    static func lineCounts(added: Int, removed: Int) -> [AgentChatActivityLabel] {
        var parts: [AgentChatActivityLabel] = []
        if added > 0 { parts += [.plain(" "), .added(added)] }
        if removed > 0 { parts += [.plain(" "), .removed(removed)] }
        return parts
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

nonisolated enum AgentChatActivityLabel: Equatable, Sendable {
    case plain(String), monospace(String), added(Int), removed(Int), failure(String)
    /// Amber: a hook that blocked or failed.
    case warning(String)

    var text: String {
        switch self {
        case .plain(let text), .monospace(let text), .failure(let text), .warning(let text): return text
        case .added(let count): return "+\(count)"
        case .removed(let count): return "−\(count)"
        }
    }

    var accessibilityText: String {
        switch self {
        case .added(let count): return "\(count) added"
        case .removed(let count): return "\(count) removed"
        default: return text
        }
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

/// The newest rows the transcript draws (PERF-NAV-7). The column is an eager `VStack` (a lazy
/// one never settles its layout of selectable text), so every drawn row is built and laid out
/// when the chat opens: a long chat draws only its newest page and older rows page in as the
/// reader nears the top, the rows already loaded first, then the daemon's older history.
///
/// A page is measured in what the column draws, not in rows: one agent row holds a whole turn
/// (its replies and folded activity), so 400 items of a real session are 112 rows but 203
/// bubbles and blocks. Rows are drawn whole, newest first, until a page's worth is reached.
///
/// The first drawn row is remembered by id, so rows streamed in at the bottom do not push it out
/// and the reader's place holds. It is filled while `body` runs and is not observed; only a
/// reveal or a reset changes `generation`, which a drawing transcript reads to draw again.
@Observable
nonisolated final class AgentChatTranscriptWindow {
    /// Bubbles and blocks per page: several screens of a long chat.
    static let defaultPageSize = 80

    let pageSize: Int
    /// Bumped by `revealOlder` and `reset`.
    private(set) var generation = 0
    /// Rows older than the first drawn one, as of the last draw.
    @ObservationIgnored private(set) var hiddenRows = 0
    /// The last draw reached past the newest page (older pages were revealed).
    @ObservationIgnored private(set) var drawsOlderPages = false
    @ObservationIgnored private var firstRowId: String?
    @ObservationIgnored private var revealedPages = 0
    /// While the reader is away from the latest, streamed changes are drawn in batches.
    @ObservationIgnored private(set) var batchesChanges = false
    /// The items drawn while batching, until the next batch.
    @ObservationIgnored private var batch: [ConversationItem]?
    /// The items changed (a draw was asked for) since the batch was taken.
    @ObservationIgnored private var batchIsStale = false

    /// How often a reader scrolled away from the latest sees streamed changes (PERF-NAV-7).
    static let batchInterval: Duration = .seconds(1)

    init(pageSize: Int = AgentChatTranscriptWindow.defaultPageSize) {
        self.pageSize = max(1, pageSize)
    }

    var hasHiddenRows: Bool { hiddenRows > 0 }

    /// The rows to draw: from the remembered first row (the newest page when there is none, or
    /// it is gone), plus any pages revealed since the last draw.
    func visible(_ rows: [AgentChatTranscriptRow]) -> ArraySlice<AgentChatTranscriptRow> {
        _ = generation
        guard !rows.isEmpty else {
            firstRowId = nil
            hiddenRows = 0
            revealedPages = 0
            drawsOlderPages = false
            return rows[...]
        }
        var start = firstRowId.flatMap { id in rows.firstIndex { $0.id == id } }
            ?? Self.start(of: pageSize, endingAt: rows.count, in: rows)
        if revealedPages > 0 {
            start = Self.start(of: pageSize * revealedPages, endingAt: start, in: rows)
            revealedPages = 0
        }
        firstRowId = rows[start].id
        hiddenRows = start
        drawsOlderPages = start < Self.start(of: pageSize, endingAt: rows.count, in: rows)
        return rows[start...]
    }

    /// The items to draw. Following the latest, `latest`; while batching, the items of the last
    /// batch. Each streamed chunk otherwise lays out every selectable text the column draws
    /// again, and scrolling through revealed history drops frames (PERF-NAV-7).
    func items(_ latest: [ConversationItem]) -> [ConversationItem] {
        _ = generation
        guard batchesChanges else {
            batch = nil
            return latest
        }
        if let batch {
            // Asked to draw again: the items changed since the batch was taken.
            batchIsStale = true
            return batch
        }
        batch = latest
        batchIsStale = false
        return latest
    }

    /// Starts or stops batching. Stopping, when the reader is back at the latest, draws the
    /// newest items at once; true when that draws changes that were held.
    @discardableResult
    func batchChanges(_ batching: Bool) -> Bool {
        guard batching != batchesChanges else { return false }
        batchesChanges = batching
        let held = batch != nil && batchIsStale
        batch = nil
        batchIsStale = false
        guard !batching, held else { return false }
        generation += 1
        return true
    }

    /// Draws the changes held since the last batch, if any; `force` draws the newest items even
    /// when no draw was asked for yet (history just prepended).
    func applyBatch(force: Bool = false) {
        guard batchesChanges, batch != nil, force || batchIsStale else { return }
        batch = nil
        batchIsStale = false
        generation += 1
    }

    /// The reader is back at the latest: draw only the newest page again, so pages revealed while
    /// reading back stop being laid out each time streamed output grows a reply (PERF-NAV-7).
    func returnToNewestPage() {
        guard drawsOlderPages else { return }
        reset()
    }

    /// Draws one more page of older rows. Without `force`, only when loaded rows are hidden;
    /// `force` is for a page of history just prepended, whose rows the last draw did not see.
    @discardableResult
    func revealOlder(force: Bool = false) -> Bool {
        guard force || hiddenRows > 0 else { return false }
        revealedPages += 1
        generation += 1
        return true
    }

    /// Back to the newest page on the next draw.
    func reset() {
        firstRowId = nil
        hiddenRows = 0
        revealedPages = 0
        drawsOlderPages = false
        batchesChanges = false
        batch = nil
        batchIsStale = false
        generation += 1
    }

    /// The first row of the whole rows before `end` that draw at least `size`.
    private static func start(of size: Int, endingAt end: Int, in rows: [AgentChatTranscriptRow]) -> Int {
        var start = end
        var drawn = 0
        while start > 0, drawn < size {
            start -= 1
            drawn += rows[start].drawnCount
        }
        return start
    }
}

/// The reader's choices are keyed by item, so a live item keeps its detail choice when grouped.
nonisolated struct AgentChatToolDisclosure {
    private var opened: [String: Bool] = [:]

    func isOpen(_ id: String, fallback: Bool = false) -> Bool { opened[id] ?? fallback }

    mutating func toggle(_ id: String, fallback: Bool = false) {
        opened[id] = !isOpen(id, fallback: fallback)
    }

    func hasOpenStep(in items: [ConversationItem]) -> Bool {
        items.contains { item in
            if isOpen("item:" + item.id) || isOpen("group:" + item.id) { return true }
            guard case .fileChange(let changes) = item.body else { return false }
            return changes.contains { isOpen(AgentChatDiff.disclosureID(itemID: item.id, path: $0.path)) }
        }
    }
}

/// One thing in an agent's section, in order.
nonisolated enum AgentChatBlock: Equatable, Identifiable, Sendable {
    /// Assistant text, drawn as markdown.
    case text(ConversationItem)
    /// Consecutive activity folded into one summary line. May hold the thoughts between them.
    case activity(id: String, items: [ConversationItem])
    /// A running tool at the end of the activity: its own header, ticking.
    case live(ConversationItem)
    /// A subagent with the items done under it and its final reply.
    case subagent(ConversationItem, children: [ConversationItem], reply: String?, nested: [AgentChatBlock])
    case notice(ConversationItem)
    /// Two or more consecutive equivalent notices (same level and text) folded visually while
    /// preserving every underlying event in chronological order.
    case noticeGroup(id: String, level: String, text: String, items: [ConversationItem])
    /// "Hook PreToolUse:Bash · exit 0", folded to its output.
    case hook(ConversationItem)
    /// "Denied Bash · touch target/.daemon.lock".
    case denied(ConversationItem)
    /// "Changes in this turn · 3 files +42 −9" (Codex).
    case turnDiff(ConversationItem)
    /// A generated image card.
    case image(ConversationItem)
    /// The plan the agent proposes (Codex Plan mode): Implement plan / Keep planning.
    case planProposal(ConversationItem)
    /// "Sent to pagespace · Docs": what became of a question, MCP form or sign-in page.
    case questionOutcome(ConversationItem)
    /// "Reviewing changes against 'main'" while the review runs, from the request's target (the
    /// user message). `request` is the review request's ID.
    case reviewStart(ConversationItem, request: String)
    /// "Review · 2 findings": a review's result, parsed into findings.
    case reviewResult(ConversationItem, AgentChatReviewResult)

    var id: String {
        switch self {
        case .activity(let id, _): return "group-" + id
        case .noticeGroup(let id, _, _, _): return "notices-" + id
        case .text(let item), .live(let item), .notice(let item), .subagent(let item, _, _, _), .hook(let item),
            .denied(let item), .turnDiff(let item), .image(let item), .planProposal(let item),
            .reviewResult(let item, _), .questionOutcome(let item):
            return item.id
        case .reviewStart(let item, let request):
            return item.id == request ? "review-" + item.id : item.id
        }
    }
}

/// Presentation helper for a collapsed run of consecutive equivalent notices.
nonisolated struct AgentChatNoticeGroup: Equatable, Sendable {
    let id: String
    let level: String
    let text: String
    let items: [ConversationItem]

    var count: Int { items.count }
    var isError: Bool { level == "error" }

    var summaryLine: String {
        "\(text) · \(count) \(count == 1 ? "occurrence" : "occurrences")"
    }

    var firstTimestampMs: Int64? {
        items.compactMap { $0.startedAtMs ?? $0.endedAtMs }.min()
    }

    var latestTimestampMs: Int64? {
        items.compactMap { $0.endedAtMs ?? $0.startedAtMs }.max()
    }

    func timeRangeLabel(locale: Locale = .current, timeZone: TimeZone = .current) -> String? {
        guard let first = firstTimestampMs, let latest = latestTimestampMs else { return nil }
        let firstStr = Self.formatTimestamp(first, locale: locale, timeZone: timeZone)
        let latestStr = Self.formatTimestamp(latest, locale: locale, timeZone: timeZone)
        if firstStr == latestStr { return firstStr }
        return "First \(firstStr) · Latest \(latestStr)"
    }

    static func formatTimestamp(_ ms: Int64, locale: Locale = .current, timeZone: TimeZone = .current) -> String {
        let date = Date(timeIntervalSince1970: Double(ms) / 1000)
        var style = Date.FormatStyle(date: .abbreviated, time: .shortened)
        style.locale = locale
        style.timeZone = timeZone
        return date.formatted(style)
    }

    /// Canonical equivalence key for a notice item (`level` + trimmed text).
    static func equivalenceKey(_ item: ConversationItem) -> (level: String, text: String)? {
        guard case .notice(let level, let text) = item.body else { return nil }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return (level, trimmed)
    }
}

/// One entry of the transcript column.
nonisolated enum AgentChatEntry: Equatable, Identifiable, Sendable {
    case user(ConversationItem)
    /// Everything the agent did between two user messages (or in one turn), across the transcript column.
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
    static func entries(_ items: [ConversationItem], projectRoot: String? = nil) -> [AgentChatEntry] {
        ChatPerf.measure("TranscriptBuilder.entries", count: items.count) { buildEntries(items, projectRoot: projectRoot) }
    }

    private static func buildEntries(_ items: [ConversationItem], projectRoot: String?) -> [AgentChatEntry] {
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
        // The review request, until the next message: Codex's review-mode items follow it.
        var review: ConversationItem?
        var reviewLineShown = false

        func flush() {
            var blocks: [AgentChatBlock] = []
            if let review {
                blocks = reviewBlocks(section, children: children, projectRoot: projectRoot)
                // The line shows at once, before Codex sends anything.
                if !reviewLineShown {
                    blocks.insert(.reviewStart(review, request: review.id), at: 0)
                    reviewLineShown = true
                }
            } else if !section.isEmpty {
                blocks = self.blocks(section, children: children)
            }
            if !blocks.isEmpty, let id = section.first?.id ?? review.map({ "review-" + $0.id }) {
                entries.append(.agent(id: id, blocks: blocks))
            }
            section = []
            sectionTurn = nil
        }

        for item in top {
            if isHiddenThought(item) { continue }
            switch item.body {
            case .userMessage:
                flush()
                review = AgentChatReviewResult.isReviewRequest(item) ? item : nil
                reviewLineShown = false
                entries.append(.user(item))
            case .compaction:
                flush()
                entries.append(.compaction(item))
            case .unknown, .plan:
                continue
            default:
                // An agent speaking unprompted starts its own section (a new turn, no bubble).
                if !section.isEmpty, let turn = item.turnId, let sectionTurn, turn != sectionTurn { flush() }
                if sectionTurn == nil { sectionTurn = item.turnId }
                section.append(item)
            }
        }
        flush()
        return collapseConsecutiveNotices(entries)
    }

    /// Folds consecutive equivalent notice-only agent sections (even across adjacent single-notice
    /// turns, such as repeated rate-limit or auth retries) into one `.noticeGroup`, preserving every
    /// underlying `ConversationItem` in chronological order.
    private static func collapseConsecutiveNotices(_ entries: [AgentChatEntry]) -> [AgentChatEntry] {
        var result: [AgentChatEntry] = []
        result.reserveCapacity(entries.count)
        for entry in entries {
            if let incoming = singleNoticeInfo(entry),
                let last = result.last,
                let prev = singleNoticeInfo(last),
                prev.level == incoming.level,
                prev.text == incoming.text
            {
                let merged = prev.items + incoming.items
                let group = AgentChatBlock.noticeGroup(
                    id: prev.firstId, level: prev.level, text: prev.text, items: merged)
                result[result.count - 1] = .agent(id: prev.entryId, blocks: [group])
            } else {
                result.append(entry)
            }
        }
        return result
    }

    private static func singleNoticeInfo(
        _ entry: AgentChatEntry
    ) -> (entryId: String, firstId: String, level: String, text: String, items: [ConversationItem])? {
        guard case .agent(let entryId, let blocks) = entry, blocks.count == 1 else { return nil }
        switch blocks[0] {
        case .notice(let item):
            guard let key = AgentChatNoticeGroup.equivalenceKey(item) else { return nil }
            return (entryId, item.id, key.level, key.text, [item])
        case .noticeGroup(let id, let level, let text, let items):
            return (entryId, id, level, text, items)
        default:
            return nil
        }
    }

    /// The blocks of one section, from its items in order.
    static func blocks(_ items: [ConversationItem], children: [String: [ConversationItem]] = [:]) -> [AgentChatBlock] {
        var blocks: [AgentChatBlock] = []
        var run: [ConversationItem] = []
        var noticeRun: (level: String, text: String, items: [ConversationItem])?

        func closeRun() {
            if let first = run.first { blocks.append(.activity(id: first.id, items: run)) }
            run = []
        }

        func closeNotices() {
            guard let current = noticeRun else { return }
            noticeRun = nil
            if current.items.count == 1, let only = current.items.first {
                blocks.append(.notice(only))
            } else if let first = current.items.first {
                blocks.append(.noticeGroup(id: first.id, level: current.level, text: current.text, items: current.items))
            }
        }

        for item in items {
            if isInlineActivity(item) {
                closeNotices()
                if item.status == .running {
                    closeRun()
                    blocks.append(.live(item))
                } else {
                    run.append(item)
                }
                continue
            }
            switch item.body {
            case .assistantMessage(let text) where !text.isEmpty:
                closeNotices()
                closeRun()
                blocks.append(.text(item))
            case .subagent:
                closeNotices()
                closeRun()
                blocks.append(subagentBlock(item, children: children))
            case .notice(_, let text) where !text.isEmpty:
                closeRun()
                if let key = AgentChatNoticeGroup.equivalenceKey(item) {
                    if let existing = noticeRun, existing.level == key.level, existing.text == key.text {
                        noticeRun = (existing.level, existing.text, existing.items + [item])
                    } else {
                        closeNotices()
                        noticeRun = (key.level, key.text, [item])
                    }
                } else {
                    closeNotices()
                    blocks.append(.notice(item))
                }
            case .hook:
                closeNotices()
                closeRun()
                blocks.append(.hook(item))
            case .permissionDenied:
                closeNotices()
                closeRun()
                blocks.append(.denied(item))
            case .turnDiff(let changes) where !changes.isEmpty:
                closeNotices()
                closeRun()
                blocks.append(.turnDiff(item))
            case .generatedImage:
                closeNotices()
                closeRun()
                blocks.append(.image(item))
            case .question:
                closeNotices()
                closeRun()
                blocks.append(.questionOutcome(item))
            case .planProposal(let text) where !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty:
                closeNotices()
                closeRun()
                blocks.append(.planProposal(item))
            default:
                break
            }
        }
        closeNotices()
        closeRun()
        return blocks
    }

    /// A review turn's blocks. Codex's entering-review notice is dropped (the request's line says
    /// it), and its result (the closing notice, repeated as the agent's message) is one card when
    /// findings parse.
    static func reviewBlocks(
        _ items: [ConversationItem], children: [String: [ConversationItem]], projectRoot: String?
    ) -> [AgentChatBlock] {
        let said = Set(items.compactMap { item -> String? in
            if case .assistantMessage(let text) = item.body { return text }
            return nil
        })
        var enteredDropped = false
        var kept: [ConversationItem] = []
        var results: [String: AgentChatReviewResult] = [:]
        for item in items {
            switch item.body {
            case .notice("info", let text) where said.contains(text):
                continue
            case .notice("info", let text) where !enteredDropped && !text.isEmpty:
                enteredDropped = true
                continue
            case .notice("info", let text), .assistantMessage(let text):
                if let result = AgentChatReviewResult.parse(text, projectRoot: projectRoot) { results[item.id] = result }
            default:
                break
            }
            kept.append(item)
        }
        return blocks(kept, children: children).map { block in
            switch block {
            case .notice(let item), .text(let item):
                return results[item.id].map { .reviewResult(item, $0) } ?? block
            default:
                return block
            }
        }
    }

    static func isInlineActivity(_ item: ConversationItem) -> Bool {
        switch item.body {
        case .reasoning(let text):
            return !isHiddenThought(item) && (!text.isEmpty || item.status == .running || item.startedAtMs != nil)
        case .fileChange(let changes):
            return !changes.isEmpty
        default:
            return AgentChatActivity.kind(of: item) != nil
        }
    }

    /// Keep textless completed thoughts only when the item measured at least one second.
    private static func isHiddenThought(_ item: ConversationItem) -> Bool {
        guard item.status == .completed, case .reasoning(let text) = item.body,
              text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        else { return false }
        guard let start = item.startedAtMs, let end = item.endedAtMs else { return true }
        let (duration, overflow) = end.subtractingReportingOverflow(start)
        return overflow || duration < 1_000
    }

    static func isWelcome(_ items: [ConversationItem], requestCount: Int) -> Bool {
        requestCount == 0 && items.allSatisfy(isHiddenThought)
    }

    private static func subagentBlock(_ item: ConversationItem, children: [String: [ConversationItem]]) -> AgentChatBlock {
        let directChildren = children[item.id] ?? []
        let nested = directChildren.compactMap { child -> AgentChatBlock? in
            guard case .subagent = child.body else { return nil }
            return subagentBlock(child, children: children)
        }
        return .subagent(item, children: directChildren, reply: reply(directChildren), nested: nested)
    }

    /// A subagent's final reply: the last thing it said.
    static func reply(_ children: [ConversationItem]) -> String? {
        for item in children.reversed() {
            if case .assistantMessage(let text) = item.body, !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return text }
        }
        return nil
    }

    /// The snapshot's deliveries (keyed by request) indexed by the user message they deliver.
    static func deliveriesByMessage(_ deliveries: [String: ConversationDelivery]) -> [String: ConversationDelivery] {
        ChatPerf.measure("TranscriptBuilder.deliveriesByMessage", count: deliveries.count) {
            Dictionary(deliveries.values.map { ($0.messageId, $0) }, uniquingKeysWith: { first, _ in first })
        }
    }

    /// Whether the newest item already shows the agent at work (a running line, "Thinking", a
    /// running subagent), so no separate working indicator is needed.
    static func showsLiveActivity(_ items: [ConversationItem]) -> Bool {
        guard let last = items.last(where: { $0.parentItemId == nil && !isHiddenThought($0) }) else { return false }
        if last.status == .running { return true }
        return items.contains { $0.parentItemId != nil && $0.status == .running }
    }
}

/// One transcript entry and the revision its content last changed at. Rows compare by id and
/// revision only, so SwiftUI's diff of a settled row is O(1) whatever its length; the content
/// comparison happens once per items change, in `AgentChatTranscriptCache`.
nonisolated struct AgentChatTranscriptRow: Identifiable, Equatable, Sendable {
    let entry: AgentChatEntry
    let revision: Int
    /// The agent IDs this row's prose and subagents name, scanned once when the row is made.
    /// The transcript cache keeps a row while its entry is unchanged, so a row view built on
    /// every streamed snapshot scopes the roster to these few IDs instead of rescanning the
    /// row's text with the reference regex each time.
    let referencedAgentIDs: Set<String>

    init(entry: AgentChatEntry, revision: Int) {
        self.entry = entry
        self.revision = revision
        self.referencedAgentIDs = Self.referencedAgentIDs(in: entry)
    }

    var id: String { entry.id }

    /// Agent IDs in the row's assistant prose, and a subagent's title and agent.
    static func referencedAgentIDs(in entry: AgentChatEntry) -> Set<String> {
        guard case .agent(_, let blocks) = entry else { return [] }
        var ids: Set<String> = []
        for block in blocks {
            switch block {
            case .text(let item):
                if case .assistantMessage(let text) = item.body {
                    ids.formUnion(ChatAgentNameDisplay.referencedAgentIDs(in: text))
                }
            case .subagent(let item, _, _, _):
                if case .subagent(let title, let agent) = item.body {
                    ids.insert(title)
                    if let agent { ids.insert(agent) }
                }
            default:
                break
            }
        }
        return ids
    }

    /// The bubbles and blocks this row draws, for `AgentChatTranscriptWindow`'s pages.
    var drawnCount: Int {
        switch entry {
        case .user, .compaction: return 1
        case .agent(_, let blocks): return max(1, blocks.count)
        }
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.revision == rhs.revision && lhs.id == rhs.id
    }
}

/// The transcript's grouping, kept between body evaluations: it regroups only when the items
/// changed. Typing, focus and other evaluations that hand back the same items array cost one
/// comparison, O(1) while the array is the same buffer (Array `==` checks identity first).
///
/// The key is the items themselves, not a structural key such as count and last id: the entries
/// carry item values, so streamed text must reach them, and status changes (a running tool
/// finishing joins its activity group) regroup without changing the count.
///
/// Each regroup keeps the revision of every entry whose content is unchanged and gives changed or
/// new entries a fresh one.
/// Memoized snapshot-derived transcript metadata, computed once per `items` change so view bodies
/// do not repeatedly scan all 400 items for `firstUserItemId`, `showsLiveActivity`, or `plan`.
nonisolated struct AgentChatTranscriptDerived: Equatable, Sendable {
    let firstUserItemId: String?
    let showsLiveActivity: Bool
}

nonisolated final class AgentChatTranscriptCache {
    /// How many times the items were grouped; read by tests and the signposts.
    private(set) var builds = 0
    private var items: [ConversationItem]?
    private var projectRoot: String?
    private var rows: [AgentChatTranscriptRow] = []
    private var cachedDerived: AgentChatTranscriptDerived = .init(firstUserItemId: nil, showsLiveActivity: false)
    private var lastRevision = 0

    init() {}

    func entries(for items: [ConversationItem], projectRoot: String? = nil) -> [AgentChatEntry] {
        rows(for: items, projectRoot: projectRoot).map(\.entry)
    }

    func derived(for items: [ConversationItem], projectRoot: String? = nil) -> AgentChatTranscriptDerived {
        _ = rows(for: items, projectRoot: projectRoot)
        return cachedDerived
    }

    /// Review findings show paths relative to the project root, so a new root regroups too.
    func rows(for items: [ConversationItem], projectRoot: String? = nil) -> [AgentChatTranscriptRow] {
        if let cached = self.items, cached == items, self.projectRoot == projectRoot { return rows }
        builds += 1
        self.items = items
        self.projectRoot = projectRoot
        let previous = Dictionary(rows.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        rows = AgentChatTranscriptBuilder.entries(items, projectRoot: projectRoot).map { entry in
            if let old = previous[entry.id], old.entry == entry { return old }
            lastRevision += 1
            return AgentChatTranscriptRow(entry: entry, revision: lastRevision)
        }
        let firstUser = items.first {
            if case .userMessage = $0.body { return $0.parentItemId == nil }
            return false
        }?.id
        cachedDerived = AgentChatTranscriptDerived(
            firstUserItemId: firstUser,
            showsLiveActivity: AgentChatTranscriptBuilder.showsLiveActivity(items))
        return rows
    }
}

/// One derived value kept between body evaluations, recomputed only when its input changes.
/// Hold it in `@State`: it is not observed, so filling it during `body` does not invalidate.
nonisolated final class AgentChatMemo<Key: Equatable, Value> {
    private var cached: (key: Key, value: Value)?

    init() {}

    func value(for key: Key, _ compute: (Key) -> Value) -> Value {
        if let cached, cached.key == key { return cached.value }
        let value = compute(key)
        cached = (key, value)
        return value
    }
}

// MARK: - Subagents

nonisolated enum AgentChatSubagent {
    static func endedAtMs(_ item: ConversationItem, turn: ConversationTurn?) -> Int64? {
        if let end = item.endedAtMs { return end }
        guard let turn, item.turnId == turn.id else { return nil }
        return turn.endedAtMs
    }

    /// "Explore agent, map the chat UI", or the title alone when the agent type is unknown.
    static func title(_ item: ConversationItem, agentNames: [String: String] = [:]) -> String {
        guard case .subagent(let title, let agent) = item.body else { return "" }
        let namedTitle = agentNames[title].flatMap { $0.isEmpty ? nil : $0 }
        guard let agent = agent?.trimmingCharacters(in: .whitespacesAndNewlines), !agent.isEmpty else {
            return namedTitle ?? title
        }
        let type = agent.prefix(1).uppercased() + agent.dropFirst()
        let label = if agent.hasPrefix("ag-") {
            agentNames[agent].flatMap { $0.isEmpty ? nil : $0 } ?? agent
        } else {
            type.lowercased().hasSuffix("agent") ? type : type + " agent"
        }
        guard !title.isEmpty else { return label }
        let prefix = title.prefix(2)
        let sentence = prefix.count == 2 && prefix.allSatisfy(\.isUppercase)
            ? title : title.prefix(1).lowercased() + title.dropFirst()
        return "\(label), \(namedTitle ?? sentence)"
    }

    static func duration(_ item: ConversationItem, turn: ConversationTurn?, nowMs: Int64) -> String? {
        elapsedMs(item, turn: turn, nowMs: nowMs).map { AgentChatDuration.short(ms: $0) }
    }

    /// How long it ran: the agent's own duration once it finished, else from its times.
    static func elapsedMs(_ item: ConversationItem, turn: ConversationTurn?, nowMs: Int64) -> Int64? {
        if item.status != .running, let durationMs = item.durationMs { return durationMs }
        guard let end = endedAtMs(item, turn: turn) ?? (item.status == .running ? nowMs : nil),
            let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: end, nowMs: nowMs)
        else { return nil }
        return ms
    }

    /// The live sub-line of a running subagent: "12.4k tokens · 8 tool uses · Read".
    static func progressLine(_ item: ConversationItem) -> String? {
        guard item.status == .running, let progress = item.subagentProgress else { return nil }
        var parts: [String] = []
        if let tokens = progress.tokens, tokens > 0 { parts.append("\(AgentChatFormat.tokens(Int(tokens))) tokens") }
        if let uses = progress.toolUses, uses > 0 { parts.append("\(uses) tool \(uses == 1 ? "use" : "uses")") }
        if let tool = progress.lastTool?.trimmingCharacters(in: .whitespacesAndNewlines), !tool.isEmpty { parts.append(tool) }
        return parts.isEmpty ? nil : parts.joined(separator: " · ")
    }

    /// "{name}, {task}, running" while it works; "{name}, {task} finished, 2 minutes 14 seconds".
    static func accessibilityLabel(
        _ item: ConversationItem, turn: ConversationTurn?, nowMs: Int64, agentNames: [String: String] = [:]
    ) -> String {
        let name = title(item, agentNames: agentNames)
        let end = endedAtMs(item, turn: turn)
        if item.status == .running && end == nil { return name + ", running" }
        guard let ms = elapsedMs(item, turn: turn, nowMs: nowMs) else { return name + " finished" }
        return name + " finished, " + AgentChatDuration.spoken(ms: ms)
    }
}

// MARK: - Hooks, denials, diagnostics, turn changes, web results, images, thoughts

/// A hook the agent ran: "Hook PreToolUse:Bash · exit 0", folded to its output. A hook that
/// blocked or failed warns (amber) and shows its output open.
nonisolated struct AgentChatHookLine: Equatable, Sendable {
    let title: String
    let output: String
    let warns: Bool
    let running: Bool

    init?(_ item: ConversationItem) {
        guard case .hook(let event, let name, let output, let exitCode, let outcome) = item.body else { return nil }
        let hookName = AgentChatActivity.firstLine(name)
        var title = "Hook " + (hookName.isEmpty || hookName.hasPrefix(event)
            ? (hookName.isEmpty ? event : hookName) : "\(event) · \(hookName)")
        running = item.status == .running
        if !running {
            if let exitCode { title += " · exit \(exitCode)" } else if outcome == "error" { title += " · failed" }
        }
        self.title = title
        self.output = output.trimmingCharacters(in: .newlines)
        warns = !running && ((exitCode.map { $0 != 0 } ?? false) || outcome == "error")
    }
}

/// A tool call the agent's rules refused: "Denied Bash · touch target/.daemon.lock", opening
/// to the rule (or that you denied it), as the agent said.
nonisolated struct AgentChatDenialLine: Equatable, Sendable {
    let title: String
    let reason: String?

    init?(_ item: ConversationItem) {
        guard case .permissionDenied(let tool, let reason, let inputSummary) = item.body else { return nil }
        let target = AgentChatActivity.firstLine(inputSummary ?? "")
        title = "Denied \(tool)" + (target.isEmpty ? "" : " · " + target)
        let trimmed = reason?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.reason = trimmed?.isEmpty == false ? trimmed : nil
    }
}

/// What the language servers said after an edit: a red "2 errors" badge (errors only), and every
/// error and warning listed under the diff when it is opened.
nonisolated struct AgentChatDiagnostics: Equatable, Sendable {
    nonisolated struct Row: Equatable, Sendable {
        /// "12:4", or the line alone.
        let location: String
        let message: String
        let source: String?
        let isError: Bool
    }

    let rows: [Row]
    let errorCount: Int
    private let fileName: String

    init(_ change: ConversationFileChange) {
        let shown = change.diagnostics.filter { $0.severity == "error" || $0.severity == "warning" }
        let ordered = shown.filter { $0.severity == "error" } + shown.filter { $0.severity == "warning" }
        rows = ordered.map { diagnostic in
            let location = [diagnostic.line, diagnostic.column].compactMap { $0 }.map(String.init).joined(separator: ":")
            return Row(
                location: location, message: diagnostic.message, source: diagnostic.source,
                isError: diagnostic.severity == "error")
        }
        errorCount = shown.filter { $0.severity == "error" }.count
        fileName = AgentChatDiff.fileName(change.path)
    }

    private var errors: String { errorCount == 1 ? "1 error" : "\(errorCount) errors" }

    /// "2 errors"; nil without errors (round 2 decision 13).
    var badge: String? { errorCount > 0 ? errors : nil }
    var badgeAccessibilityLabel: String { "\(errors) after this edit. Show" }
    var listTitle: String { "\(errors) in \(fileName)" }
}

/// "Changes in this turn · 3 files +42 −9", opening to one diff per file (Codex `turn/diff`).
nonisolated enum AgentChatTurnDiff {
    static func parts(_ changes: [ConversationFileChange]) -> [AgentChatActivityLabel] {
        var added = 0, removed = 0
        for change in changes {
            let counts = AgentChatDiff.counts(of: change)
            added += counts.added
            removed += counts.removed
        }
        let files = Set(changes.map(\.path)).count
        return [.plain("Changes in this turn · \(files) \(files == 1 ? "file" : "files")")]
            + AgentChatActivity.lineCounts(added: added, removed: removed)
    }

    /// What the row opens to: one diff per file, in the agent's order, each with its own
    /// disclosure. A file named twice shows once, its diffs joined.
    static func files(itemId: String, _ changes: [ConversationFileChange]) -> [(id: String, change: ConversationFileChange)] {
        var order: [String] = []
        var byPath: [String: ConversationFileChange] = [:]
        for change in changes {
            if let earlier = byPath[change.path] {
                byPath[change.path] = ConversationFileChange(
                    path: change.path, kind: earlier.kind, diff: earlier.diff + "\n" + change.diff,
                    hunks: earlier.hunks + change.hunks, diagnostics: change.diagnostics)
            } else {
                order.append(change.path)
                byPath[change.path] = change
            }
        }
        return order.compactMap { path in
            byPath[path].map { (AgentChatDiff.disclosureID(itemID: itemId, path: path), $0) }
        }
    }
}

/// A web search's results: a link per page, titled, with its domain.
nonisolated struct AgentChatWebResultRow: Equatable, Sendable {
    let title: String
    let domain: String
    let url: URL

    static func rows(_ results: [ConversationWebResult]) -> [AgentChatWebResultRow] {
        results.compactMap { result in
            guard let url = URL(string: result.url), url.scheme == "https" || url.scheme == "http",
                let host = url.host, !host.isEmpty
            else { return nil }
            let domain = host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
            let title = result.title.trimmingCharacters(in: .whitespacesAndNewlines)
            return AgentChatWebResultRow(title: title.isEmpty ? domain : title, domain: domain, url: url)
        }
    }
}

/// An image the agent generated: a card that enlarges, captioned by the prompt the image model
/// used.
nonisolated struct AgentChatGeneratedImage: Equatable, Sendable {
    static let dialogTitle = "Generated image"
    static let closeLabel = "Close image"

    let itemId: String
    /// The revised prompt, else the prompt; nil when neither was given.
    let caption: String?

    init?(_ item: ConversationItem) {
        guard case .generatedImage(_, let prompt, let revisedPrompt) = item.body else { return nil }
        itemId = item.id
        caption = [revisedPrompt, prompt].compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .first { !$0.isEmpty }
    }

    var accessibilityLabel: String {
        caption.map { "Generated image: \($0). Enlarge" } ?? "Generated image. Enlarge"
    }

    /// The picture: the daemon's stored copy of the item's attachment 0, which the hosts read
    /// with `conversation_attachment_read`; nil when it cannot be read or is not an image.
    @MainActor func picture(_ fetch: (String, Int) async -> Data?) async -> CGImage? {
        guard let data = await fetch(itemId, 0), let source = CGImageSourceCreateWithData(data as CFData, nil) else {
            return nil
        }
        return CGImageSourceCreateImageAtIndex(source, 0, nil)
    }
}

/// What a Thought line opens to: the agent's summary as paragraphs (Codex reasoning summaries),
/// or the raw reasoning text.
nonisolated enum AgentChatThought {
    nonisolated enum Detail: Equatable, Sendable {
        case summary([String])
        case raw(String)
    }

    static func detail(_ item: ConversationItem) -> Detail? {
        guard case .reasoning(let text) = item.body else { return nil }
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        guard item.reasoningSummary else { return .raw(trimmed) }
        let paragraphs = trimmed.components(separatedBy: "\n\n")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
        return .summary(paragraphs)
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

    static func disclosureID(itemID: String, path: String) -> String {
        "file:\(itemID.utf8.count):\(itemID)\(path)"
    }

    static func fileName(_ path: String) -> String {
        path.split(whereSeparator: { $0 == "/" || $0 == "\\" }).last.map(String.init) ?? path
    }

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

    /// Added and removed line counts straight from `change` without allocating `[AgentChatDiffLine]`.
    static func counts(of change: ConversationFileChange) -> (added: Int, removed: Int) {
        var added = 0
        var removed = 0
        if !change.hunks.isEmpty {
            for hunk in change.hunks {
                for line in hunk.lines {
                    switch line.first {
                    case "+": added += 1
                    case "-": removed += 1
                    default: break
                    }
                }
            }
            return (added, removed)
        }
        let rawLines = change.diff.split(separator: "\n", omittingEmptySubsequences: false)
        var start = 0
        var end = rawLines.count
        while end > start && rawLines[end - 1].isEmpty { end -= 1 }
        if end - start >= 3,
            rawLines[start].hasPrefix("--- "),
            rawLines[start + 1].hasPrefix("+++ "),
            rawLines[start + 2].hasPrefix("@@")
        {
            start += 2
        }
        for i in start..<end {
            let line = rawLines[i]
            if line.hasPrefix("\\ No newline at end of file") || line.hasPrefix("@@") { continue }
            if line.first == "+" { added += 1 }
            else if line.first == "-" { removed += 1 }
        }
        return (added, removed)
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
    /// The failed turn's own error (an OpenCode provider error, say) with Retry, when no error
    /// notice in the turn already says it.
    case turnError(String)
    /// "Message failed" with Retry once an auth failure has been resolved.
    case retryAfterSignIn
    /// "Codex isn’t signed in" with Sign in.
    case signIn

    /// The banner for this state, or nil (REQ-CHATUI-018 to 022). Sign-in wins over a usage
    /// limit, which wins over a lost connection. A completed turn proves the agent is signed in
    /// and clears every banner but a limit the agent still reports.
    static func derive(
        turn: ConversationTurn?, rateLimit: ConversationRateLimit?, signedIn: Bool? = nil, nowMs: Int64,
        items: [ConversationItem] = []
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
        if failed && authFailure { return .retryAfterSignIn }
        if failed, let turn {
            let message = turn.error?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            let noticed = items.contains {
                guard $0.turnId == turn.id, case .notice(let level, _) = $0.body else { return false }
                return level == "error"
            }
            return message.isEmpty || noticed ? .lostConnection : .turnError(message)
        }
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

// MARK: - Bundled Pi

/// Presentation of the native v1 bridge's rows. The bridge owns session and run identity.
/// Its rows carry text and a tool state, with no timestamps or transcript attachment bodies.
nonisolated enum PiChatPresentation {
    static func message(id: String, role: String, text: String, error: String?) -> [ConversationItem] {
        var items: [ConversationItem] = []
        let itemID = "message:" + id
        if role == "notice" {
            items.append(notice(id: itemID, text: text))
        } else if role == "user" || !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
            items.append(ConversationItem(
                id: itemID, turnId: nil, status: .completed,
                body: role == "user" ? .userMessage(text: text) : .assistantMessage(text: text)))
        }
        if let error {
            items.append(ConversationItem(
                id: "error:" + id, turnId: nil, status: .failed, body: .notice(level: "error", text: error)))
        }
        return items
    }

    static func tool(id: String, name: String, state: String, text: String) -> ConversationItem {
        let category: String
        switch name {
        case "read": category = "read"
        case "find", "grep", "ls": category = "search"
        case "bash": category = "execute"
        case "edit", "write": category = "edit"
        default: category = "other"
        }
        let status = ConversationItemStatus(rawValue: state) ?? .completed
        return ConversationItem(
            id: "tool:" + id, turnId: nil, status: status,
            body: .tool(name: name, category: category, title: category == "edit" ? "" : name, input: "", output: text))
    }

    static func notice(id: String, text: String) -> ConversationItem {
        ConversationItem(id: id, turnId: nil, status: .completed, body: .notice(level: "info", text: text))
    }
}

// MARK: - Rewind and undo (CLI parity, round 1)

/// The ↺ menu on a user message: "Rewind to before this message" with the agent's options
/// (`session.rewind_options`) that can rewind to this message (`item.rewind`).
nonisolated struct AgentChatRewindMenu: Equatable, Sendable {
    nonisolated struct Option: Equatable, Sendable, Identifiable {
        let id: String
        let label: String
        /// The agent's one-line description, or why the option waits for the turn.
        let description: String
        let isDisabled: Bool
        let restoresFiles: Bool
        let rewindsConversation: Bool
        /// An undo the agent can redo (OpenCode): the "Undid N messages · Redo" row brings the
        /// messages back, so the text is not put in the composer.
        var undoes = false
    }

    static let title = "Rewind to before this message"
    static let buttonLabel = "Rewind options for this message"

    let itemId: String
    let options: [Option]

    /// Nil when the agent cannot rewind to this message. Every option waits while a turn runs.
    init?(item: ConversationItem, snapshot: ConversationSnapshot?, agentName: String) {
        guard let snapshot, snapshot.capabilities.rewind, case .userMessage = item.body, !item.rewind.isEmpty
        else { return nil }
        let offered = Set(item.rewind)
        let waits = snapshot.isRunning
        let canRedo = snapshot.capabilities.redo
        let options = snapshot.session.rewindOptions.filter { offered.contains($0.id) }.map { option in
            Option(
                id: option.id, label: option.label,
                description: waits ? "Available when \(agentName) finishes the turn." : option.description,
                isDisabled: waits, restoresFiles: option.restoresFiles,
                rewindsConversation: option.rewindsConversation,
                undoes: canRedo && option.rewindsConversation)
        }
        guard !options.isEmpty else { return nil }
        itemId = item.id
        self.options = options
    }

    /// A rewind that forgets the message puts its text back in the composer; an undo, which can
    /// be redone, does not.
    static func restoresDraft(_ option: Option) -> Bool { option.rewindsConversation && !option.undoes }

    /// What a finished rewind announces.
    static func announcement(_ option: Option, undo: AgentChatUndo?) -> String {
        if let undo { return undo.label }
        if restoresDraft(option) {
            return option.restoresFiles
                ? "Restored files and rewound the conversation. Message is back in the composer"
                : "Conversation rewound. Message is back in the composer"
        }
        if option.restoresFiles && !option.rewindsConversation { return "Restored files to before this message" }
        return "Rewound to before this message"
    }
}

/// "Undid N messages · Redo" after an undo the agent can redo (`capabilities.redo`). Redo
/// stays until the next turn starts.
nonisolated struct AgentChatUndo: Equatable, Sendable {
    /// The user and agent messages the undo took out.
    let count: Int
    /// The turn current at the undo; a different one means a new prompt ended redo.
    let turnId: String?

    /// The row to show after undoing to `itemId` with `option`; nil when the agent cannot redo.
    static func after(
        undoing itemId: String, with option: AgentChatRewindMenu.Option, snapshot: ConversationSnapshot
    ) -> AgentChatUndo? {
        guard snapshot.capabilities.redo, option.rewindsConversation,
            let start = snapshot.items.firstIndex(where: { $0.id == itemId })
        else { return nil }
        let count = snapshot.items[start...].filter { item in
            guard item.parentItemId == nil else { return false }
            switch item.body {
            case .userMessage, .assistantMessage: return true
            default: return false
            }
        }.count
        return AgentChatUndo(count: count, turnId: snapshot.turn?.id)
    }

    /// Still redoable: the agent can redo and no new turn has started.
    func isCurrent(in snapshot: ConversationSnapshot?) -> Bool {
        guard let snapshot, snapshot.capabilities.redo else { return false }
        return snapshot.turn?.id == turnId
    }

    var label: String { count == 1 ? "Undid 1 message" : "Undid \(count) messages" }

    static let redoneAnnouncement = "Redone. Messages and file changes restored"
}

// MARK: - Plan card

/// The Codex plan card (REQ-CHATUI-027): Implement plan / Keep planning while it is the newest
/// plan and nothing was sent after it; without buttons while a turn runs or the agent cannot
/// implement it; a "Plan" line that opens in place once implemented or replaced (decision 14).
nonisolated enum AgentChatPlanCard {
    nonisolated enum State: Equatable, Sendable { case open, plain, collapsed }

    static let title = "Plan"
    static let implementLabel = "Implement plan"
    static let keepPlanningLabel = "Keep planning"

    static func state(items: [ConversationItem], plan: ConversationItem, canImplement: Bool, running: Bool) -> State {
        if let at = items.firstIndex(where: { $0.id == plan.id }) {
            let superseded = items[(at + 1)...].contains { item in
                switch item.body {
                case .userMessage, .planProposal: return item.parentItemId == nil
                default: return false
                }
            }
            if superseded { return .collapsed }
        }
        return canImplement && !running ? .open : .plain
    }
}

/// A message's actions (Copy, and a user message's rewind options): the long-press menu on iPhone.
nonisolated enum AgentChatMessageActionsCopy {
    static let title = "Message actions"

    /// VoiceOver on iPhone: "Your message: Fix the parser. Actions available".
    static func userBubbleLabel(_ text: String) -> String { "Your message: \(text). Actions available" }
}

/// A message's context menu (long-press on iPhone and iPad, right-click on the Mac): Copy (under
/// "Message actions" on iPhone and iPad), then a user message's rewind options under "Rewind to
/// before this message", then Fork from here.
nonisolated struct AgentChatMessageMenu: Equatable, Sendable {
    nonisolated enum Item: Equatable, Sendable {
        case copy
        case rewind(AgentChatRewindMenu.Option)
        case fork(AgentChatForkFromHere)

        var label: String {
            switch self {
            case .copy: return "Copy"
            case .rewind(let option): return option.label
            case .fork: return AgentChatForkFromHere.label
            }
        }
    }

    nonisolated struct Section: Equatable, Sendable {
        let title: String?
        let items: [Item]
    }

    let sections: [Section]

    init(touch: Bool, rewind: AgentChatRewindMenu?, fork: AgentChatForkFromHere?) {
        var sections = [Section(title: touch ? AgentChatMessageActionsCopy.title : nil, items: [.copy])]
        if let rewind { sections.append(Section(title: AgentChatRewindMenu.title, items: rewind.options.map(Item.rewind))) }
        if let fork { sections.append(Section(title: nil, items: [.fork(fork)])) }
        self.sections = sections
    }
}

/// Fork from here (SES-B): a new chat holding the conversation before this user message, with the
/// message waiting in its message box. Claude and Codex fork at a message; ACP forks whole
/// sessions only, so it is not offered there. Not offered on the first message unless earlier
/// history was left out of the snapshot.
nonisolated struct AgentChatForkFromHere: Equatable, Sendable {
    static let label = "Fork from here"
    static let tooltip = "Fork a new chat from this message"
    static let announcement = "Forked into a new tab. The message is in its message box"
    static let drivers: Set<String> = ["claude", "codex"]

    let itemId: String
    /// The message, handed to the new chat's message box.
    let text: String

    init?(item: ConversationItem, items: [ConversationItem], snapshot: ConversationSnapshot?) {
        let firstId = items.first {
            if case .userMessage = $0.body { return $0.parentItemId == nil }
            return false
        }?.id
        self.init(item: item, firstUserItemId: firstId, snapshot: snapshot)
    }

    /// O(1) overload using the transcript cache's memoized `firstUserItemId`.
    init?(item: ConversationItem, firstUserItemId: String?, snapshot: ConversationSnapshot?) {
        guard let snapshot, snapshot.capabilities.fork, Self.drivers.contains(snapshot.thread.driver),
            case .userMessage(let text) = item.body
        else { return nil }
        guard firstUserItemId != item.id || snapshot.omittedItems > 0 else { return nil }
        itemId = item.id
        self.text = text
    }

    var action: ConversationAction { .fork(atItemId: itemId) }
}

/// A message handed to a chat that is about to open (Fork from here). The new chat puts it in its
/// message box when that is empty.
@MainActor
enum AgentChatDraftHandoff {
    private static var pending: [String: String] = [:]

    static func hand(_ text: String, to agentId: String) {
        pending[agentId] = text
    }

    /// The draft the chat should show: the handed message when its box is empty; nil leaves it.
    /// The message is taken either way, so it arrives once.
    static func receive(agentId: String?, draft: String) -> String? {
        guard let agentId, let text = pending.removeValue(forKey: agentId) else { return nil }
        return draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? text : nil
    }
}
