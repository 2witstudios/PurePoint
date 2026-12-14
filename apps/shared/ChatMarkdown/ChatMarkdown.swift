import Foundation
import os

/// Chat render instrumentation: `os_signpost` intervals and events on the Points of Interest
/// lane, read in Instruments (macOS chat perf investigation, Fix 6). On in DEBUG builds; in
/// Release (Instruments' Profile action) set the `PU_CHAT_SIGNPOSTS` environment variable or
/// `defaults write <bundle id> PUChatSignposts -bool YES`. Off, each call is one branch.
nonisolated enum ChatPerf {
    static let isEnabled: Bool = {
        #if DEBUG
        return true
        #else
        return ProcessInfo.processInfo.environment["PU_CHAT_SIGNPOSTS"] != nil
            || UserDefaults.standard.bool(forKey: "PUChatSignposts")
        #endif
    }()

    static let signposter: OSSignposter =
        isEnabled ? OSSignposter(subsystem: "dev.purepoint.chat", category: .pointsOfInterest) : .disabled

    /// Every name measured or marked while counting, by how often: what re-evaluates during a
    /// scroll in the perf UI tests (PERF-NAV-7). Off, each call takes one lock.
    private static let counter = ChatPerfCounter()

    static func startCounting() { counter.start() }

    /// The counts since `startCounting`, which stops.
    static func stopCounting() -> [String: Int] { counter.stop().counts }

    /// The counts and accumulated milliseconds per measured signpost since `startCounting`, which stops.
    static func stopMetrics() -> (counts: [String: Int], totalMs: [String: Double]) { counter.stop() }

    /// The counts and milliseconds so far, still counting.
    static func peekMetrics() -> (counts: [String: Int], totalMs: [String: Double]) { counter.peek() }

    /// Runs `work` inside a `name` interval.
    @inline(__always)
    static func measure<T>(_ name: StaticString, _ work: () throws -> T) rethrows -> T {
        guard isEnabled else { return try work() }
        let start = counter.isActive ? ProcessInfo.processInfo.systemUptime : 0
        let state = signposter.beginInterval(name, id: signposter.makeSignpostID())
        defer {
            signposter.endInterval(name, state)
            if start > 0 {
                counter.note(name, milliseconds: (ProcessInfo.processInfo.systemUptime - start) * 1000)
            } else {
                counter.note(name)
            }
        }
        return try work()
    }

    /// Runs `work` inside a `name` interval labelled with a size (items, rows).
    @inline(__always)
    static func measure<T>(_ name: StaticString, count: Int, _ work: () throws -> T) rethrows -> T {
        guard isEnabled else { return try work() }
        let start = counter.isActive ? ProcessInfo.processInfo.systemUptime : 0
        let state = signposter.beginInterval(name, id: signposter.makeSignpostID(), "\(count)")
        defer {
            signposter.endInterval(name, state)
            if start > 0 {
                counter.note(name, milliseconds: (ProcessInfo.processInfo.systemUptime - start) * 1000)
            } else {
                counter.note(name)
            }
        }
        return try work()
    }

    /// Marks one occurrence of `name` (a body evaluation, a keystroke).
    @inline(__always)
    static func event(_ name: StaticString) {
        guard isEnabled else { return }
        counter.note(name)
        signposter.emitEvent(name)
    }
}

nonisolated final class ChatPerfCounter: @unchecked Sendable {
    private let lock = NSLock()
    private var counts: [String: Int]?
    private var totalMs: [String: Double]?

    var isActive: Bool { lock.withLock { counts != nil } }

    func start() {
        lock.withLock {
            counts = [:]
            totalMs = [:]
        }
    }

    func stop() -> (counts: [String: Int], totalMs: [String: Double]) {
        lock.withLock {
            defer {
                counts = nil
                totalMs = nil
            }
            return (counts ?? [:], totalMs ?? [:])
        }
    }

    /// The running totals without stopping the count, for a perf step that did not finish.
    func peek() -> (counts: [String: Int], totalMs: [String: Double]) {
        lock.withLock { (counts ?? [:], totalMs ?? [:]) }
    }

    func note(_ name: StaticString, milliseconds: Double? = nil) {
        lock.withLock {
            guard counts != nil else { return }
            let key = "\(name)"
            counts?[key, default: 0] += 1
            if let milliseconds { totalMs?[key, default: 0] += milliseconds }
        }
    }
}

