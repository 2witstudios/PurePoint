import Foundation

// Codex's Review… (docs/design/mockups/cli-parity/cp04, round 2): the target picker and the
// review's result as pure values. The host supplies what the picker lists (`AgentChatReviewSource`).

/// What the Review… picker can offer, from the agent's checkout.
nonisolated struct AgentChatReviewSource: Equatable, Sendable {
    struct Commit: Equatable, Sendable, Identifiable {
        let sha: String
        let title: String
        /// "2 hours ago", when the host knows.
        let age: String?
        var id: String { sha }
        var shortSha: String { String(sha.prefix(7)) }
    }

    struct Changes: Equatable, Sendable {
        let files: Int
        let added: Int
        let removed: Int
    }

    /// The worktree's recorded base branch.
    var recordedBase: String?
    /// Branches to compare against.
    var branches: [String] = []
    /// This branch's commits, newest first.
    var commits: [Commit] = []
    /// The uncommitted changes, when counted.
    var uncommitted: Changes?

    static let empty = AgentChatReviewSource()
}

/// The daemon's `conversation_review_sources` reply (protocol 20), for hosts without git in the
/// agent's folder (the iPhone, through the bridge).
nonisolated struct AgentChatReviewSourcesReply: Decodable, Sendable {
    struct Sources: Decodable, Sendable {
        struct Uncommitted: Decodable, Sendable {
            let files: Int
            let added: Int
            let removed: Int
        }

        struct Commit: Decodable, Sendable {
            let sha: String
            let title: String
            var atMs: Int64?
            private enum CodingKeys: String, CodingKey {
                case sha, title
                case atMs = "at_ms"
            }
        }

        let uncommitted: Uncommitted
        var baseBranch: String?
        var branches: [String] = []
        var commits: [Commit] = []

        private enum CodingKeys: String, CodingKey {
            case uncommitted, branches, commits
            case baseBranch = "base_branch"
        }
    }

    let sources: Sources

    /// What the picker lists; each commit's age from its time.
    func source(nowMs: Int64, locale: Locale = .current, timeZone: TimeZone = .current) -> AgentChatReviewSource {
        AgentChatReviewSource(
            recordedBase: sources.baseBranch, branches: sources.branches,
            commits: sources.commits.map {
                .init(sha: $0.sha, title: $0.title, age: AgentChatFormat.age(ms: $0.atMs, nowMs: nowMs, locale: locale, timeZone: timeZone))
            },
            uncommitted: .init(files: sources.uncommitted.files, added: sources.uncommitted.added, removed: sources.uncommitted.removed))
    }
}

