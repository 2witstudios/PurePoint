import SwiftUI
#if os(macOS)
import AppKit
#endif

// Feature-flagged macOS AppKit `NSTableView` virtualized transcript (Phase 1).
//
// Separation of responsibilities:
// - Conversation history, ordering, pagination, disclosure state, and height caching live in
//   pure model types (`AgentChatDisplayItem`, `AgentChatDisclosureStore`,
//   `AgentChatTranscriptHeightCache`).
// - `AgentChatVirtualTranscript` (macOS only) is strictly a recycled viewport over those items:
//   only visible rows (+ small overscan) exist as AppKit/SwiftUI views regardless of conversation
//   length (50 items or 5,000 items).
// - Toggle with `PU_VIRTUAL_TRANSCRIPT=1` (environment) or `PP_virtualTranscript` (UserDefaults).

/// Feature flag selecting the virtualized macOS `NSTableView` transcript over the legacy eager
/// SwiftUI `VStack`. Defaults to `false` until Xcode parity and perf runs pass, and until a row tells its
/// card whether it is in view (`AgentChatRequestCard.isInTable`): here a question that only the person can
/// answer can be allowed without its title ever having been in view.
nonisolated enum AgentChatVirtualTranscriptPreference {
    static let envKey = "PU_VIRTUAL_TRANSCRIPT"
    static let defaultsKey = "PP_virtualTranscript"

    static var isEnabled: Bool {
        if let raw = ProcessInfo.processInfo.environment[envKey]?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
            !raw.isEmpty
        {
            return raw == "1" || raw == "true" || raw == "yes"
        }
        return UserDefaults.standard.bool(forKey: defaultsKey)
    }
}

// MARK: - Model-Owned Disclosure Store

/// Model-layer tool/diff/notice-group disclosure state kept on `AgentConversation` so expanding
/// or collapsing rows survives `NSTableView` cell recycling and invalidates only the toggled row.
@MainActor
final class AgentChatDisclosureStore {
    private var state = AgentChatToolDisclosure()
    /// Monotonic revision per section/display-item scope so height cache keys invalidate cleanly.
    private var revisions: [String: Int] = [:]
    private(set) var globalRevision = 0
    /// Notified with the scope ID that changed so a mounted virtual transcript re-measures only it.
    var onScopeChanged: ((String) -> Void)?

    init() {}

    var snapshot: AgentChatToolDisclosure { state }

    func revision(for scopeId: String) -> Int {
        revisions[scopeId] ?? 0
    }

    func binding(for scopeId: String, onChange: (() -> Void)? = nil) -> Binding<AgentChatToolDisclosure> {
        Binding(
            get: { self.state },
            set: { updated in
                onChange?()
                self.state = updated
                self.globalRevision += 1
                self.revisions[scopeId, default: 0] += 1
                self.onScopeChanged?(scopeId)
            }
        )
    }

    func toggle(_ disclosureId: String, scopeId: String, fallback: Bool = false) {
        state.toggle(disclosureId, fallback: fallback)
        globalRevision += 1
        revisions[scopeId, default: 0] += 1
        onScopeChanged?(scopeId)
    }

    func reset() {
        state = AgentChatToolDisclosure()
        revisions.removeAll()
        globalRevision += 1
    }
}

// MARK: - Block-Level Display Items & Large-Block Segmentation

/// One row rendered by the virtualized transcript viewport.
/// Flattening turns into block-level display items prevents a single 40-block agent turn (or a
/// single massive multi-table Markdown reply) from becoming one giant unvirtualized cell.
nonisolated struct AgentChatDisplayItem: Identifiable, Sendable {
    nonisolated enum Kind: Sendable {
        case user(ConversationItem)
        case agentBlock(sectionId: String, block: AgentChatBlock)
        /// One slice of a very large Markdown reply (segmented at `ChatMarkdownSegment` /
        /// table-row boundaries so even a 50 KB / 100-row-table reply stays viewport-sized).
        case markdownChunk(
            sectionId: String, itemId: String, chunkIndex: Int,
            segments: [ChatMarkdownSegment], fullText: String, showCopyFooter: Bool
        )
        case compaction(ConversationItem)
        case undo(AgentChatUndo, disabled: Bool)
        case request(ConversationRequest)
        case working(agentName: String)
        case compacting(agentName: String, AgentChatCompacting)
        case banner(AgentChatBanner)
    }

    let id: String
    /// Scope key for disclosure revision lookup.
    let disclosureScopeId: String
    /// Bumps whenever this row's rendered content changes.
    let revision: Int
    /// Vertical gap above this row (preserves `space28` between entries and `0` within an agent section).
    let topSpacing: CGFloat
    /// Extra bottom margin on the final item.
    let bottomSpacing: CGFloat
    let kind: Kind

    /// Fast O(1) height heuristic for unmeasured offscreen rows so opening a 5,000-row chat never
    /// measures offscreen cells synchronously.
    func estimatedHeight(forColumnWidth width: CGFloat) -> CGFloat {
        let contentWidth = max(200, width)
        let body: CGFloat
        switch kind {
        case .user(let item):
            let text: String
            if case .userMessage(let s) = item.body { text = s } else { text = "" }
            let charsPerLine = max(20, (contentWidth * 0.8 - 32) / 8.2)
            let lines = Self.estimatedLineCount(text, charsPerLine: charsPerLine)
            let attachH = CGFloat(item.attachments.count) * 80
            body = 24 + attachH + lines * 23 + 28
        case .agentBlock(_, let block):
            body = Self.estimatedBlockHeight(block, width: contentWidth)
        case .markdownChunk(_, _, _, let segments, _, let showCopy):
            body = Self.estimatedSegmentsHeight(segments, width: contentWidth) + (showCopy ? 28 : 0) + 14
        case .compaction:
            body = 28
        case .undo:
            body = 28
        case .request:
            body = 160
        case .working:
            body = AgentChatTheme.space24
        case .compacting:
            body = 44
        case .banner:
            body = 60
        }
        return ceil(topSpacing + body + bottomSpacing)
    }

    private static func estimatedBlockHeight(_ block: AgentChatBlock, width: CGFloat) -> CGFloat {
        switch block {
        case .text(let item):
            guard case .assistantMessage(let text) = item.body else { return 28 }
            let charsPerLine = max(24, width / 8.2)
            let lines = estimatedLineCount(text, charsPerLine: charsPerLine)
            return max(44, lines * 24.75 + 42)
        case .activity, .live, .hook, .denied, .turnDiff, .questionOutcome, .reviewStart:
            return 28
        case .subagent:
            return 32
        case .notice(let item):
            guard case .notice(_, let text) = item.body else { return 24 }
            let lines = estimatedLineCount(text, charsPerLine: max(30, width / 7.2))
            return max(22, lines * 18)
        case .noticeGroup:
            return 44
        case .image:
            return 180
        case .planProposal(let item):
            guard case .planProposal(let text) = item.body else { return 80 }
            let lines = estimatedLineCount(text, charsPerLine: max(24, (width - 32) / 8.2))
            return max(100, min(600, lines * 24 + 80))
        case .reviewResult(_, let review):
            return CGFloat(64 + min(review.findings.count, 10) * 44)
        }
    }

    private static func estimatedSegmentsHeight(_ segments: [ChatMarkdownSegment], width: CGFloat) -> CGFloat {
        let charsPerLine = max(24, width / 8.2)
        var total: CGFloat = 0
        for segment in segments {
            switch segment {
            case .prose(let blocks):
                for block in blocks {
                    switch block {
                    case .paragraph(let t), .heading(_, let t):
                        total += estimatedLineCount(t, charsPerLine: charsPerLine) * 24.75 + 14
                    default: break
                    }
                }
            case .standalone(let block):
                switch block {
                case .code(_, let code):
                    let lines = CGFloat(code.split(separator: "\n", omittingEmptySubsequences: false).count)
                    total += 44 + lines * 19 + 28
                case .table(_, _, let rows):
                    total += 40 + CGFloat(rows.count) * 38 + 14
                case .listItem(_, _, _, let text):
                    total += estimatedLineCount(text, charsPerLine: max(20, charsPerLine - 4)) * 24.75 + 10
                case .image:
                    total += 120
                case .rule:
                    total += 16
                default:
                    total += 60
                }
            }
        }
        return max(32, total)
    }

    private static func estimatedLineCount(_ text: String, charsPerLine: CGFloat) -> CGFloat {
        guard !text.isEmpty else { return 1 }
        var lines: CGFloat = 0
        for rawLine in text.split(separator: "\n", omittingEmptySubsequences: false) {
            lines += max(1, ceil(CGFloat(rawLine.count) / charsPerLine))
        }
        return max(1, lines)
    }
}