/// Presentation blocks shared by phone and desktop. Parsing is independent of SwiftUI
/// and tolerates unfinished fences while a reply streams. Raw HTML remains text.
indirect enum ChatMarkdownBlock: Equatable, Sendable {
    case paragraph(String)
    case heading(level: Int, text: String)
    case listItem(depth: Int, marker: String, checked: Bool?, text: String)
    case listContinuation(depth: Int, blocks: [ChatMarkdownBlock])
    case quote([ChatMarkdownBlock])
    case code(language: String, text: String)
    case table(headers: [String], alignments: [ChatTableAlignment], rows: [[String]])
    case rule
    case image(alt: String, url: URL)
}
enum ChatTableAlignment: Sendable { case leading, center, trailing }

/// How blocks are drawn. A run of paragraphs and headings becomes one selectable text, so one
/// drag selects a whole section of a reply (SwiftUI selection stops at the edge of a `Text`).
/// Lists stay separate: a single `Text` ignores paragraph indents, so their wrapped lines
/// would lose the hanging indent. Code, tables, images, quotes and rules keep their own chrome.
enum ChatMarkdownSegment: Equatable, Sendable {
    case prose([ChatMarkdownBlock])
    case standalone(ChatMarkdownBlock)
}

/// External entities a parsed Markdown document depends on (for scoped cache invalidation).
nonisolated struct ChatMarkdownDependencies: Equatable, Sendable {
    let agentIDs: Set<String>
    let linkTargets: Set<String>

    static let empty = ChatMarkdownDependencies(agentIDs: [], linkTargets: [])
}

nonisolated struct ChatMarkdownDocument: Sendable {
    let blocks: [ChatMarkdownBlock]
    let segments: [ChatMarkdownSegment]
    let inlineContent: [String: AttributedString]
    let dependencies: ChatMarkdownDependencies

    init(
        blocks: [ChatMarkdownBlock],
        inlineContent: [String: AttributedString],
        segments: [ChatMarkdownSegment]? = nil,
        dependencies: ChatMarkdownDependencies = .empty
    ) {
        self.blocks = blocks
        self.segments = segments ?? ChatMarkdown.segments(blocks)
        self.inlineContent = inlineContent
        self.dependencies = dependencies
    }
}

/// Foundation inline parsing cannot be interrupted mid-call. One serial worker
/// prevents streamed revisions from starting overlapping full-document parses.
actor ChatMarkdownPreparation {
    nonisolated static let shared = ChatMarkdownPreparation()
    func prepare(_ source: String, agentNames: [String: String] = [:]) -> ChatMarkdownDocument {
        let scoped = ChatAgentNameDisplay.scopedRoster(for: source, from: agentNames)
        let cache = ChatMarkdownDocumentCache.shared
        if let cached = cache.document(for: source, agentNames: scoped) { return cached }
        let document = ChatMarkdown.document(source, agentNames: scoped)
        // A cancelled parse stops part way: keep only whole documents.
        if !Task.isCancelled { cache.store(document, for: source, agentNames: scoped) }
        return document
    }
}