/// The Review… dialog's state: one of four targets.
nonisolated struct AgentChatReviewPicker: Equatable, Sendable {
    enum Kind: String, CaseIterable, Identifiable, Sendable {
        case uncommitted, baseBranch, commit, custom
        var id: String { rawValue }
        var title: String {
            switch self {
            case .uncommitted: return "Uncommitted changes"
            case .baseBranch: return "Against base branch"
            case .commit: return "A commit"
            case .custom: return "Custom instructions"
            }
        }
    }

    static let title = "Review"
    static let groupLabel = "Review target"
    static let branchLabel = "Base branch"
    static let searchLabel = "Search commits"
    static let commitsLabel = "Recent commits"
    static let noCommits = "No matching commits"
    static let instructionsLabel = "Review instructions"
    static let cancelLabel = "Cancel"
    static let startLabel = "Start review"

    let source: AgentChatReviewSource
    var kind: Kind
    var branch: String
    var commitSearch = ""
    /// The chosen commit; the first match when it no longer matches the search.
    var selectedCommit: String?
    var instructions = ""

    init(source: AgentChatReviewSource) {
        self.source = source
        let firstBranch = source.recordedBase ?? source.branches.first
        branch = firstBranch ?? ""
        kind = firstBranch == nil ? .uncommitted : .baseBranch
        selectedCommit = source.commits.first?.sha
    }

    /// Targets with something to point at: base branch needs a branch, commit needs commits.
    var kinds: [Kind] {
        Kind.allCases.filter { kind in
            switch kind {
            case .baseBranch: return !branchOptions.isEmpty
            case .commit: return !source.commits.isEmpty
            case .uncommitted, .custom: return true
            }
        }
    }

    /// The recorded base first, then the other branches.
    var branchOptions: [String] {
        var seen = Set<String>()
        return ([source.recordedBase].compactMap { $0 } + source.branches).filter { seen.insert($0).inserted }
    }

    func branchLabel(_ branch: String) -> String {
        branch == source.recordedBase ? "\(branch) (recorded base)" : branch
    }

    /// "3 files · +12 −4".
    var uncommittedDetail: String? {
        guard let changes = source.uncommitted else { return nil }
        let files = changes.files == 1 ? "1 file" : "\(changes.files) files"
        return "\(files) · +\(changes.added) −\(changes.removed)"
    }

    /// Commits whose title contains the search, or whose sha starts with it.
    var matchingCommits: [AgentChatReviewSource.Commit] {
        let query = commitSearch.trimmingCharacters(in: .whitespaces).lowercased()
        guard !query.isEmpty else { return source.commits }
        return source.commits.filter { $0.title.lowercased().contains(query) || $0.sha.lowercased().hasPrefix(query) }
    }

    /// The selected commit among the matches, else the first match.
    var chosenCommit: AgentChatReviewSource.Commit? {
        let matches = matchingCommits
        return matches.first { $0.sha == selectedCommit } ?? matches.first
    }

    /// What Start review sends; nil while the target is incomplete.
    var target: ConversationReviewTarget? {
        switch kind {
        case .uncommitted:
            return .uncommitted
        case .baseBranch:
            return branch.isEmpty ? nil : .baseBranch(branch)
        case .commit:
            return chosenCommit.map { .commit(sha: $0.sha, title: $0.title) }
        case .custom:
            let text = instructions.trimmingCharacters(in: .whitespacesAndNewlines)
            return text.isEmpty ? nil : .custom(instructions: text)
        }
    }

    /// Codex refuses a review during a task.
    func canStart(running: Bool) -> Bool { !running && target != nil }

    static func waitReason(running: Bool) -> String? { running ? "After this turn" : nil }
}

/// One finding of a Codex review: `- [P1] title — path:a-b` and its indented body.
nonisolated struct AgentChatReviewFinding: Equatable, Sendable, Identifiable {
    let priority: Int
    let title: String
    let path: String
    let startLine: Int
    let endLine: Int
    let body: String
    /// `path` relative to the project root.
    let shownPath: String

    var id: String { "\(path):\(startLine):\(title)" }

    /// "P1".
    var badge: String { "P\(priority)" }

    /// "src/app.py:2", "src/util.py:10-14".
    var location: String {
        endLine > startLine ? "\(shownPath):\(startLine)-\(endLine)" : "\(shownPath):\(startLine)"
    }

    /// "P1, add() subtracts, app.py line 2".
    var accessibilityLabel: String {
        let file = (path as NSString).lastPathComponent
        let lines = endLine > startLine ? "lines \(startLine) to \(endLine)" : "line \(startLine)"
        return "\(badge), \(title), \(file) \(lines)"
    }
}