/// Flattens grouped `AgentChatTranscriptRow`s + tail cards into block-level `AgentChatDisplayItem`s,
/// segmenting oversized assistant replies and very large tables so no single virtual cell is huge.
nonisolated enum AgentChatDisplayItemBuilder {
    /// Assistant replies larger than this character budget (or containing large tables) are split
    /// across multiple virtual rows at `ChatMarkdownSegment` / table-row boundaries.
    static let largeReplyCharThreshold = 4_000
    static let maxTableRowsPerChunk = 20
    static let maxCharsPerChunk = 2_400

    static func build(
        rows: [AgentChatTranscriptRow],
        undo: AgentChatUndo? = nil,
        rewindSnapshot: ConversationSnapshot? = nil,
        redoDisabled: Bool = false,
        requests: [ConversationRequest] = [],
        answering: Set<String> = [],
        canAct: Bool = true,
        showsWorkingIndicator: Bool = false,
        compacting: AgentChatCompacting? = nil,
        agentName: String = "",
        banner: AgentChatBanner? = nil
    ) -> [AgentChatDisplayItem] {
        ChatPerf.measure("DisplayItemBuilder.build", count: rows.count) {
            var result: [AgentChatDisplayItem] = []
            result.reserveCapacity(rows.count * 2)

            for (rowIndex, row) in rows.enumerated() {
                let entryTopSpacing: CGFloat = rowIndex == 0 ? AgentChatTheme.space32 : AgentChatTheme.space28
                switch row.entry {
                case .user(let item):
                    result.append(AgentChatDisplayItem(
                        id: "u:\(item.id)", disclosureScopeId: row.id, revision: row.revision,
                        topSpacing: entryTopSpacing, bottomSpacing: 0, kind: .user(item)))
                case .compaction(let item):
                    result.append(AgentChatDisplayItem(
                        id: "c:\(item.id)", disclosureScopeId: row.id, revision: row.revision,
                        topSpacing: entryTopSpacing, bottomSpacing: 0, kind: .compaction(item)))
                case .agent(let sectionId, let blocks):
                    for (blockIndex, block) in blocks.enumerated() {
                        let spacing: CGFloat = blockIndex == 0 ? entryTopSpacing : 0
                        if case .text(let item) = block,
                            case .assistantMessage(let text) = item.body,
                            shouldSegment(text: text)
                        {
                            let chunks = segmentMarkdown(text)
                            if chunks.count > 1 {
                                for (chunkIndex, segs) in chunks.enumerated() {
                                    let isLast = chunkIndex == chunks.count - 1
                                    result.append(AgentChatDisplayItem(
                                        id: "m:\(item.id)#\(chunkIndex)",
                                        disclosureScopeId: row.id,
                                        revision: row.revision,
                                        topSpacing: chunkIndex == 0 ? spacing : 14,
                                        bottomSpacing: 0,
                                        kind: .markdownChunk(
                                            sectionId: sectionId, itemId: item.id, chunkIndex: chunkIndex,
                                            segments: segs, fullText: text, showCopyFooter: isLast)))
                                }
                                continue
                            }
                        }
                        result.append(AgentChatDisplayItem(
                            id: "b:\(sectionId):\(block.id)", disclosureScopeId: row.id,
                            revision: row.revision, topSpacing: spacing, bottomSpacing: 0,
                            kind: .agentBlock(sectionId: sectionId, block: block)))
                    }
                }
            }

            if let undo, undo.isCurrent(in: rewindSnapshot) {
                var hasher = Hasher()
                hasher.combine(undo.count)
                hasher.combine(undo.turnId)
                hasher.combine(redoDisabled)
                result.append(AgentChatDisplayItem(
                    id: "undo", disclosureScopeId: "undo", revision: hasher.finalize(),
                    topSpacing: result.isEmpty ? AgentChatTheme.space32 : AgentChatTheme.space28,
                    bottomSpacing: 0, kind: .undo(undo, disabled: redoDisabled)))
            }

            let pending = requests.filter { $0.status == "pending" }
            for request in pending {
                var hasher = Hasher()
                hasher.combine(request.status)
                hasher.combine(request.title)
                hasher.combine(request.detail)
                hasher.combine(request.reason)
                hasher.combine(request.options.count)
                for option in request.options {
                    hasher.combine(option.id)
                    hasher.combine(option.label)
                }
                hasher.combine(request.questions.count)
                for question in request.questions {
                    hasher.combine(question.id)
                    hasher.combine(question.question)
                }
                hasher.combine(answering.contains(request.id))
                hasher.combine(canAct)
                result.append(AgentChatDisplayItem(
                    id: "req:\(request.id)", disclosureScopeId: "req:\(request.id)",
                    revision: hasher.finalize(),
                    topSpacing: result.isEmpty ? AgentChatTheme.space32 : AgentChatTheme.space28,
                    bottomSpacing: 0, kind: .request(request)))
            }
            if let compacting {
                result.append(AgentChatDisplayItem(
                    id: "compacting", disclosureScopeId: "compacting", revision: compacting.hashValue,
                    topSpacing: result.isEmpty ? AgentChatTheme.space32 : AgentChatTheme.space28,
                    bottomSpacing: 0, kind: .compacting(agentName: agentName, compacting)))
            } else if showsWorkingIndicator {
                result.append(AgentChatDisplayItem(
                    id: "working", disclosureScopeId: "working", revision: 0,
                    topSpacing: result.isEmpty ? AgentChatTheme.space32 : AgentChatTheme.space28,
                    bottomSpacing: 0, kind: .working(agentName: agentName)))
            }
            if let banner {
                result.append(AgentChatDisplayItem(
                    id: "banner", disclosureScopeId: "banner", revision: banner.hashValueForDisplay,
                    topSpacing: result.isEmpty ? AgentChatTheme.space32 : AgentChatTheme.space28,
                    bottomSpacing: 0, kind: .banner(banner)))
            }

            if !result.isEmpty {
                let last = result[result.count - 1]
                result[result.count - 1] = AgentChatDisplayItem(
                    id: last.id, disclosureScopeId: last.disclosureScopeId, revision: last.revision,
                    topSpacing: last.topSpacing, bottomSpacing: AgentChatTheme.space16, kind: last.kind)
            }
            return result
        }
    }

    static func shouldSegment(text: String) -> Bool {
        if text.utf8.count > largeReplyCharThreshold { return true }
        // Only segment for a table when there are enough pipe lines to exceed one table chunk.
        guard text.contains("|---") || text.contains("| ---") else { return false }
        var pipeLines = 0
        for line in text.split(separator: "\n", omittingEmptySubsequences: true) {
            if line.contains("|") {
                pipeLines += 1
                if pipeLines > maxTableRowsPerChunk + 2 { return true }
            }
        }
        return false
    }

    /// Splits a Markdown reply's segments into bounded chunks, slicing oversized tables into
    /// `maxTableRowsPerChunk`-row sub-tables while preserving each table's column headers.
    static func segmentMarkdown(_ text: String) -> [[ChatMarkdownSegment]] {
        let rawSegments: [ChatMarkdownSegment]
        if let cached = ChatMarkdownDocumentCache.shared.document(for: text) {
            rawSegments = cached.segments
        } else {
            let blocks = ChatMarkdown.parse(text)
            rawSegments = ChatMarkdown.segments(blocks)
        }
        guard !rawSegments.isEmpty else { return [] }

        var expanded: [ChatMarkdownSegment] = []
        for segment in rawSegments {
            if case .standalone(.table(let headers, let alignments, let rows)) = segment,
                rows.count > maxTableRowsPerChunk
            {
                var start = 0
                while start < rows.count {
                    let end = min(rows.count, start + maxTableRowsPerChunk)
                    expanded.append(.standalone(.table(
                        headers: headers, alignments: alignments, rows: Array(rows[start..<end]))))
                    start = end
                }
            } else {
                expanded.append(segment)
            }
        }

        var chunks: [[ChatMarkdownSegment]] = []
        var current: [ChatMarkdownSegment] = []
        var currentChars = 0

        func flush() {
            guard !current.isEmpty else { return }
            chunks.append(current)
            current = []
            currentChars = 0
        }

        for segment in expanded {
            let cost = segmentCharCost(segment)
            let isLargeTableOrCode: Bool
            switch segment {
            case .standalone(.table(_, _, let rows)): isLargeTableOrCode = rows.count >= maxTableRowsPerChunk
            case .standalone(.code(_, let code)): isLargeTableOrCode = code.utf8.count > 800
            default: isLargeTableOrCode = false
            }
            if isLargeTableOrCode {
                flush()
                chunks.append([segment])
                continue
            }
            if !current.isEmpty && currentChars + cost > maxCharsPerChunk {
                flush()
            }
            current.append(segment)
            currentChars += cost
        }
        flush()
        return chunks
    }

    private static func segmentCharCost(_ segment: ChatMarkdownSegment) -> Int {
        switch segment {
        case .prose(let blocks):
            return blocks.reduce(0) { sum, block in
                switch block {
                case .paragraph(let t), .heading(_, let t): return sum + t.utf8.count
                default: return sum + 64
                }
            }
        case .standalone(let block):
            switch block {
            case .code(_, let code): return code.utf8.count
            case .listItem(_, _, _, let text): return text.utf8.count + 32
            case .table(let headers, _, let rows):
                return headers.reduce(0) { $0 + $1.utf8.count }
                    + rows.reduce(0) { $0 + $1.reduce(0) { $0 + $1.utf8.count + 8 } }
            default: return 128
            }
        }
    }
}