/// Parsed documents by source and referenced agent roster, shared by every Markdown view, so a reply
/// drawn again (a chat switched back to, a page of history revealed, or an unrelated agent spawned)
/// shows its Markdown in the first frame instead of re-parsing. Least recently used documents go
/// first once the sources held pass `costLimit` characters. Safe from any thread.
nonisolated final class ChatMarkdownDocumentCache: @unchecked Sendable {
    static let shared = ChatMarkdownDocumentCache()
    /// About a dozen long chats' worth of replies.
    static let defaultCostLimit = 1_000_000

    private struct Key: Hashable {
        let source: String
        let agentNames: [String: String]
    }

    let costLimit: Int
    private let lock = NSLock()
    private var entries: [Key: (document: ChatMarkdownDocument, used: UInt64)] = [:]
    private var clock: UInt64 = 0
    private var cost = 0

    init(costLimit: Int = ChatMarkdownDocumentCache.defaultCostLimit) {
        self.costLimit = max(1, costLimit)
    }

    var count: Int { lock.withLock { entries.count } }
    /// Characters of source held.
    var heldCost: Int { lock.withLock { cost } }

    func document(for source: String, agentNames: [String: String] = [:]) -> ChatMarkdownDocument? {
        let scoped = ChatAgentNameDisplay.scopedRoster(for: source, from: agentNames)
        let key = Key(source: source, agentNames: scoped)
        let result: ChatMarkdownDocument? = lock.withLock {
            guard let entry = entries[key] else { return nil }
            clock += 1
            entries[key] = (entry.document, clock)
            return entry.document
        }
        ChatPerf.event(result != nil ? "markdown.cacheHit" : "markdown.cacheMiss")
        return result
    }

    func store(_ document: ChatMarkdownDocument, for source: String, agentNames: [String: String] = [:]) {
        let scoped = ChatAgentNameDisplay.scopedRoster(for: source, from: agentNames)
        let key = Key(source: source, agentNames: scoped)
        lock.withLock {
            clock += 1
            if entries.updateValue((document, clock), forKey: key) == nil { cost += Self.cost(key) }
            guard cost > costLimit else { return }
            // Evict down to three quarters, so a full cache does not sort on every store.
            for (old, _) in entries.sorted(by: { $0.value.used < $1.value.used }) where cost > costLimit * 3 / 4 {
                guard old != key else { continue }
                entries[old] = nil
                cost -= Self.cost(old)
            }
        }
    }

    private static func cost(_ key: Key) -> Int { max(1, key.source.utf8.count) }
}

/// The caller supplies only the roster belonging to this conversation.
nonisolated enum ChatAgentNameDisplay {
    // Match executable spans and bare URLs before matching exact agent tokens.
    // A sentence's final period is punctuation, while a file extension is part of its token.
    private static let references = try! NSRegularExpression(pattern: "(?m)" + [
        #"^[ \t]*(?:\$[ \t]+|(?:echo|printf|export|curl|sudo|git|bash|sh|zsh|pwsh|powershell|pu(?:\.exe)?)[ \t]+)[^\r\n]*"#,
        #"(?<![\w-])pu(?:\.exe)?[ \t]+(?:(?:read|send|logs|kill|bench|play|stop|resume|attach|wait)[ \t]+(?:--agent[ \t]+)?|status[ \t]+--agent[ \t]+)[\x22\x27]?ag-[a-z0-9]{8}(?![\w-])"#,
        #"(?<![\w+.-])(?:[a-zA-Z][a-zA-Z0-9+.-]*://|mailto:|www\.)[^\s<>]+"#,
        #"`[^\r\n]*"#,
        #"(?<![\w/@\\-])(ag-[a-z0-9]{8})(?![\w/\\-]|\.[\w])"#,
    ].joined(separator: "|"))

    /// Agent IDs referenced in prose (excluding code spans, shell commands, and URLs).
    static func referencedAgentIDs(in text: String) -> Set<String> {
        guard text.contains("ag-") else { return [] }
        var ids: Set<String> = []
        for match in references.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
            if let range = Range(match.range(at: 1), in: text) {
                ids.insert(String(text[range]))
            }
        }
        return ids
    }

    /// Only the roster entries actually referenced by `source`, so spawning, closing, or renaming
    /// unrelated agents does not invalidate cached Markdown documents or views.
    static func scopedRoster(for source: String, from names: [String: String]) -> [String: String] {
        guard !names.isEmpty, source.contains("ag-") else { return [:] }
        let referenced = referencedAgentIDs(in: source)
        guard !referenced.isEmpty else { return [:] }
        var scoped: [String: String] = [:]
        scoped.reserveCapacity(referenced.count)
        for id in referenced {
            if let name = names[id], !name.isEmpty { scoped[id] = name }
        }
        return scoped
    }

    static func prose(_ text: String, names: [String: String]) -> String {
        guard !names.isEmpty, text.contains("ag-") else { return text }
        var display = ""
        var start = text.startIndex
        var replaced = false
        for match in references.matches(in: text, range: NSRange(text.startIndex..., in: text)) {
            guard let range = Range(match.range(at: 1), in: text),
                  let name = names[String(text[range])], !name.isEmpty else { continue }
            display += text[start..<range.lowerBound] + name
            start = range.upperBound
            replaced = true
        }
        return replaced ? display + text[start...] : text
    }

    static func attributed(_ content: AttributedString, names: [String: String]) -> AttributedString {
        guard !names.isEmpty else { return content }
        var result = AttributedString()
        for run in content.runs {
            let part = content[run.range]
            if run[AttributeScopes.FoundationAttributes.InlinePresentationIntentAttribute.self]?.contains(.code) == true {
                result += part
            } else {
                let source = String(part.characters)
                let display = prose(source, names: names)
                result += display == source ? AttributedString(part) : AttributedString(display, attributes: run.attributes)
            }
        }
        return result
    }
}