/// A Codex review's result, parsed from its text.
nonisolated struct AgentChatReviewResult: Equatable, Sendable {
    /// The overall explanation, before the findings.
    let explanation: String
    let findings: [AgentChatReviewFinding]

    static let title = "Review"
    static let disclosureLabel = "Parsed from Codex’s result"

    /// "2 findings".
    var countLabel: String { findings.count == 1 ? "1 finding" : "\(findings.count) findings" }
    var announcement: String { "Review finished, \(countLabel)" }

    /// The structured result, or nil when no finding parses (the text shows as it is).
    static func parse(_ text: String, projectRoot: String?) -> AgentChatReviewResult? {
        var explanation: [String] = []
        var findings: [AgentChatReviewFinding] = []
        var current: (head: Head, body: [String])?

        func close() {
            guard let (head, body) = current else { return }
            var shown = head.path
            if let root = projectRoot.map({ $0.hasSuffix("/") ? $0 : $0 + "/" }), shown.hasPrefix(root) {
                shown = String(shown.dropFirst(root.count))
            }
            findings.append(AgentChatReviewFinding(
                priority: head.priority, title: head.title, path: head.path, startLine: head.start,
                endLine: head.end, body: body.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines),
                shownPath: shown))
            current = nil
        }

        for line in text.components(separatedBy: "\n") {
            if let head = Head(line) {
                close()
                current = (head, [])
            } else if current != nil {
                if line.hasPrefix(" ") || line.hasPrefix("\t") {
                    current?.body.append(line.trimmingCharacters(in: .whitespaces))
                } else if !line.trimmingCharacters(in: .whitespaces).isEmpty {
                    close()
                }
            } else if findings.isEmpty {
                explanation.append(line)
            }
        }
        close()
        guard !findings.isEmpty else { return nil }
        let headers: Set<String> = ["review comment:", "review comments:", "full review comments:"]
        while let last = explanation.last,
              last.trimmingCharacters(in: .whitespaces).isEmpty || headers.contains(last.trimmingCharacters(in: .whitespaces).lowercased())
        {
            explanation.removeLast()
        }
        return AgentChatReviewResult(
            explanation: explanation.joined(separator: "\n").trimmingCharacters(in: .whitespacesAndNewlines),
            findings: findings)
    }

    /// `- [P1] add() subtracts — /work/src/app.py:2-2`.
    private struct Head {
        let priority: Int
        let title: String
        let path: String
        let start: Int
        let end: Int

        init?(_ line: String) {
            let trimmed = line.trimmingCharacters(in: .whitespaces)
            guard trimmed.hasPrefix("- [P"), let close = trimmed.firstIndex(of: "]") else { return nil }
            let digits = trimmed[trimmed.index(trimmed.startIndex, offsetBy: 4)..<close]
            guard let priority = Int(digits) else { return nil }
            let rest = trimmed[trimmed.index(after: close)...]
            guard let dash = rest.range(of: " — ", options: .backwards) else { return nil }
            let title = rest[..<dash.lowerBound].trimmingCharacters(in: .whitespaces)
            let place = rest[dash.upperBound...]
            guard !title.isEmpty, let colon = place.lastIndex(of: ":") else { return nil }
            let path = String(place[..<colon])
            let range = place[place.index(after: colon)...].split(separator: "-", maxSplits: 1)
            guard !path.isEmpty, let start = range.first.flatMap({ Int($0) }) else { return nil }
            let end = range.count > 1 ? Int(range[1]) ?? start : start
            self.priority = priority
            self.title = title
            self.path = path
            self.start = start
            self.end = max(start, end)
        }
    }

    /// A review request: a user message carrying its target (the driver sets it for `/review` and
    /// the review action).
    static func isReviewRequest(_ item: ConversationItem) -> Bool {
        guard case .userMessage = item.body else { return false }
        return item.review != nil
    }

    /// Whether the running turn is a review: its message is a review request.
    static func isReviewing(items: [ConversationItem], turn: ConversationTurn?) -> Bool {
        guard turn?.status == "running" else { return false }
        for item in items.reversed() {
            if case .userMessage = item.body { return isReviewRequest(item) }
        }
        return false
    }

    /// The review request's ID while its turn runs; its line shows only then.
    static func runningReviewId(items: [ConversationItem], turn: ConversationTurn?) -> String? {
        guard isReviewing(items: items, turn: turn) else { return nil }
        return items.last { if case .userMessage = $0.body { return true } else { return false } }?.id
    }

    /// "Reviewing uncommitted changes", "Reviewing changes against 'main'", "Reviewing commit
    /// fb71e83: Change add", "Reviewing with your instructions" (the same words as Windows).
    static func startLine(_ target: ConversationReviewTarget) -> String {
        switch target {
        case .uncommitted: return "Reviewing uncommitted changes"
        case .baseBranch(let branch): return "Reviewing changes against '\(branch)'"
        case .commit(let sha, let title):
            let title = title.flatMap { $0.isEmpty ? nil : $0 }
            return "Reviewing commit \(sha.prefix(7))" + (title.map { ": \($0)" } ?? "")
        case .custom: return "Reviewing with your instructions"
        }
    }

    /// The line for a review request.
    static func startLine(_ item: ConversationItem) -> String {
        item.review.map(startLine) ?? "Reviewing"
    }
}