/// Caches flattened `[AgentChatDisplayItem]` across reopens and unchanged revisions, reusing
/// per-row flattened items whenever `(row.id, row.revision)` is unchanged so opening or switching
/// back to a 5,000-item chat skips re-flattening and re-segmenting settled messages.
nonisolated final class AgentChatDisplayItemCache: @unchecked Sendable {
    private let lock = NSLock()
    private var lastRows: [AgentChatTranscriptRow]?
    private var lastUndo: AgentChatUndo?
    private var lastRedoDisabled = false
    private var lastRequests: [ConversationRequest] = []
    private var lastAnswering: Set<String> = []
    private var lastCanAct = true
    private var lastWorking = false
    private var lastCompacting: AgentChatCompacting?
    private var lastAgentName = ""
    private var lastBanner: AgentChatBanner?
    private var cached: [AgentChatDisplayItem] = []

    init() {}

    func items(
        rows: [AgentChatTranscriptRow],
        undo: AgentChatUndo? = nil,
        rewindSnapshot: ConversationSnapshot? = nil,
        redoDisabled: Bool = false,
        requests: [ConversationRequest] = [],
        answering: Set<String> = [],
        canAct: Bool = true,
        showsWorkingIndicator: Bool = false,
        compacting: AgentChatCompacting? = nil,
        agentName: String = "",
        banner: AgentChatBanner? = nil
    ) -> [AgentChatDisplayItem] {
        lock.withLock {
            // The row to draw, as the legacy transcript decides it: only while still redoable.
            let shownUndo = undo.flatMap { $0.isCurrent(in: rewindSnapshot) ? $0 : nil }
            if let lastRows, lastRows == rows,
                lastUndo == shownUndo,
                lastRedoDisabled == redoDisabled,
                lastRequests == requests,
                lastAnswering == answering,
                lastCanAct == canAct,
                lastWorking == showsWorkingIndicator,
                lastCompacting == compacting,
                lastAgentName == agentName,
                lastBanner == banner
            {
                return cached
            }
            let built = AgentChatDisplayItemBuilder.build(
                rows: rows, undo: shownUndo, rewindSnapshot: rewindSnapshot, redoDisabled: redoDisabled,
                requests: requests, answering: answering, canAct: canAct,
                showsWorkingIndicator: showsWorkingIndicator, compacting: compacting, agentName: agentName,
                banner: banner)
            lastRows = rows
            lastUndo = shownUndo
            lastRedoDisabled = redoDisabled
            lastRequests = requests
            lastAnswering = answering
            lastCanAct = canAct
            lastWorking = showsWorkingIndicator
            lastCompacting = compacting
            lastAgentName = agentName
            lastBanner = banner
            cached = built
            return built
        }
    }
}

extension AgentChatBanner {
    nonisolated fileprivate var hashValueForDisplay: Int {
        var hasher = Hasher()
        switch self {
        case .usageLimit(let ms): hasher.combine(0); hasher.combine(ms)
        case .lostConnection: hasher.combine(1)
        case .turnError(let m): hasher.combine(2); hasher.combine(m)
        case .retryAfterSignIn: hasher.combine(3)
        case .signIn: hasher.combine(4)
        }
        return hasher.finalize()
    }
}

// MARK: - Geometry-Keyed Row Height Cache & Scroll Compensation

/// Complete geometry key for a virtual transcript row: includes every input that can alter row
/// height (item revision, disclosure revision, column width, font/accessibility scale, appearance,
/// and async render stage).
nonisolated struct AgentChatRowGeometryKey: Hashable, Sendable {
    let itemId: String
    let itemRevision: Int
    let disclosureRevision: Int
    let columnWidthHalfPt: Int
    let fontScalePercent: Int
    let isDark: Bool
    let renderStage: UInt8

    init(
        itemId: String, itemRevision: Int, disclosureRevision: Int,
        columnWidth: CGFloat, fontScale: CGFloat = 1.0, isDark: Bool = true, renderStage: UInt8 = 0
    ) {
        self.itemId = itemId
        self.itemRevision = itemRevision
        self.disclosureRevision = disclosureRevision
        self.columnWidthHalfPt = Int((columnWidth * 2).rounded())
        self.fontScalePercent = Int((fontScale * 100).rounded())
        self.isDark = isDark
        self.renderStage = renderStage
    }
}