nonisolated enum ChatMarkdown {
    static func segments(_ blocks: [ChatMarkdownBlock]) -> [ChatMarkdownSegment] {
        var segments: [ChatMarkdownSegment] = []
        for block in blocks {
            switch block {
            case .paragraph, .heading:
                if case .prose(let run) = segments.last {
                    segments[segments.count - 1] = .prose(run + [block])
                } else {
                    segments.append(.prose([block]))
                }
            default:
                segments.append(.standalone(block))
            }
        }
        return segments
    }
    static func document(_ source: String, agentNames: [String: String] = [:]) -> ChatMarkdownDocument {
        ChatPerf.measure("markdown.parse") {
            let blocks = parse(source)
            let segments = segments(blocks)
            var inlineContent: [String: AttributedString] = [:]
            var referencedAgentIDs: Set<String> = []
            var linkTargets: Set<String> = []
            func prepare(_ text: String) {
                guard !Task.isCancelled, inlineContent[text] == nil else { return }
                var content = (try? AttributedString(markdown: text, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))) ?? AttributedString(text)
                for run in content.runs {
                    if let url = run[AttributeScopes.FoundationAttributes.LinkAttribute.self] {
                        if ["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") {
                            linkTargets.insert(url.absoluteString)
                        } else {
                            content[run.range][AttributeScopes.FoundationAttributes.LinkAttribute.self] = nil
                        }
                    }
                    if run[AttributeScopes.FoundationAttributes.InlinePresentationIntentAttribute.self]?.contains(.code) != true {
                        let span = String(content[run.range].characters)
                        if span.contains("ag-") {
                            referencedAgentIDs.formUnion(ChatAgentNameDisplay.referencedAgentIDs(in: span))
                        }
                    }
                }
                inlineContent[text] = ChatAgentNameDisplay.attributed(content, names: agentNames)
            }
            func visit(_ blocks: [ChatMarkdownBlock]) {
                for block in blocks {
                    guard !Task.isCancelled else { return }
                    switch block {
                    case .paragraph(let text), .heading(_, let text), .listItem(_, _, _, let text): prepare(text)
                    case .quote(let nested), .listContinuation(_, let nested): visit(nested)
                    case .table(let headers, _, let rows):
                        for cell in headers { prepare(cell) }
                        for row in rows { for cell in row { prepare(cell) } }
                    case .image(let alt, let url):
                        linkTargets.insert(url.absoluteString)
                        if alt.contains("ag-") {
                            referencedAgentIDs.formUnion(ChatAgentNameDisplay.referencedAgentIDs(in: alt))
                        }
                    case .code, .rule: break
                    }
                }
            }
            visit(blocks)
            return ChatMarkdownDocument(
                blocks: blocks,
                inlineContent: inlineContent,
                segments: segments,
                dependencies: ChatMarkdownDependencies(agentIDs: referencedAgentIDs, linkTargets: linkTargets))
        }
    }
    private struct ParseBudget { var remaining = 256; var cells = 1_200; var truncated = false }
    static func parse(_ source: String) -> [ChatMarkdownBlock] {
        var budget = ParseBudget()
        var remainingBlocks = 256, remainingCells = 1_200, truncated = false
        func bounded(_ blocks: [ChatMarkdownBlock]) -> [ChatMarkdownBlock] {
            var result: [ChatMarkdownBlock] = []
            for block in blocks {
                guard remainingBlocks > 0 else { truncated = true; break }
                remainingBlocks -= 1
                switch block {
                case .quote(let nested): result.append(.quote(bounded(nested)))
                case .listContinuation(let depth, let nested): result.append(.listContinuation(depth: depth, blocks: bounded(nested)))
                case .table(let headers, let alignments, let rows):
                    guard !headers.isEmpty else { continue }
                    guard remainingCells >= headers.count else { truncated = true; continue }
                    remainingCells -= headers.count
                    let count = min(rows.count, remainingCells / headers.count)
                    remainingCells -= count * headers.count
                    if count < rows.count { truncated = true }
                    result.append(.table(headers: headers, alignments: alignments, rows: Array(rows.prefix(count))))
                default: result.append(block)
                }
            }
            return result
        }
        let parsed = parse(source, nesting: 0, budget: &budget)
        guard !Task.isCancelled else { return [] }
        var blocks = bounded(parsed)
        if truncated || budget.truncated { blocks.append(.paragraph("Markdown preview limited to 256 blocks and 1,200 table cells.")) }
        return blocks
    }
    private static func parse(_ source: String, nesting: Int, budget: inout ParseBudget) -> [ChatMarkdownBlock] {
        guard !Task.isCancelled else { return [] }
        // Replies are untrusted content. Keep parser and SwiftUI recursion bounded.
        guard !source.isEmpty else { return [] }
        guard budget.remaining > 0 else { budget.truncated = true; return [] }
        guard nesting < 32 else { budget.remaining -= 1; return [.paragraph(source)] }
        let lines = source.replacingOccurrences(of: "\r\n", with: "\n").replacingOccurrences(of: "\r", with: "\n").components(separatedBy: "\n")
        var blocks: [ChatMarkdownBlock] = []
        var paragraph: [String] = []
        var orderedCounters: [Int: Int] = [:]
        var i = 0
        func append(_ block: ChatMarkdownBlock) {
            guard budget.remaining > 0 else { budget.truncated = true; return }
            budget.remaining -= 1
            blocks.append(block)
        }
        func flush() {
            if !paragraph.isEmpty { append(.paragraph(paragraph.joined(separator: "\n"))); paragraph = [] }
        }
        func flushForBlock() -> Bool {
            flush()
            guard budget.remaining > 0 else { budget.truncated = true; return false }
            return true
        }
        while i < lines.count {
            guard !Task.isCancelled else { return [] }
            let line = lines[i], trimmed = line.trimmingCharacters(in: .whitespaces)
            if trimmed.isEmpty { flush(); i += 1; continue }
            guard budget.remaining > 0 else { budget.truncated = true; break }
            if listItem(line) == nil { orderedCounters.removeAll() }
            if let fence = fence(trimmed) {
                guard flushForBlock() else { break }; i += 1
                var code: [String] = []
                while i < lines.count {
                    guard !Task.isCancelled else { return [] }
                    let candidate = lines[i].trimmingCharacters(in: .whitespaces)
                    let run = candidate.prefix(while: { $0 == fence.character })
                    if run.count >= fence.count && candidate.dropFirst(run.count).trimmingCharacters(in: .whitespaces).isEmpty { i += 1; break }
                    code.append(lines[i]); i += 1
                }
                append(.code(language: fence.language, text: code.joined(separator: "\n"))); continue
            }
            let hashes = trimmed.prefix(while: { $0 == "#" }).count
            if (1...6).contains(hashes), trimmed.dropFirst(hashes).first == " " {
                guard flushForBlock() else { break }; append(.heading(level: hashes, text: String(trimmed.dropFirst(hashes + 1)))); i += 1; continue
            }
            if isRule(trimmed) { orderedCounters.removeAll(); guard flushForBlock() else { break }; append(.rule); i += 1; continue }
            if trimmed.hasPrefix(">") {
                guard flushForBlock() else { break }; var quoted: [String] = []
                while i < lines.count {
                    guard !Task.isCancelled else { return [] }
                    let current = lines[i].trimmingCharacters(in: .whitespaces)
                    guard current.hasPrefix(">") else { break }
                    var content = current.dropFirst()
                    if content.first == " " { content = content.dropFirst() }
                    quoted.append(String(content)); i += 1
                }
                budget.remaining -= 1 // Reserve the quote container before its children.
                let nested = parse(quoted.joined(separator: "\n"), nesting: nesting + 1, budget: &budget)
                blocks.append(.quote(nested)); continue
            }
            if i + 1 < lines.count, trimmed.contains("|"), let alignments = tableDelimiter(lines[i + 1]), alignments.count == cells(trimmed).count {
                guard flushForBlock() else { break }
                let headers = Array(cells(trimmed).prefix(12))
                guard !headers.isEmpty else { return [] }
                guard budget.cells >= headers.count else {
                    budget.truncated = true
                    i += 2
                    while i < lines.count, lines[i].contains("|"), !lines[i].trimmingCharacters(in: .whitespaces).isEmpty {
                        guard !Task.isCancelled else { return [] }
                        i += 1
                    }
                    continue
                }
                budget.cells -= headers.count
                let rowLimit = min(100, budget.cells / headers.count)
                i += 2
                var rows: [[String]] = [], rowCount = 0
                while i < lines.count, lines[i].contains("|"), !lines[i].trimmingCharacters(in: .whitespaces).isEmpty {
                    guard !Task.isCancelled else { return [] }
                    if rows.count < rowLimit {
                        let row = Array(cells(lines[i]).prefix(headers.count))
                        rows.append(row + Array(repeating: "", count: headers.count - row.count))
                    }
                    rowCount += 1; i += 1
                }
                budget.cells -= rows.count * headers.count
                if rowCount > rowLimit && rowLimit < 100 { budget.truncated = true }
                append(.table(headers: headers, alignments: Array(alignments.prefix(headers.count)), rows: rows))
                if rowCount > 100 || alignments.count > 12 {
                    append(.paragraph("Table preview limited to 100 rows and 12 columns."))
                }
                continue
            }
            if let image = image(trimmed) {
                guard flushForBlock() else { break }; append(.image(alt: image.alt, url: image.url)); i += 1; continue
            }
            if let item = listItem(line) {
                guard flushForBlock() else { break }; i += 1
                var continuation: [String] = []
                var activeFence: (character: Character, count: Int, language: String)?
                while i < lines.count {
                    guard !Task.isCancelled else { return [] }
                    let next = lines[i], nextTrimmed = next.trimmingCharacters(in: .whitespaces)
                    if let current = activeFence {
                        let run = nextTrimmed.prefix(while: { $0 == current.character })
                        if run.count >= current.count && nextTrimmed.dropFirst(run.count).trimmingCharacters(in: .whitespaces).isEmpty { activeFence = nil }
                    } else {
                        if nextTrimmed.isEmpty {
                            var lookahead = i + 1
                            while lookahead < lines.count, lines[lookahead].trimmingCharacters(in: .whitespaces).isEmpty { lookahead += 1 }
                            guard lookahead < lines.count, indentation(lines[lookahead]) > item.indent, listItem(lines[lookahead]) == nil else { break }
                        } else {
                            guard indentation(next) > item.indent, listItem(next) == nil else { break }
                            activeFence = fence(nextTrimmed)
                        }
                    }
                    continuation.append(next); i += 1
                }
                let depth = min(item.indent / 2, 8)
                orderedCounters = orderedCounters.filter { $0.key <= depth }
                var marker = item.marker
                if let start = Int(item.marker.dropLast()) {
                    let number = orderedCounters[depth] ?? start
                    marker = "\(number)."
                    orderedCounters[depth] = number + 1
                } else { orderedCounters[depth] = nil }
                let margin = continuation.first(where: { !$0.trimmingCharacters(in: .whitespaces).isEmpty }).map(indentation) ?? 0
                let body = continuation.map { removingIndent($0, columns: margin) }.joined(separator: "\n")
                append(.listItem(depth: depth, marker: marker, checked: item.checked, text: item.text))
                if !body.isEmpty {
                    if budget.remaining < 2 {
                        // Prose merges into the existing item without adding blocks.
                        // A bounded probe distinguishes it from structural content.
                        var probe = ParseBudget(remaining: 2, cells: budget.cells)
                        let contents = parse(body, nesting: nesting + 1, budget: &probe)
                        if case .paragraph(let continued) = contents.first, contents.count == 1, !probe.truncated {
                            blocks[blocks.count - 1] = .listItem(depth: depth, marker: marker, checked: item.checked, text: item.text + "\n" + continued)
                        } else { budget.truncated = true }
                        continue
                    }
                    budget.remaining -= 1 // Reserve the continuation container.
                    let contents = parse(body, nesting: nesting + 1, budget: &budget)
                    if case .paragraph(let continued) = contents.first, contents.count == 1 {
                        blocks[blocks.count - 1] = .listItem(depth: depth, marker: marker, checked: item.checked, text: item.text + "\n" + continued)
                        budget.remaining += 2 // Fold the paragraph and container into the item.
                    } else if contents.isEmpty { budget.remaining += 1 }
                    else { blocks.append(.listContinuation(depth: min(depth + 1, 8), blocks: contents)) }
                }
                continue
            }
            // Setext headings, common in saved assistant replies.
            if i + 1 < lines.count {
                let underline = lines[i + 1].trimmingCharacters(in: .whitespaces)
                if underline.count >= 3, underline.allSatisfy({ $0 == "=" }) || (underline.count >= 3 && underline.allSatisfy({ $0 == "-" })) {
                    guard flushForBlock() else { break }; append(.heading(level: underline.first == "=" ? 1 : 2, text: trimmed)); i += 2; continue
                }
            }
            paragraph.append(line); i += 1
        }
        flush(); return blocks
    }
    private static func image(_ line: String) -> (alt: String, url: URL)? {
        guard let regex = try? NSRegularExpression(pattern: "^!\\[([^\\]]*)\\]\\((https?://[^\\s]+)\\)$"),
              let match = regex.firstMatch(in: line, range: NSRange(line.startIndex..., in: line)),
              let altRange = Range(match.range(at: 1), in: line), let urlRange = Range(match.range(at: 2), in: line),
              let url = URL(string: String(line[urlRange])) else { return nil }
        return (String(line[altRange]), url)
    }
    private static func fence(_ line: String) -> (character: Character, count: Int, language: String)? {
        guard let first = line.first, first == "`" || first == "~" else { return nil }
        let count = line.prefix(while: { $0 == first }).count
        guard count >= 3 else { return nil }
        return (first, count, String(line.dropFirst(count)).trimmingCharacters(in: .whitespaces))
    }
    private static func isRule(_ line: String) -> Bool {
        let compact = line.filter { !$0.isWhitespace }
        return compact.count >= 3 && compact.first.map { "-*_".contains($0) && compact.allSatisfy { $0 == compact.first } } == true
    }
    private static func indentation(_ line: String) -> Int { line.prefix(while: { $0 == " " || $0 == "\t" }).reduce(0) { $0 + ($1 == "\t" ? 4 : 1) } }
    private static func removingIndent(_ line: String, columns: Int) -> String {
        var remaining = line[...], removed = 0
        while removed < columns, let first = remaining.first, first == " " || first == "\t" {
            removed += first == "\t" ? 4 : 1; remaining = remaining.dropFirst()
        }
        return String(remaining)
    }
    private static func listItem(_ line: String) -> (indent: Int, marker: String, checked: Bool?, text: String)? {
        let t = line.trimmingCharacters(in: .whitespaces)
        var marker = "•", content: String
        if ["- ", "+ ", "* "].contains(where: { t.hasPrefix($0) }) { content = String(t.dropFirst(2)) }
        else {
            let digits = t.prefix(while: { $0.isNumber })
            let rest = t.dropFirst(digits.count)
            guard !digits.isEmpty, digits.count <= 9, rest.hasPrefix(". ") || rest.hasPrefix(") ") else { return nil }
            marker = String(digits) + "."; content = String(rest.dropFirst(2))
        }
        var checked: Bool?
        if content.hasPrefix("[ ] ") || content.lowercased().hasPrefix("[x] ") { checked = content.lowercased().hasPrefix("[x]"); content = String(content.dropFirst(4)) }
        return (indentation(line), marker, checked, content)
    }
    /// Split pipes outside code spans; escaped pipes belong to their cell.
    static func cells(_ source: String) -> [String] {
        var line = source.trimmingCharacters(in: .whitespaces)
        if line.hasPrefix("|") { line.removeFirst() }
        if line.hasSuffix("|"), !line.hasSuffix("\\|") { line.removeLast() }
        let characters = Array(line)
        var result: [String] = [], cell = "", escaped = false, delimiter = 0, index = 0
        // Index the last run of each length once. Looking for a matching close
        // must not rescan the suffix for every unmatched opening delimiter.
        var lastRun: [Int: Int] = [:], cursor = 0
        while cursor < characters.count {
            guard !Task.isCancelled else { return [] }
            if characters[cursor] == "`" {
                let start = cursor
                while cursor < characters.count, characters[cursor] == "`" { cursor += 1 }
                lastRun[cursor - start] = start
            } else { cursor += 1 }
        }
        while index < characters.count {
            guard !Task.isCancelled else { return [] }
            let character = characters[index]
            index += 1
            if escaped { if character != "|" { cell.append("\\") }; cell.append(character); escaped = false; continue }
            if character == "\\", delimiter == 0 { escaped = true; continue }
            if character == "`" {
                let start = index - 1
                while index < characters.count, characters[index] == "`" { index += 1 }
                let length = index - start
                if delimiter == length { delimiter = 0 }
                else if delimiter == 0, (lastRun[length] ?? -1) >= index { delimiter = length }
                cell += String(repeating: "`", count: length)
                continue
            }
            if character == "|" && delimiter == 0 { result.append(cell.trimmingCharacters(in: .whitespaces)); cell = "" }
            else { cell.append(character) }
        }
        if escaped { cell.append("\\") }
        result.append(cell.trimmingCharacters(in: .whitespaces)); return result
    }
    private static func tableDelimiter(_ source: String) -> [ChatTableAlignment]? {
        let parts = cells(source)
        guard !parts.isEmpty, parts.allSatisfy({ $0.filter { $0 == "-" }.count >= 3 && $0.allSatisfy { "-:".contains($0) } }) else { return nil }
        return parts.map { $0.hasSuffix(":") ? ($0.hasPrefix(":") ? .center : .trailing) : .leading }
    }
}