/// Model-owned variable row height cache kept across workspace switches so reopening a chat starts
/// with exact measured heights for previously seen rows and O(1) heuristics for offscreen rows.
nonisolated final class AgentChatTranscriptHeightCache: @unchecked Sendable {
    static let defaultLimit = 4_000

    private let lock = NSLock()
    private let limit: Int
    private var exact: [AgentChatRowGeometryKey: CGFloat] = [:]
    /// Latest measured height by `(itemId, columnWidthHalfPt)` across render stages / revisions,
    /// used as a closer fallback than the heuristic while a streaming row or async parse settles.
    private var latestByItem: [String: (widthHalfPt: Int, height: CGFloat)] = [:]
    private var insertionOrder: [AgentChatRowGeometryKey] = []

    init(limit: Int = AgentChatTranscriptHeightCache.defaultLimit) {
        self.limit = max(64, limit)
    }

    var count: Int { lock.withLock { exact.count } }

    func exactHeight(for key: AgentChatRowGeometryKey) -> CGFloat? {
        lock.withLock { exact[key] }
    }

    /// Best known height for `item` under `key`: exact cache hit, else latest height for the same
    /// item at this width, else O(1) heuristic estimate.
    func height(for item: AgentChatDisplayItem, key: AgentChatRowGeometryKey, columnWidth: CGFloat) -> CGFloat {
        lock.withLock {
            if let hit = exact[key] { return hit }
            if let recent = latestByItem[item.id], recent.widthHalfPt == key.columnWidthHalfPt {
                return recent.height
            }
            return item.estimatedHeight(forColumnWidth: columnWidth)
        }
    }

    /// Stores a freshly measured height; returns `delta` (`new - previous`) when the height changed
    /// by more than 0.5 pt so the caller can invoke `noteHeightOfRows` and compensate scroll offset.
    @discardableResult
    func record(
        measuredHeight: CGFloat, for item: AgentChatDisplayItem, key: AgentChatRowGeometryKey, columnWidth: CGFloat
    ) -> CGFloat? {
        let clamped = max(1, ceil(measuredHeight))
        return lock.withLock {
            let previous = exact[key]
                ?? (latestByItem[item.id]?.widthHalfPt == key.columnWidthHalfPt ? latestByItem[item.id]?.height : nil)
                ?? item.estimatedHeight(forColumnWidth: columnWidth)
            let isNew = exact[key] == nil
            exact[key] = clamped
            latestByItem[item.id] = (key.columnWidthHalfPt, clamped)
            if isNew {
                insertionOrder.append(key)
                if insertionOrder.count > limit {
                    let dropCount = insertionOrder.count - (limit * 3 / 4)
                    for old in insertionOrder.prefix(dropCount) { exact[old] = nil }
                    insertionOrder.removeFirst(dropCount)
                }
            }
            let delta = clamped - previous
            return abs(delta) > 0.5 ? delta : nil
        }
    }

    func clear() {
        lock.withLock {
            exact.removeAll()
            latestByItem.removeAll()
            insertionOrder.removeAll()
        }
    }

    /// Scroll-position compensation when a row changes height while the user is reading history.
    /// If the resized row sits strictly above the visible top edge, shifts `originY` by `delta`
    /// so visible content stays anchored with zero displacement.
    static func compensatedOriginY(
        currentOriginY: CGFloat, resizedRowMaxY: CGFloat, delta: CGFloat, isFollowing: Bool
    ) -> CGFloat? {
        guard !isFollowing, abs(delta) > 0.5, resizedRowMaxY <= currentOriginY + 1 else { return nil }
        return max(0, currentOriginY + delta)
    }
}

// MARK: - macOS AppKit NSTableView Virtualized Viewport

#if os(macOS)

/// Virtualized macOS chat transcript (`NSScrollView` + single-column `NSTableView` with recycled
/// `NSHostingView` cells). Only visible rows (+ overscan) exist in the view hierarchy regardless of
/// conversation length.
struct AgentChatVirtualTranscript: View {
    let items: [ConversationItem]
    let context: AgentChatTranscriptContext
    var requests: [ConversationRequest] = []
    var answering: Set<String> = []
    var canAct: Bool = true
    var onDecide: ((ConversationRequest, ConversationDecision) -> Void)? = nil
    var showsWorkingIndicator: Bool = false
    var compacting: AgentChatCompacting? = nil
    var banner: AgentChatBanner? = nil
    var onRetry: (() -> Void)? = nil
    var onSignIn: (() -> Void)? = nil
    var followKey: Int
    var historyCursor: String? = nil
    var loadOlder: ((String) async -> Bool)? = nil
    var cache: AgentChatTranscriptCache
    var displayCache: AgentChatDisplayItemCache = AgentChatDisplayItemCache()
    var disclosureStore: AgentChatDisclosureStore
    var heightCache: AgentChatTranscriptHeightCache

    @Environment(\.chatCodeHighlighter) private var codeHighlighter
    @State private var follow = AgentChatFollowState()
    @State private var jumpTrigger = 0
    @State private var undo: AgentChatUndo?
    @State private var redoing = false

    var body: some View {
        let rows = cache.rows(for: items, projectRoot: context.projectRoot)
        let firstUserItemId = cache.derived(for: items, projectRoot: context.projectRoot).firstUserItemId
        let displayItems = displayCache.items(
            rows: rows,
            undo: undo,
            rewindSnapshot: context.rewind?.snapshot,
            redoDisabled: redoing || context.rewind?.snapshot?.isRunning == true,
            requests: requests,
            answering: answering,
            canAct: canAct,
            showsWorkingIndicator: showsWorkingIndicator,
            compacting: compacting,
            agentName: context.agentName,
            banner: banner)
        var resolvedContext = context
        resolvedContext.runningReviewId = AgentChatReviewResult.runningReviewId(items: items, turn: context.turn)

        return AgentChatVirtualTranscriptRepresentable(
            displayItems: displayItems,
            allItems: items,
            firstUserItemId: firstUserItemId,
            context: resolvedContext,
            answering: answering,
            canAct: canAct,
            onDecide: onDecide,
            onRetry: onRetry,
            onSignIn: onSignIn,
            followKey: followKey,
            historyCursor: historyCursor,
            loadOlder: loadOlder,
            disclosureStore: disclosureStore,
            heightCache: heightCache,
            codeHighlighter: codeHighlighter,
            follow: $follow,
            jumpTrigger: jumpTrigger,
            undo: $undo,
            redoing: $redoing
        )
        .overlay(alignment: .bottom) {
            if follow.showsJumpToLatest {
                Button {
                    follow.jumpToLatest()
                    jumpTrigger &+= 1
                } label: {
                    Image(systemName: "arrow.down")
                        .font(.system(size: 13, weight: .semibold))
                        .foregroundStyle(AgentChatTheme.textPrimary)
                        .frame(width: 32, height: 32)
                        .background(AgentChatTheme.raised, in: Circle())
                        .outline(AgentChatTheme.borderStrong, in: Circle())
                        .shadow(color: .black.opacity(0.25), radius: 8, y: 4)
                }
                .buttonStyle(.plain)
                .padding(.bottom, AgentChatTheme.space12)
                .accessibilityLabel("Jump to latest")
                .transition(.opacity)
            }
        }
    }
}

private struct AgentChatVirtualTranscriptRepresentable: NSViewRepresentable {
    let displayItems: [AgentChatDisplayItem]
    let allItems: [ConversationItem]
    let firstUserItemId: String?
    let context: AgentChatTranscriptContext
    let answering: Set<String>
    let canAct: Bool
    let onDecide: ((ConversationRequest, ConversationDecision) -> Void)?
    let onRetry: (() -> Void)?
    let onSignIn: (() -> Void)?
    let followKey: Int
    let historyCursor: String?
    let loadOlder: ((String) async -> Bool)?
    let disclosureStore: AgentChatDisclosureStore
    let heightCache: AgentChatTranscriptHeightCache
    let codeHighlighter: ChatCodeHighlighter
    @Binding var follow: AgentChatFollowState
    let jumpTrigger: Int
    @Binding var undo: AgentChatUndo?
    @Binding var redoing: Bool

    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    func makeNSView(context: Context) -> NSScrollView {
        let scrollView = NSScrollView()
        scrollView.drawsBackground = false
        scrollView.borderType = .noBorder
        scrollView.hasVerticalScroller = true
        scrollView.hasHorizontalScroller = false
        scrollView.autohidesScrollers = true
        scrollView.contentView.postsBoundsChangedNotifications = true

        let tableView = VirtualTranscriptTableView()
        tableView.backgroundColor = .clear
        tableView.headerView = nil
        tableView.intercellSpacing = .zero
        tableView.selectionHighlightStyle = .none
        tableView.allowsEmptySelection = true
        tableView.allowsMultipleSelection = false
        tableView.usesAutomaticRowHeights = false
        tableView.style = .plain
        tableView.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        tableView.floatsGroupRows = false
        tableView.focusRingType = .none

        let column = NSTableColumn(identifier: Coordinator.columnId)
        column.resizingMask = .autoresizingMask
        tableView.addTableColumn(column)

        tableView.dataSource = context.coordinator
        tableView.delegate = context.coordinator

        scrollView.documentView = tableView
        context.coordinator.attach(scrollView: scrollView, tableView: tableView)
        context.coordinator.apply(parent: self, initial: true)
        return scrollView
    }

    func updateNSView(_ scrollView: NSScrollView, context: Context) {
        context.coordinator.apply(parent: self, initial: false)
    }

    static func dismantleNSView(_ scrollView: NSScrollView, coordinator: Coordinator) {
        coordinator.teardown()
    }

    @MainActor
    final class Coordinator: NSObject, NSTableViewDataSource, NSTableViewDelegate {
        static let columnId = NSUserInterfaceItemIdentifier("AgentChatVirtualColumn")
        static let cellId = NSUserInterfaceItemIdentifier("AgentChatVirtualCell")

        var parent: AgentChatVirtualTranscriptRepresentable
        private weak var scrollView: NSScrollView?
        private weak var tableView: VirtualTranscriptTableView?
        private var displayItems: [AgentChatDisplayItem] = []
        private var indexById: [String: Int] = [:]
        private var observers: [NSObjectProtocol] = []
        private var lastJumpTrigger = 0
        private var lastFollowKey = -1
        private var lastContextKey: ContextKey?
        private var lastColumnWidth: CGFloat = AgentChatTheme.transcriptWidth
        private var historyPaging = AgentChatHistoryPaging()
        private var historyTask: Task<Void, Never>?
        private var pendingHeightUpdates: [String: CGFloat] = [:]
        private var heightFlushScheduled = false

        @MainActor
        private struct ContextKey: Equatable {
            let agentName: String
            let projectRoot: String?
            let agentNames: [String: String]
            let deliveries: [String: ConversationDelivery]
            let turn: ConversationTurn?
            let runningReviewId: String?
            let rewindIsRunning: Bool?
            let rewindEnabled: Bool?
            let forkEnabled: Bool?
            let firstUserItemId: String?

            init(_ parent: AgentChatVirtualTranscriptRepresentable) {
                self.agentName = parent.context.agentName
                self.projectRoot = parent.context.projectRoot
                self.agentNames = parent.context.agentNames
                self.deliveries = parent.context.deliveriesByMessage
                self.turn = parent.context.turn
                self.runningReviewId = parent.context.runningReviewId
                self.rewindIsRunning = parent.context.rewind?.snapshot?.isRunning
                self.rewindEnabled = parent.context.rewind?.snapshot?.capabilities.rewind
                self.forkEnabled = parent.context.rewind?.snapshot?.capabilities.fork
                self.firstUserItemId = parent.firstUserItemId
            }
        }
        private var scrollToBottomScheduled = false
        private var isApplyingProgrammaticScroll = false
        private var hasDoneInitialBottomPin = false
        private let liveContext = AgentChatTranscriptLiveContext()

        init(parent: AgentChatVirtualTranscriptRepresentable) {
            self.parent = parent
            self.lastJumpTrigger = parent.jumpTrigger
        }

        func attach(scrollView: NSScrollView, tableView: VirtualTranscriptTableView) {
            self.scrollView = scrollView
            self.tableView = tableView
            let nc = NotificationCenter.default
            observers = [
                nc.addObserver(
                    forName: NSScrollView.willStartLiveScrollNotification, object: scrollView, queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.handleScrollBegan() }
                },
                nc.addObserver(
                    forName: NSScrollView.didEndLiveScrollNotification, object: scrollView, queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.handleScrollEnded() }
                },
                nc.addObserver(
                    forName: NSView.boundsDidChangeNotification, object: scrollView.contentView, queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.handleBoundsChanged() }
                },
                nc.addObserver(
                    forName: NSView.frameDidChangeNotification, object: scrollView, queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.handleViewportResized() }
                },
            ]
            scrollView.postsFrameChangedNotifications = true
            parent.disclosureStore.onScopeChanged = { [weak self] scopeId in
                self?.remeasureRows(inScope: scopeId)
            }
        }

        func teardown() {
            for observer in observers { NotificationCenter.default.removeObserver(observer) }
            observers.removeAll()
            historyTask?.cancel()
            historyTask = nil
            parent.disclosureStore.onScopeChanged = nil
        }

        private var effectiveColumnWidth: CGFloat {
            let viewportWidth = scrollView?.contentSize.width ?? lastColumnWidth
            let available = max(200, viewportWidth - AgentChatTheme.space24 * 2)
            return min(AgentChatTheme.transcriptWidth, available)
        }

        private var isDarkAppearance: Bool {
            let match = scrollView?.effectiveAppearance.bestMatch(from: [.darkAqua, .aqua])
            return match != .aqua
        }

        private func geometryKey(for item: AgentChatDisplayItem, width: CGFloat, stage: UInt8 = 0) -> AgentChatRowGeometryKey {
            AgentChatRowGeometryKey(
                itemId: item.id,
                itemRevision: item.revision,
                disclosureRevision: parent.disclosureStore.revision(for: item.disclosureScopeId),
                columnWidth: width,
                fontScale: 1.0,
                isDark: isDarkAppearance,
                renderStage: stage)
        }

        func apply(parent: AgentChatVirtualTranscriptRepresentable, initial: Bool) {
            let oldItems = self.displayItems
            let oldFollowKey = self.lastFollowKey
            let newContextKey = ContextKey(parent)
            let contextChanged = self.lastContextKey != nil && self.lastContextKey != newContextKey
            let jumped = parent.jumpTrigger != self.lastJumpTrigger
            self.parent = parent
            self.lastJumpTrigger = parent.jumpTrigger
            self.lastFollowKey = parent.followKey
            self.lastContextKey = newContextKey
            self.liveContext.context = parent.context
            parent.disclosureStore.onScopeChanged = { [weak self] scopeId in
                self?.remeasureRows(inScope: scopeId)
            }

            let newItems = parent.displayItems
            guard let tableView else { return }

            if initial || oldItems.isEmpty {
                setItems(newItems)
                tableView.reloadData()
                if !newItems.isEmpty {
                    hasDoneInitialBottomPin = false
                    scheduleScrollToBottom(force: true)
                }
                return
            }

            // Diff incrementally so streaming or appending never destroys/recreates visible cells.
            if oldItems.count == newItems.count && zip(oldItems, newItems).allSatisfy({ $0.id == $1.id }) {
                setItems(newItems)
                var changedRows: [Int] = []
                for idx in 0..<newItems.count where oldItems[idx].revision != newItems[idx].revision
                    || oldItems[idx].topSpacing != newItems[idx].topSpacing
                    || oldItems[idx].bottomSpacing != newItems[idx].bottomSpacing
                {
                    changedRows.append(idx)
                }
                if contextChanged {
                    let visible = tableView.rows(in: tableView.visibleRect)
                    if visible.length > 0 {
                        for row in visible.location..<(visible.location + visible.length) {
                            reconfigureVisibleRow(at: row)
                        }
                    }
                } else {
                    for row in changedRows { reconfigureVisibleRow(at: row) }
                }
                if jumped || (!changedRows.isEmpty && parent.follow.shouldFollowNewOutput) {
                    scheduleScrollToBottom(force: jumped)
                }
                return
            }

            // Fast path: tail append (new messages/blocks streamed in).
            if newItems.count > oldItems.count
                && zip(oldItems, newItems.prefix(oldItems.count)).allSatisfy({ $0.id == $1.id })
            {
                let oldCount = oldItems.count
                setItems(newItems)
                // Reconfigure any old row whose revision or spacing changed (e.g. an approval card's
                // answering state or the former final row's bottom spacing).
                for idx in 0..<oldCount where oldItems[idx].revision != newItems[idx].revision
                    || oldItems[idx].topSpacing != newItems[idx].topSpacing
                    || oldItems[idx].bottomSpacing != newItems[idx].bottomSpacing
                {
                    reconfigureVisibleRow(at: idx)
                }
                let inserted = IndexSet(oldCount..<newItems.count)
                NSAnimationContext.runAnimationGroup { ctx in
                    ctx.duration = 0
                    tableView.insertRows(at: inserted, withAnimation: [])
                }
                if jumped || parent.follow.shouldFollowNewOutput {
                    scheduleScrollToBottom(force: jumped)
                }
                return
            }

            // Fast path: head prepend (`loadOlder` history page).
            if newItems.count > oldItems.count {
                let deltaCount = newItems.count - oldItems.count
                if zip(oldItems, newItems.dropFirst(deltaCount)).allSatisfy({ $0.id == $1.id }) {
                    let visible = tableView.rows(in: tableView.visibleRect)
                    let anchorRow = visible.length > 0 ? visible.location : 0
                    let oldAnchorY = (anchorRow < oldItems.count) ? tableView.rect(ofRow: anchorRow).origin.y : 0
                    let offsetWithinAnchor = (scrollView?.contentView.bounds.origin.y ?? 0) - oldAnchorY
                    setItems(newItems)
                    NSAnimationContext.runAnimationGroup { ctx in
                        ctx.duration = 0
                        tableView.insertRows(at: IndexSet(0..<deltaCount), withAnimation: [])
                    }
                    if !parent.follow.shouldFollowNewOutput, let clipView = scrollView?.contentView,
                        anchorRow + deltaCount < newItems.count
                    {
                        let newAnchorY = tableView.rect(ofRow: anchorRow + deltaCount).origin.y
                        setClipOriginY(newAnchorY + offsetWithinAnchor, clipView: clipView)
                    }
                    for idx in 0..<oldItems.count where idx == 0
                        || oldItems[idx].revision != newItems[idx + deltaCount].revision
                        || oldItems[idx].topSpacing != newItems[idx + deltaCount].topSpacing
                        || oldItems[idx].bottomSpacing != newItems[idx + deltaCount].bottomSpacing
                    {
                        reconfigureVisibleRow(at: idx + deltaCount)
                    }
                    return
                }
            }

            // Fallback: structural change (rewind, session switch, compaction reset).
            setItems(newItems)
            tableView.reloadData()
            if jumped || oldFollowKey != parent.followKey, parent.follow.shouldFollowNewOutput {
                scheduleScrollToBottom(force: jumped)
            }
        }

        private func setItems(_ items: [AgentChatDisplayItem]) {
            displayItems = items
            var index: [String: Int] = [:]
            index.reserveCapacity(items.count)
            for (i, item) in items.enumerated() { index[item.id] = i }
            indexById = index
        }

        // MARK: - NSTableViewDataSource & NSTableViewDelegate

        func numberOfRows(in tableView: NSTableView) -> Int {
            displayItems.count
        }

        func tableView(_ tableView: NSTableView, heightOfRow row: Int) -> CGFloat {
            guard displayItems.indices.contains(row) else { return 28 }
            let item = displayItems[row]
            let width = effectiveColumnWidth
            return parent.heightCache.height(for: item, key: geometryKey(for: item, width: width), columnWidth: width)
        }

        func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
            guard displayItems.indices.contains(row) else { return nil }
            let item = displayItems[row]
            let cell = (tableView.makeView(withIdentifier: Self.cellId, owner: self) as? VirtualTranscriptCellView)
                ?? VirtualTranscriptCellView(identifier: Self.cellId)
            configure(cell: cell, with: item, at: row)
            return cell
        }

        func tableView(_ tableView: NSTableView, shouldSelectRow row: Int) -> Bool {
            false
        }

        private func configure(cell: VirtualTranscriptCellView, with item: AgentChatDisplayItem, at row: Int) {
            let columnWidth = effectiveColumnWidth
            let content = makeRowView(for: item)
            let itemId = item.id
            let generation = cell.configure(
                itemId: itemId,
                columnWidth: columnWidth,
                rootView: AnyView(content)
            )
            // Skip synchronous fittingSize measurement when the exact geometry key is already
            // cached (reopen / scroll back over seen rows); `onLayoutHeightChanged` still catches
            // any late async height shifts.
            let key = geometryKey(for: item, width: columnWidth)
            if let cachedHeight = parent.heightCache.exactHeight(for: key) {
                cell.seedReportedHeight(cachedHeight)
            } else {
                let measured = ChatPerf.measure("transcript.measureRow") {
                    cell.measureHeight(forColumnWidth: columnWidth)
                }
                recordMeasuredHeight(measured, forItemId: itemId, atRowHint: row, expectedGeneration: generation, cell: cell)
            }

            // Also watch for post-parse / post-highlight height changes on async Markdown/code rows.
            cell.onLayoutHeightChanged = { [weak self, weak cell] newHeight in
                guard let self, let cell else { return }
                self.recordMeasuredHeight(
                    newHeight, forItemId: itemId, atRowHint: nil, expectedGeneration: generation, cell: cell)
            }
        }

        private func recordMeasuredHeight(
            _ measured: CGFloat, forItemId itemId: String, atRowHint rowHint: Int?,
            expectedGeneration: UInt64, cell: VirtualTranscriptCellView
        ) {
            // Recycle guard: discard stale callbacks if this cell has already been reused.
            guard cell.recycleGeneration == expectedGeneration, cell.boundItemId == itemId else { return }
            let row = rowHint.flatMap { displayItems.indices.contains($0) && displayItems[$0].id == itemId ? $0 : nil }
                ?? indexById[itemId]
            guard let row, displayItems.indices.contains(row) else { return }
            let item = displayItems[row]
            let width = effectiveColumnWidth
            let key = geometryKey(for: item, width: width)
            if let delta = parent.heightCache.record(measuredHeight: measured, for: item, key: key, columnWidth: width) {
                pendingHeightUpdates[itemId, default: 0] += delta
                scheduleHeightFlush()
            }
        }

        private func scheduleHeightFlush() {
            guard !heightFlushScheduled else { return }
            heightFlushScheduled = true
            DispatchQueue.main.async { [weak self] in
                self?.flushHeightUpdates()
            }
        }

        private func flushHeightUpdates() {
            heightFlushScheduled = false
            guard let tableView, let scrollView, !pendingHeightUpdates.isEmpty else { return }
            let updates = pendingHeightUpdates
            pendingHeightUpdates.removeAll()

            let clipView = scrollView.contentView
            let following = parent.follow.shouldFollowNewOutput
            let visible = tableView.rows(in: tableView.visibleRect)
            let anchorRow = (!following && visible.length > 0 && visible.location < displayItems.count) ? visible.location : nil
            let offsetWithinAnchor = anchorRow.map { clipView.bounds.origin.y - tableView.rect(ofRow: $0).origin.y }
            var indexes = IndexSet()

            for (itemId, _) in updates {
                if let row = indexById[itemId], row >= 0 && row < displayItems.count {
                    indexes.insert(row)
                }
            }
            guard !indexes.isEmpty else { return }

            ChatPerf.measure("transcript.noteHeight") {
                NSAnimationContext.runAnimationGroup { ctx in
                    ctx.duration = 0
                    tableView.noteHeightOfRows(withIndexesChanged: indexes)
                }
            }

            if following {
                scrollToBottomNow()
            } else if let anchorRow, let offsetWithinAnchor, anchorRow < displayItems.count,
                indexes.contains(where: { $0 < anchorRow })
            {
                let newAnchorY = tableView.rect(ofRow: anchorRow).origin.y
                setClipOriginY(newAnchorY + offsetWithinAnchor, clipView: clipView)
            }
        }

        private func reconfigureVisibleRow(at row: Int) {
            guard let tableView, displayItems.indices.contains(row) else { return }
            let visible = tableView.rows(in: tableView.visibleRect)
            guard visible.contains(row),
                let cell = tableView.view(atColumn: 0, row: row, makeIfNecessary: false) as? VirtualTranscriptCellView
            else { return }
            configure(cell: cell, with: displayItems[row], at: row)
        }

        private func remeasureRows(inScope scopeId: String) {
            guard let tableView else { return }
            let visible = tableView.rows(in: tableView.visibleRect)
            guard visible.length > 0 else { return }
            for row in visible.location..<(visible.location + visible.length) {
                guard displayItems.indices.contains(row), displayItems[row].disclosureScopeId == scopeId else { continue }
                reconfigureVisibleRow(at: row)
            }
        }

        // MARK: - Scroll, Follow, Resize & Paging

        private func scheduleScrollToBottom(force: Bool) {
            guard force || parent.follow.shouldFollowNewOutput else { return }
            guard !scrollToBottomScheduled else { return }
            scrollToBottomScheduled = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.scrollToBottomScheduled = false
                guard force || self.parent.follow.shouldFollowNewOutput else { return }
                self.scrollToBottomNow()
                // On initial open, visible bottom rows just materialized and recorded exact heights;
                // flush once immediately so the bottom edge is exact on first appearance.
                if !self.hasDoneInitialBottomPin {
                    self.hasDoneInitialBottomPin = true
                    self.flushHeightUpdates()
                    self.scrollToBottomNow()
                }
            }
        }

        private func scrollToBottomNow() {
            guard let scrollView, let docView = scrollView.documentView else { return }
            let clipView = scrollView.contentView
            let maxY = max(0, docView.frame.height - clipView.bounds.height)
            setClipOriginY(maxY, clipView: clipView)
        }

        private func setClipOriginY(_ y: CGFloat, clipView: NSClipView) {
            let clamped = max(0, y)
            guard abs(clipView.bounds.origin.y - clamped) > 0.5 else { return }
            isApplyingProgrammaticScroll = true
            clipView.scroll(to: NSPoint(x: clipView.bounds.origin.x, y: clamped))
            scrollView?.reflectScrolledClipView(clipView)
            isApplyingProgrammaticScroll = false
        }

        private func handleScrollBegan() {
            guard !isApplyingProgrammaticScroll else { return }
            parent.follow.userBeganScrolling()
        }

        private func handleScrollEnded() {
            guard !isApplyingProgrammaticScroll, let distance = distanceFromBottom() else { return }
            checkTopPaging()
            parent.follow.userEndedScrolling(distanceFromBottom: distance)
            if parent.follow.shouldFollowNewOutput { scrollToBottomNow() }
        }

        private func handleBoundsChanged() {
            guard !isApplyingProgrammaticScroll, let distance = distanceFromBottom() else { return }
            checkTopPaging()
            if parent.follow.resumes(atDistanceFromBottom: distance) {
                parent.follow.jumpToLatest()
            }
        }

        private func handleViewportResized() {
            guard let tableView else { return }
            let newWidth = effectiveColumnWidth
            let widthChanged = abs(newWidth - lastColumnWidth) > 0.5
            if widthChanged {
                lastColumnWidth = newWidth
                let visible = tableView.rows(in: tableView.visibleRect)
                if visible.length > 0 {
                    for row in visible.location..<(visible.location + visible.length) {
                        reconfigureVisibleRow(at: row)
                    }
                }
                if !displayItems.isEmpty {
                    NSAnimationContext.runAnimationGroup { ctx in
                        ctx.duration = 0
                        tableView.noteHeightOfRows(withIndexesChanged: IndexSet(0..<displayItems.count))
                    }
                }
            }
            if parent.follow.shouldFollowNewOutput {
                scrollToBottomNow()
            }
        }

        private func distanceFromBottom() -> CGFloat? {
            guard let scrollView, let docView = scrollView.documentView else { return nil }
            let viewportHeight = scrollView.contentView.bounds.height
            guard viewportHeight > 0 else { return nil }
            return AgentChatFollowState.distanceFromBottom(
                contentHeight: docView.frame.height,
                viewportHeight: viewportHeight,
                offsetY: scrollView.contentView.bounds.origin.y)
        }

        private func checkTopPaging() {
            guard let scrollView, let loadOlder = parent.loadOlder else { return }
            let offsetY = scrollView.contentView.bounds.origin.y
            let viewportHeight = scrollView.contentView.bounds.height
            let contentHeight = scrollView.documentView?.frame.height ?? 0
            let atTop = viewportHeight > 0 && offsetY <= 8
            guard let cursor = historyPaging.request(
                atTop: atTop && (!parent.follow.isFollowing || contentHeight <= viewportHeight),
                cursor: parent.historyCursor)
            else { return }
            historyTask?.cancel()
            historyTask = Task { [weak self] in
                _ = await loadOlder(cursor)
                guard !Task.isCancelled else { return }
                self?.historyPaging.finish()
                self?.historyTask = nil
            }
        }

        // MARK: - Cell Content Factory

        private func makeRowView(for item: AgentChatDisplayItem) -> some View {
            let context = parent.context
            let disclosure = parent.disclosureStore.binding(
                for: item.disclosureScopeId, onChange: context.onToolDisclosureChange)
            let live = self.liveContext
            let undo = parent.$undo
            let redoing = parent.$redoing
            return VirtualTranscriptRowContent(
                item: item,
                context: context,
                firstUserItemId: parent.firstUserItemId,
                allItems: parent.allItems,
                answering: parent.answering,
                canAct: parent.canAct,
                onDecide: parent.onDecide,
                onRetry: parent.onRetry,
                onSignIn: parent.onSignIn,
                onRewind: { target, option in
                    Self.performRewind(target, option, live: live, undo: undo)
                },
                onRedo: {
                    Self.performRedo(live: live, undo: undo, redoing: redoing)
                },
                onFork: { fork in
                    Self.performFork(fork, live: live)
                }
            )
            .padding(.top, item.topSpacing)
            .padding(.bottom, item.bottomSpacing)
            .environment(\.chatMarkdownStyle, .agentChat)
            .environment(\.chatCodeHighlighter, parent.codeHighlighter)
            .environment(\.agentChatToolDisclosure, disclosure)
        }

        private static func performRewind(
            _ item: ConversationItem, _ option: AgentChatRewindMenu.Option,
            live: AgentChatTranscriptLiveContext, undo: Binding<AgentChatUndo?>
        ) {
            guard let actions = live.context?.rewind, let snapshot = actions.snapshot else { return }
            let text: String
            if case .userMessage(let message) = item.body { text = message } else { text = "" }
            let undone = AgentChatUndo.after(undoing: item.id, with: option, snapshot: snapshot)
            Task {
                guard await actions.perform(.rewind(itemId: item.id, optionId: option.id)) != nil else { return }
                if undone != nil { undo.wrappedValue = undone }
                if AgentChatRewindMenu.restoresDraft(option), undone == nil { actions.restoreDraft(text) }
                AgentChatAnnouncer.post(AgentChatRewindMenu.announcement(option, undo: undone))
            }
        }

        private static func performRedo(
            live: AgentChatTranscriptLiveContext, undo: Binding<AgentChatUndo?>, redoing: Binding<Bool>
        ) {
            guard !redoing.wrappedValue, let actions = live.context?.rewind else { return }
            redoing.wrappedValue = true
            Task {
                defer { redoing.wrappedValue = false }
                guard await actions.perform(.redo) != nil else { return }
                undo.wrappedValue = nil
                AgentChatAnnouncer.post(AgentChatUndo.redoneAnnouncement)
            }
        }

        private static func performFork(_ fork: AgentChatForkFromHere, live: AgentChatTranscriptLiveContext) {
            guard let actions = live.context?.rewind, let open = actions.openAgent else { return }
            Task {
                guard let agentId = await AgentChatCommands.forkFromHere(fork, perform: actions.perform) else { return }
                open(agentId)
                AgentChatAnnouncer.post(AgentChatForkFromHere.announcement)
            }
        }
    }
}

/// Custom `NSTableView` that never steals keyboard focus from the composer yet lets selectable
/// text views, buttons, and menus inside hosted cells receive mouse/selection/click events.
final class VirtualTranscriptTableView: NSTableView {
    override var acceptsFirstResponder: Bool { false }

    override func validateProposedFirstResponder(_ responder: NSResponder, for event: NSEvent?) -> Bool {
        true
    }

    // Accessibility stays virtualized too. NSTableView's own accessibility answers with a row for
    // every row and builds that row's cell when a client asks for its children, so one walk of
    // the tree (VoiceOver, an XCUITest query) hosted and measured every item of a long chat on
    // the main thread: 800 SwiftUI cells, stalling the app for 15-20 s per query. Clients see
    // the rows on screen instead, flattened to their content, the way the cells are on screen.
    override func accessibilityRole() -> NSAccessibility.Role? { .list }

    override func accessibilityChildren() -> [Any]? {
        let visible = rows(in: visibleRect)
        guard visible.length > 0 else { return [] }
        let cells = (visible.location..<(visible.location + visible.length)).compactMap {
            view(atColumn: 0, row: $0, makeIfNecessary: false)
        }
        return NSAccessibility.unignoredChildren(from: cells)
    }

    override func accessibilityRows() -> [any NSAccessibilityRow]? { nil }

    override func accessibilityVisibleRows() -> [any NSAccessibilityRow]? { nil }
}

/// Recycled cell view hosting one SwiftUI display item in the centered transcript column.
/// Tracks `recycleGeneration` + `boundItemId` so stale async callbacks from an earlier row cannot
/// update height or paint onto a recycled row.
final class VirtualTranscriptCellView: NSTableCellView {
    private(set) var recycleGeneration: UInt64 = 0
    private(set) var boundItemId: String?
    var onLayoutHeightChanged: ((CGFloat) -> Void)?

    private var columnWidth: CGFloat = AgentChatTheme.transcriptWidth
    private var lastReportedHeight: CGFloat = 0
    private let hostingView: NSHostingView<AnyView>

    init(identifier: NSUserInterfaceItemIdentifier) {
        self.hostingView = NSHostingView(rootView: AnyView(EmptyView()))
        super.init(frame: .zero)
        self.identifier = identifier
        self.translatesAutoresizingMaskIntoConstraints = true
        self.autoresizesSubviews = false
        hostingView.translatesAutoresizingMaskIntoConstraints = true
        addSubview(hostingView)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }

    override func prepareForReuse() {
        super.prepareForReuse()
        recycleGeneration &+= 1
        boundItemId = nil
        onLayoutHeightChanged = nil
        lastReportedHeight = 0
    }

    /// Binds this recycled cell to `itemId`. Changing `itemId` bumps `recycleGeneration` and resets
    /// SwiftUI view identity (`.id`) so `@State` and `.task`s from the previous row are discarded;
    /// updating the same `itemId` in place preserves SwiftUI identity and text selection.
    @discardableResult
    func configure(itemId: String, columnWidth: CGFloat, rootView: AnyView) -> UInt64 {
        let switched = boundItemId != itemId
        if switched {
            recycleGeneration &+= 1
            boundItemId = itemId
            lastReportedHeight = 0
        }
        self.columnWidth = columnWidth
        let identified = AnyView(
            rootView
                .frame(width: columnWidth, alignment: .leading)
                .id("\(itemId)#\(recycleGeneration)")
        )
        hostingView.rootView = identified
        layoutHostingView()
        return recycleGeneration
    }

    func seedReportedHeight(_ height: CGFloat) {
        lastReportedHeight = height
    }

    func measureHeight(forColumnWidth width: CGFloat) -> CGFloat {
        columnWidth = width
        layoutHostingView()
        hostingView.layoutSubtreeIfNeeded()
        let fitted = hostingView.fittingSize.height
        let height = max(1, ceil(fitted))
        lastReportedHeight = height
        return height
    }

    override func layout() {
        super.layout()
        layoutHostingView()
        let fitted = max(1, ceil(hostingView.fittingSize.height))
        if lastReportedHeight > 0, abs(fitted - lastReportedHeight) > 0.5 {
            lastReportedHeight = fitted
            onLayoutHeightChanged?(fitted)
        }
    }

    private func layoutHostingView() {
        let x = max(AgentChatTheme.space24, floor((bounds.width - columnWidth) / 2))
        let height = max(bounds.height, hostingView.fittingSize.height)
        let target = NSRect(x: x, y: 0, width: columnWidth, height: height)
        if hostingView.frame != target {
            hostingView.frame = target
        }
    }
}

/// Renders one `AgentChatDisplayItem` inside a virtualized cell.
private struct VirtualTranscriptRowContent: View {
    let item: AgentChatDisplayItem
    let context: AgentChatTranscriptContext
    let firstUserItemId: String?
    let allItems: [ConversationItem]
    let answering: Set<String>
    let canAct: Bool
    let onDecide: ((ConversationRequest, ConversationDecision) -> Void)?
    let onRetry: (() -> Void)?
    let onSignIn: (() -> Void)?
    let onRewind: (ConversationItem, AgentChatRewindMenu.Option) -> Void
    let onRedo: () -> Void
    let onFork: (AgentChatForkFromHere) -> Void

    var body: some View {
        switch item.kind {
        case .user(let userItem):
            let rewind = context.rewind.flatMap {
                AgentChatRewindMenu(item: userItem, snapshot: $0.snapshot, agentName: context.agentName)
            }
            let fork: AgentChatForkFromHere? = {
                guard let actions = context.rewind, actions.openAgent != nil else { return nil }
                return AgentChatForkFromHere(item: userItem, firstUserItemId: firstUserItemId, snapshot: actions.snapshot)
            }()
            AgentChatUserBubble(
                item: userItem,
                delivery: context.deliveriesByMessage[userItem.id],
                fetchAttachment: context.fetchAttachment,
                rewind: rewind, onRewind: { onRewind(userItem, $0) },
                forkFromHere: fork, onFork: onFork)
        case .agentBlock(_, let block):
            AgentChatBlockView(block: block, context: context)
                .frame(maxWidth: .infinity, alignment: .leading)
        case .markdownChunk(_, _, _, let segments, let fullText, let showCopyFooter):
            VStack(alignment: .leading, spacing: 0) {
                ChatMarkdownSegmentsView(
                    segments: segments, sourceText: fullText, agentNames: context.agentNames
                )
                if showCopyFooter {
                    AgentChatCopyButton(text: fullText, revealed: false)
                        .padding(.top, AgentChatTheme.space4)
                }
            }
            .padding(.vertical, 7)
            .frame(maxWidth: .infinity, alignment: .leading)
        case .compaction(let item):
            AgentChatCompactionDivider(item: item)
        case .undo(let undo, let disabled):
            HStack(spacing: 6) {
                Image(systemName: "arrow.uturn.backward").font(.system(size: 12)).accessibilityHidden(true)
                Text(undo.label)
                Text("·").accessibilityHidden(true)
                Button("Redo", action: onRedo)
                    .buttonStyle(.plain)
                    .foregroundStyle(AgentChatTheme.accentText)
                    .disabled(disabled)
            }
            .font(AgentChatTheme.smallFont)
            .foregroundStyle(AgentChatTheme.textTertiary)
            .frame(maxWidth: .infinity, alignment: .leading)
            .accessibilityElement(children: .contain)
        case .request(let request):
            AgentChatRequestCard(
                request: request, items: allItems,
                isAnswering: answering.contains(request.id), canAct: canAct,
                fetchPlan: context.fetchPlan, confirming: context.confirming, isInTable: true, onDecide: { onDecide?(request, $0) })
        case .working(let agentName):
            AgentChatWorkingIndicator(agentName: agentName)
        case .compacting(let agentName, let compacting):
            AgentChatCompactionRow(
                agentName: agentName, sinceMs: compacting.sinceMs, contextUsed: compacting.contextUsed)
        case .banner(let banner):
            AgentChatBannerView(
                banner: banner, agentName: context.agentName,
                onRetry: onRetry, onSignIn: onSignIn)
        }
    }
}

#endif
