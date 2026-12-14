import SwiftUI
import Accessibility
#if os(iOS)
import UIKit
#else
import AppKit
#endif

/// Native, selectable Markdown with the same hierarchy on phone and desktop.
struct ChatMarkdownView: View, Equatable {
    let text: String
    var agentNames: [String: String] = [:]
    @Environment(\.chatMarkdownStyle) private var style
    @State private var document: StyledDocument?
    /// A document already in `ChatMarkdownDocumentCache` / `ChatMarkdownStyledCache`. Not observed:
    /// filling it during `body` does not invalidate the view.
    @State private var cached = CachedDocument()
    @State private var requestedImages: Set<URL> = []

    fileprivate struct StyledDocument {
        let blocks: [ChatMarkdownBlock]
        let segments: [ChatMarkdownSegment]
        let inlineContent: [String: AttributedString]
        let proseRuns: [Int: AttributedString]
        let scopedNames: [String: String]
        let styleKey: String?
    }
    private final class CachedDocument {
        var input: Input?
        var styleKey: String?
        var document: StyledDocument?
    }

    #if DEBUG
    /// Preference capture is only needed by render-preview XCTests, never during interactive runs.
    private static let capturesRenderedDocument =
        ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] != nil
    #endif

    private var scopedNames: [String: String] {
        ChatAgentNameDisplay.scopedRoster(for: text, from: agentNames)
    }

    /// The parsed and styled document for this text: this view's own parse, or one any view made
    /// before, so a reply drawn again shows its Markdown in its first frame with zero re-styling.
    private var scopedDocument: StyledDocument? {
        let scoped = scopedNames
        if let document, document.scopedNames == scoped, document.styleKey == style.cacheKey { return document }
        let input = Input(text: text, scopedNames: scoped)
        if cached.input == input, cached.styleKey == style.cacheKey, let doc = cached.document { return doc }
        if let styleKey = style.cacheKey,
            let shared = ChatMarkdownStyledCache.shared.document(for: text, scopedNames: scoped, styleKey: styleKey)
        {
            cached.input = input
            cached.styleKey = styleKey
            cached.document = shared
            return shared
        }
        guard let prepared = ChatMarkdownDocumentCache.shared.document(for: text, agentNames: scoped) else { return nil }
        let styled = buildStyled(prepared, scopedNames: scoped)
        cached.input = input
        cached.styleKey = style.cacheKey
        cached.document = styled
        return styled
    }

    private func buildStyled(_ prepared: ChatMarkdownDocument, scopedNames: [String: String]) -> StyledDocument {
        let styled = ChatPerf.measure("markdown.styleInline") {
            let styledInlines = prepared.inlineContent.mapValues(styledInline)
            var proseRuns: [Int: AttributedString] = [:]
            for (index, segment) in prepared.segments.enumerated() {
                if case .prose(let run) = segment {
                    proseRuns[index] = buildProse(run, inlineContent: styledInlines)
                }
            }
            return StyledDocument(
                blocks: prepared.blocks, segments: prepared.segments, inlineContent: styledInlines,
                proseRuns: proseRuns, scopedNames: scopedNames, styleKey: style.cacheKey)
        }
        if let styleKey = style.cacheKey {
            ChatMarkdownStyledCache.shared.store(styled, for: text, scopedNames: scopedNames, styleKey: styleKey)
        }
        return styled
    }

    private struct Input: Hashable { let text: String; let scopedNames: [String: String] }
    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        ChatPerf.measure("ChatMarkdownView.==") {
            lhs.text == rhs.text
                && ChatAgentNameDisplay.scopedRoster(for: lhs.text, from: lhs.agentNames)
                    == ChatAgentNameDisplay.scopedRoster(for: rhs.text, from: rhs.agentNames)
        }
    }
    var body: some View {
        let _ = ChatPerf.event("ChatMarkdownView.body")
        let scoped = scopedNames
        let taskInput = Input(text: text, scopedNames: scoped)
        Group {
            if let scopedDocument {
                blocksView(scopedDocument)
                #if DEBUG
                    .modifier(ChatMarkdownRenderedPreference(
                        enabled: Self.capturesRenderedDocument,
                        blocks: scopedDocument.blocks,
                        inlineContent: scopedDocument.inlineContent))
                #endif
            } else {
                selectable(text)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: taskInput) {
            let source = taskInput.text
            let names = taskInput.scopedNames
            // Drawn from the shared cache already: nothing to parse.
            if cached.input == taskInput, cached.styleKey == style.cacheKey, cached.document != nil { return }
            let parser = Task.detached(priority: .userInitiated) {
                await ChatMarkdownPreparation.shared.prepare(source, agentNames: names)
            }
            let prepared = await withTaskCancellationHandler {
                await parser.value
            } onCancel: {
                parser.cancel()
            }
            guard !Task.isCancelled else { return }
            let styled = buildStyled(prepared, scopedNames: names)
            cached.input = taskInput
            cached.styleKey = style.cacheKey
            cached.document = styled
            document = styled
        }
    }
    private func blocksView(_ doc: StyledDocument) -> some View {
        VStack(alignment: .leading, spacing: Self.blockSpacing) {
            ForEach(Array(doc.segments.enumerated()), id: \.offset) { index, segment in
                switch segment {
                case .prose(let run): proseView(run, prebuilt: doc.proseRuns[index])
                case .standalone(let block): blockView(block)
                }
            }
        }
    }
    private func blocksView(_ blocks: [ChatMarkdownBlock]) -> some View {
        VStack(alignment: .leading, spacing: Self.blockSpacing) {
            ForEach(Array(ChatMarkdown.segments(blocks).enumerated()), id: \.offset) { _, segment in
                switch segment {
                case .prose(let run): proseView(run, prebuilt: nil)
                case .standalone(let block): blockView(block)
                }
            }
        }
    }
    private static let blockSpacing: CGFloat = 14
    private static let headingSpacing: CGFloat = 6
    /// Paragraphs and headings in one selectable `Text`. `Text` ignores paragraph spacing, so
    /// an empty line in a small font stands in for the gap the stack puts between blocks. Line
    /// spacing falls on both sides of that line; with the agent chat's wide line spacing the
    /// gap ends up a little larger than the stack's.
    private func proseView(_ run: [ChatMarkdownBlock], prebuilt: AttributedString? = nil) -> some View {
        let lineSpacing = style.lineSpacing ?? 5
        let content = prebuilt ?? buildProse(run, inlineContent: scopedDocument?.inlineContent ?? [:])
        var startsWithHeading = false
        if case .heading = run.first { startsWithHeading = true }
        return Text(content).font(bodyFont).lineSpacing(lineSpacing).textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
            .padding(.top, startsWithHeading ? Self.headingSpacing : 0)
    }
    private func buildProse(
        _ run: [ChatMarkdownBlock], inlineContent: [String: AttributedString]
    ) -> AttributedString {
        let lineSpacing = style.lineSpacing ?? 5
        var content = AttributedString()
        for (index, block) in run.enumerated() {
            if index > 0 {
                var gap = Self.blockSpacing - 2 * lineSpacing
                if case .heading = block { gap += Self.headingSpacing }
                var spacer = AttributedString("\n\n")
                // A line is about 1.2 times its font size tall.
                spacer[spacer.characters.index(after: spacer.startIndex)...][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = .system(size: max(1, gap / 1.2))
                content += spacer
            }
            switch block {
            case .heading(let level, let text):
                var heading = inlineContent[text] ?? AttributedString(text)
                for headingRun in heading.runs where headingRun[AttributeScopes.SwiftUIAttributes.FontAttribute.self] == nil { heading[headingRun.range][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = headingFont(level) }
                heading[heading.startIndex..<heading.endIndex][AttributeScopes.AccessibilityAttributes.HeadingLevelAttribute.self] = Self.headingLevel(level)
                content += heading
            case .paragraph(let text):
                var paragraph = inlineContent[text] ?? AttributedString(text)
                if let color = style.textColor {
                    for paragraphRun in paragraph.runs where paragraphRun[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] == nil { paragraph[paragraphRun.range][AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = color }
                }
                content += paragraph
            default: break
            }
        }
        return content
    }
    private static func headingLevel(_ level: Int) -> AttributeScopes.AccessibilityAttributes.HeadingLevelAttribute.Value {
        switch level { case 1: .h1; case 2: .h2; case 3: .h3; case 4: .h4; case 5: .h5; default: .h6 }
    }
    private func blockView(_ block: ChatMarkdownBlock) -> AnyView {
        switch block {
        case .image(let source, let url):
            let alt = ChatAgentNameDisplay.prose(source, names: agentNames)
            return AnyView(VStack(alignment: .leading, spacing: 8) {
                if requestedImages.contains(url) {
                    AsyncImage(url: url) { phase in
                        switch phase {
                        case .success(let image): image.resizable().scaledToFit().frame(maxHeight: 420).accessibilityLabel(alt.isEmpty ? "Image" : alt)
                        case .failure: Label("Image unavailable", systemImage: "photo").font(.callout).foregroundStyle(.secondary)
                        default: ProgressView().frame(height: 80).frame(maxWidth: .infinity)
                        }
                    }.clipShape(RoundedRectangle(cornerRadius: 12))
                } else {
                    Button { requestedImages.insert(url) } label: {
                        Label("Load image", systemImage: "photo").font(.callout)
                            .frame(maxWidth: .infinity, minHeight: 80)
                            .background(Color.primary.opacity(0.045), in: RoundedRectangle(cornerRadius: 12))
                    }.buttonStyle(.plain)
                        .accessibilityHint("Requests an image from \(url.host ?? "the linked host")")
                    if let host = url.host { Text(host).font(.caption).foregroundStyle(.secondary) }
                }
                if !alt.isEmpty { Text(alt).font(.caption).foregroundStyle(.secondary).textSelection(.enabled) }
                Link("Open image", destination: url).font(.caption)
            })
        case .paragraph, .heading: return AnyView(proseView([block]))
        case .listItem(let depth, let marker, let checked, let text):
            return AnyView(HStack(alignment: .firstTextBaseline, spacing: 10) {
                Group {
                    if let checked { Image(systemName: checked ? "checkmark.square.fill" : "square").accessibilityLabel(checked ? "Completed" : "Unchecked") }
                    else { Text(marker).monospacedDigit().accessibilityHidden(true) }
                }.font(bodyFont).foregroundStyle(.secondary).frame(minWidth: 20, alignment: .trailing)
                selectable(text)
            }.padding(.leading, CGFloat(depth) * 18))
        case .listContinuation(let depth, let blocks):
            return AnyView(blocksView(blocks).padding(.leading, CGFloat(depth) * 18 + 12))
        case .quote(let blocks):
            return AnyView(HStack(alignment: .top, spacing: 14) {
                RoundedRectangle(cornerRadius: 2).fill(Color.secondary.opacity(0.35)).frame(width: 3)
                blocksView(blocks).foregroundStyle(.secondary).padding(.vertical, 4)
            }.fixedSize(horizontal: false, vertical: true))
        case .code(let language, let text): return AnyView(ChatMarkdownCodeView(language: language, code: text))
        case .rule: return AnyView(Divider().padding(.vertical, 6))
        case .table(let headers, let alignments, let rows):
            return AnyView(ScrollView(.horizontal) {
                Grid(horizontalSpacing: 0, verticalSpacing: 0) {
                    tableRow(headers, alignments: alignments, header: true)
                    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                        tableRow(row, alignments: alignments, header: false)
                            .background(Color.primary.opacity(index.isMultiple(of: 2) ? 0.025 : 0), in: Rectangle())
                    }
                }.fixedSize(horizontal: true, vertical: true)
                    .background(Color.primary.opacity(0.025), in: RoundedRectangle(cornerRadius: 10))
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.primary.opacity(0.1), lineWidth: 1) }
            })
        }
    }
    private func tableRow(_ cells: [String], alignments: [ChatTableAlignment], header: Bool) -> some View {
        GridRow {
            ForEach(Array(cells.enumerated()), id: \.offset) { index, cell in
                ChatMarkdownTableCellLayout {
                    Text(inline(cell)).font(bodyFont).fontWeight(header ? .semibold : .regular)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: alignment(alignments[index]))
                }
                    .frame(maxHeight: .infinity, alignment: .top)
                    .padding(.horizontal, 14).padding(.vertical, 10)
                    .background(Color.primary.opacity(header ? 0.055 : 0), in: Rectangle())
                    .overlay(alignment: .bottom) { Rectangle().fill(Color.primary.opacity(0.08)).frame(height: 0.5) }
                    .gridColumnAlignment(horizontalAlignment(alignments[index]))
            }
        }
    }
    private func alignment(_ value: ChatTableAlignment) -> Alignment { switch value { case .leading: .leading; case .center: .center; case .trailing: .trailing } }
    private func horizontalAlignment(_ value: ChatTableAlignment) -> HorizontalAlignment { switch value { case .leading: .leading; case .center: .center; case .trailing: .trailing } }
    private func selectable(_ text: String) -> some View {
        Text(inline(text)).font(bodyFont).lineSpacing(style.lineSpacing ?? 5).textSelection(.enabled)
            .chatMarkdownForeground(style.textColor)
            .frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
    }
    private var bodyFont: Font {
        if let font = style.bodyFont { return font }
        #if os(iOS)
        return .body
        #else
        return .system(size: 15)
        #endif
    }
    private func headingFont(_ level: Int) -> Font {
        switch level { case 1: .title2.weight(.bold); case 2: .title3.weight(.semibold); default: .headline }
    }
    private func inline(_ text: String) -> AttributedString {
        scopedDocument?.inlineContent[text] ?? AttributedString(text)
    }
    private func styledInline(_ content: AttributedString) -> AttributedString {
        var result = content
        for run in result.runs {
            if run[AttributeScopes.FoundationAttributes.InlinePresentationIntentAttribute.self]?.contains(.code) == true {
                result[run.range][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = style.inlineCodeFont ?? .system(.callout, design: .monospaced)
                result[run.range][AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = style.inlineCodeBackground ?? Color.primary.opacity(0.075)
            }
            if let linkColor = style.linkColor, run[AttributeScopes.FoundationAttributes.LinkAttribute.self] != nil {
                result[run.range][AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = linkColor
            }
            if let url = run[AttributeScopes.FoundationAttributes.LinkAttribute.self], !["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") { result[run.range][AttributeScopes.FoundationAttributes.LinkAttribute.self] = nil }
        }
        return result
    }
}

#if DEBUG
private struct ChatMarkdownRenderedPreference: ViewModifier {
    let enabled: Bool
    let blocks: [ChatMarkdownBlock]
    let inlineContent: [String: AttributedString]

    func body(content: Content) -> some View {
        if enabled {
            content.preference(
                key: ChatMarkdownRenderedDocumentKey.self,
                value: [ChatMarkdownRenderedDocument(blocks: blocks, inlineContent: inlineContent)])
        } else {
            content
        }
    }
}

// Hosted captures observe the prepared hierarchy once it replaces the raw-text fallback.
nonisolated struct ChatMarkdownRenderedDocument: Equatable {
    let blocks: [ChatMarkdownBlock]
    let inlineContent: [String: AttributedString]
}

nonisolated struct ChatMarkdownRenderedDocumentKey: PreferenceKey {
    static var defaultValue: [ChatMarkdownRenderedDocument] { [] }

    static func reduce(value: inout [ChatMarkdownRenderedDocument], nextValue: () -> [ChatMarkdownRenderedDocument]) {
        value.append(contentsOf: nextValue())
    }
}
#endif

/// Main-actor LRU cache of styled Markdown documents + pre-assembled prose runs so reopening a chat
/// or recycling a virtual cell skips inline styling and `AttributedString` concatenation.
@MainActor
private final class ChatMarkdownStyledCache {
    static let shared = ChatMarkdownStyledCache()
    nonisolated static let defaultCostLimit = 1_000_000

    private struct Key: Hashable {
        let source: String
        let scopedNames: [String: String]
        let styleKey: String
    }

    private let costLimit: Int
    private var entries: [Key: (document: ChatMarkdownView.StyledDocument, used: UInt64)] = [:]
    private var clock: UInt64 = 0
    private var cost = 0

    init(costLimit: Int = ChatMarkdownStyledCache.defaultCostLimit) {
        self.costLimit = max(1, costLimit)
    }

    func document(for source: String, scopedNames: [String: String], styleKey: String) -> ChatMarkdownView.StyledDocument? {
        let key = Key(source: source, scopedNames: scopedNames, styleKey: styleKey)
        guard let entry = entries[key] else { return nil }
        clock += 1
        entries[key] = (entry.document, clock)
        ChatPerf.event("markdown.styledCacheHit")
        return entry.document
    }

    func store(_ document: ChatMarkdownView.StyledDocument, for source: String, scopedNames: [String: String], styleKey: String) {
        let key = Key(source: source, scopedNames: scopedNames, styleKey: styleKey)
        clock += 1
        if entries.updateValue((document, clock), forKey: key) == nil { cost += max(1, source.utf8.count) }
        guard cost > costLimit else { return }
        for (old, _) in entries.sorted(by: { $0.value.used < $1.value.used }) where cost > costLimit * 3 / 4 {
            guard old != key else { continue }
            entries[old] = nil
            cost -= max(1, old.source.utf8.count)
        }
    }
}

private struct ChatMarkdownTableCellLayout: Layout {
    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let cell = subviews[0]
        let width = min(280, max(100, proposal.width ?? cell.sizeThatFits(.unspecified).width))
        // Grid can ask for the ideal size with no width. Measure height at the capped
        // width so wrapping during placement doesn't spill outside the measured row.
        let size = cell.sizeThatFits(ProposedViewSize(width: width, height: nil))
        return CGSize(width: width, height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews[0].place(at: bounds.origin, anchor: .topLeading,
                          proposal: ProposedViewSize(width: bounds.width, height: nil))
    }
}

/// How a host dresses Markdown: the agent chat (CHAT-3.2) uses its design tokens; every field
/// left nil keeps the standard look the other chats use.
nonisolated struct ChatMarkdownStyle: Sendable {
    var bodyFont: Font?
    var textColor: Color?
    var lineSpacing: CGFloat?
    var linkColor: Color?
    var inlineCodeFont: Font?
    var inlineCodeBackground: Color?
    var codeFont: Font?
    var codeBackground: Color?
    var codeBorder: Color?
    var codeHeaderText: Color?
    var codeText: Color?
    /// The code header's label when the fence names no language.
    var unlabeledCode = "Code"
    /// Stable cache tag for named presets (`"standard"`, `"agentChat"`); nil skips shared style caching.
    var cacheKey: String? = nil

    static let standard: ChatMarkdownStyle = {
        var style = ChatMarkdownStyle()
        style.cacheKey = "standard"
        return style
    }()
}

extension View {
    /// The style's color when it sets one; otherwise the color the view inherits (a quote's
    /// secondary text stays secondary).
    @ViewBuilder
    fileprivate func chatMarkdownForeground(_ color: Color?) -> some View {
        if let color { foregroundStyle(color) } else { self }
    }
}

nonisolated private struct ChatMarkdownStyleKey: EnvironmentKey {
    static let defaultValue = ChatMarkdownStyle.standard
}

extension EnvironmentValues {
    var chatMarkdownStyle: ChatMarkdownStyle {
        get { self[ChatMarkdownStyleKey.self] }
        set { self[ChatMarkdownStyleKey.self] = newValue }
    }
}

/// Colors fenced code for `ChatMarkdownCodeView`. Hosts inject one with
/// `.environment(\.chatCodeHighlighter, ...)` or pass it to the view. Apple agent chats use
/// two-stage Tree-sitter highlighting: tokenize off the main thread, cache token ranges, and
/// construct presentation attributes on the main actor. Returning nil leaves the code plain.
nonisolated struct ChatCodeHighlighter: Sendable {
    let highlight: @MainActor @Sendable (_ code: String, _ language: String) -> AttributedString?
    /// Returns a cached highlight synchronously on the main actor (frame-1 hit), or nil on cache miss.
    let cachedHighlight: @MainActor @Sendable (_ code: String, _ language: String) -> AttributedString?
    /// Runs syntax tokenization off the main actor, caches token ranges, and styles on the main actor.
    let asyncHighlight: @Sendable (_ code: String, _ language: String) async -> AttributedString?

    init(_ highlight: @escaping @MainActor @Sendable (_ code: String, _ language: String) -> AttributedString?) {
        self.highlight = highlight
        self.cachedHighlight = { _, _ in nil }
        self.asyncHighlight = { code, language in
            await MainActor.run { highlight(code, language) }
        }
    }

    init(
        cached: @escaping @MainActor @Sendable (_ code: String, _ language: String) -> AttributedString?,
        async asyncHighlight: @escaping @Sendable (_ code: String, _ language: String) async -> AttributedString?,
        sync highlight: @escaping @MainActor @Sendable (_ code: String, _ language: String) -> AttributedString?
    ) {
        self.highlight = highlight
        self.cachedHighlight = cached
        self.asyncHighlight = asyncHighlight
    }

    /// No highlighting.
    static let plain = ChatCodeHighlighter { _, _ in nil }
}

nonisolated private struct ChatCodeHighlighterKey: EnvironmentKey {
    static let defaultValue = ChatCodeHighlighter.plain
}

extension EnvironmentValues {
    var chatCodeHighlighter: ChatCodeHighlighter {
        get { self[ChatCodeHighlighterKey.self] }
        set { self[ChatCodeHighlighterKey.self] = newValue }
    }
}

struct ChatMarkdownCodeView: View {
    let language: String
    let code: String
    /// Overrides the environment's highlighter.
    var highlighter: ChatCodeHighlighter? = nil
    @Environment(\.chatCodeHighlighter) private var environmentHighlighter
    @Environment(\.chatMarkdownStyle) private var style
    @State private var copied = false
    /// The last highlight, with what it was made from: a streaming block shows plain text until
    /// its new content is highlighted, never an older highlight.
    @State private var highlighted: (input: HighlightInput, text: AttributedString)?
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Text(language.isEmpty ? style.unlabeledCode : language).font(.caption.weight(.medium))
                    .foregroundStyle(style.codeHeaderText ?? Color.secondary)
                Spacer()
                Button {
                    #if os(iOS)
                    UIPasteboard.general.string = code
                    UIAccessibility.post(notification: .announcement, argument: "Code copied")
                    #else
                    NSPasteboard.general.clearContents(); NSPasteboard.general.setString(code, forType: .string)
                    #endif
                    copied = true
                } label: { Label("Copy", systemImage: copied ? "checkmark" : "doc.on.doc").font(.caption) }
                .foregroundStyle(style.codeHeaderText ?? Color.secondary)
                .buttonStyle(.plain).accessibilityLabel(copied ? "Code copied" : "Copy code")
                #if os(iOS)
                .frame(minWidth: 44, minHeight: 44)
                #endif
            }.padding(.horizontal, 14).padding(.vertical, 8)
            Group {
                if let border = style.codeBorder { Rectangle().fill(border).frame(height: 1) } else { Divider().opacity(0.5) }
            }
            ScrollView(.horizontal) {
                Text(highlightedText).font(style.codeFont ?? .system(.callout, design: .monospaced)).lineSpacing(4)
                    .chatMarkdownForeground(style.codeText)
                    .textSelection(.enabled).fixedSize(horizontal: true, vertical: true)
                    .padding(14).frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .background(style.codeBackground ?? Color.primary.opacity(0.045), in: RoundedRectangle(cornerRadius: 12))
        .overlay { RoundedRectangle(cornerRadius: 12).stroke(style.codeBorder ?? Color.primary.opacity(0.09), lineWidth: 1) }
        .onChange(of: code) { _, _ in copied = false }
        // The check mark stays two seconds, then the copy icon returns (REQ-CHATUI-011).
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { copied = false }
        }
        .task(id: input) {
            let input = self.input
            let active = highlighter ?? environmentHighlighter
            if let hit = active.cachedHighlight(input.code, input.language) {
                ChatPerf.event("highlight.cacheHit")
                highlighted = (input, hit)
                return
            }
            ChatPerf.event("highlight.cacheMiss")
            let result = await active.asyncHighlight(input.code, input.language)
            guard !Task.isCancelled else { return }
            highlighted = result.map { (input, $0) }
        }
    }

    private var input: HighlightInput { HighlightInput(code: code, language: language) }

    private var highlightedText: AttributedString {
        if let highlighted, highlighted.input == input { return highlighted.text }
        if let hit = (highlighter ?? environmentHighlighter).cachedHighlight(code, language) {
            return hit
        }
        return AttributedString(code)
    }

    private struct HighlightInput: Equatable { let code: String; let language: String }
}

/// Renders a pre-segmented slice of a large Markdown message (used by virtualized display-item
/// chunking for oversized replies and very large tables) using the same inline styling cache as
/// `ChatMarkdownView`.
struct ChatMarkdownSegmentsView: View {
    let segments: [ChatMarkdownSegment]
    let sourceText: String
    var agentNames: [String: String] = [:]
    @Environment(\.chatMarkdownStyle) private var style
    @State private var inlineContent: [String: AttributedString]?

    private var scopedNames: [String: String] {
        ChatAgentNameDisplay.scopedRoster(for: sourceText, from: agentNames)
    }

    private var resolvedInline: [String: AttributedString] {
        if let inlineContent { return inlineContent }
        if let styleKey = style.cacheKey,
            let cached = ChatMarkdownStyledCache.shared.document(
                for: sourceText, scopedNames: scopedNames, styleKey: styleKey)
        {
            return cached.inlineContent
        }
        return [:]
    }

    var body: some View {
        let inlines = resolvedInline
        VStack(alignment: .leading, spacing: 14) {
            ForEach(Array(segments.enumerated()), id: \.offset) { _, segment in
                segmentView(segment, inlines: inlines)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .task(id: sourceText) {
            if let styleKey = style.cacheKey,
                let cached = ChatMarkdownStyledCache.shared.document(
                    for: sourceText, scopedNames: scopedNames, styleKey: styleKey)
            {
                inlineContent = cached.inlineContent
                return
            }
            let source = sourceText
            let names = scopedNames
            let prepared = await Task.detached(priority: .userInitiated) {
                await ChatMarkdownPreparation.shared.prepare(source, agentNames: names)
            }.value
            guard !Task.isCancelled else { return }
            inlineContent = prepared.inlineContent.mapValues(styledInline)
        }
    }

    @ViewBuilder
    private func segmentView(_ segment: ChatMarkdownSegment, inlines: [String: AttributedString]) -> some View {
        switch segment {
        case .prose(let run):
            proseView(run, inlines: inlines)
        case .standalone(let block):
            blockView(block, inlines: inlines)
        }
    }

    private func proseView(_ run: [ChatMarkdownBlock], inlines: [String: AttributedString]) -> some View {
        let lineSpacing = style.lineSpacing ?? 5
        var content = AttributedString()
        for (index, block) in run.enumerated() {
            if index > 0 {
                var gap = CGFloat(14) - 2 * lineSpacing
                if case .heading = block { gap += 6 }
                var spacer = AttributedString("\n\n")
                spacer[spacer.characters.index(after: spacer.startIndex)...][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = .system(size: max(1, gap / 1.2))
                content += spacer
            }
            switch block {
            case .heading(let level, let text):
                var heading = inlines[text] ?? AttributedString(text)
                for r in heading.runs where r[AttributeScopes.SwiftUIAttributes.FontAttribute.self] == nil {
                    heading[r.range][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = headingFont(level)
                }
                content += heading
            case .paragraph(let text):
                var paragraph = inlines[text] ?? AttributedString(text)
                if let color = style.textColor {
                    for r in paragraph.runs where r[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] == nil {
                        paragraph[r.range][AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = color
                    }
                }
                content += paragraph
            default: break
            }
        }
        var startsWithHeading = false
        if case .heading = run.first { startsWithHeading = true }
        return Text(content).font(bodyFont).lineSpacing(lineSpacing).textSelection(.enabled)
            .frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
            .padding(.top, startsWithHeading ? 6 : 0)
    }

    private func blockView(_ block: ChatMarkdownBlock, inlines: [String: AttributedString]) -> AnyView {
        switch block {
        case .code(let language, let code):
            return AnyView(ChatMarkdownCodeView(language: language, code: code))
        case .rule:
            return AnyView(Divider().padding(.vertical, 6))
        case .listItem(let depth, let marker, let checked, let text):
            return AnyView(HStack(alignment: .firstTextBaseline, spacing: 10) {
                Group {
                    if let checked { Image(systemName: checked ? "checkmark.square.fill" : "square") }
                    else { Text(marker).monospacedDigit().accessibilityHidden(true) }
                }.font(bodyFont).foregroundStyle(.secondary).frame(minWidth: 20, alignment: .trailing)
                Text(inlines[text] ?? AttributedString(text)).font(bodyFont).lineSpacing(style.lineSpacing ?? 5)
                    .textSelection(.enabled).chatMarkdownForeground(style.textColor)
                    .frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
            }.padding(.leading, CGFloat(depth) * 18))
        case .listContinuation(let depth, let nested):
            return AnyView(VStack(alignment: .leading, spacing: 10) {
                ForEach(Array(nested.enumerated()), id: \.offset) { _, sub in blockView(sub, inlines: inlines) }
            }.padding(.leading, CGFloat(depth) * 18 + 12))
        case .quote(let nested):
            return AnyView(HStack(alignment: .top, spacing: 14) {
                RoundedRectangle(cornerRadius: 2).fill(Color.secondary.opacity(0.35)).frame(width: 3)
                VStack(alignment: .leading, spacing: 10) {
                    ForEach(Array(nested.enumerated()), id: \.offset) { _, sub in blockView(sub, inlines: inlines) }
                }.foregroundStyle(.secondary).padding(.vertical, 4)
            }.fixedSize(horizontal: false, vertical: true))
        case .table(let headers, let alignments, let rows):
            return AnyView(ScrollView(.horizontal) {
                Grid(horizontalSpacing: 0, verticalSpacing: 0) {
                    tableRow(headers, alignments: alignments, header: true, inlines: inlines)
                    ForEach(Array(rows.enumerated()), id: \.offset) { index, row in
                        tableRow(row, alignments: alignments, header: false, inlines: inlines)
                            .background(Color.primary.opacity(index.isMultiple(of: 2) ? 0.025 : 0), in: Rectangle())
                    }
                }.fixedSize(horizontal: true, vertical: true)
                    .background(Color.primary.opacity(0.025), in: RoundedRectangle(cornerRadius: 10))
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .overlay { RoundedRectangle(cornerRadius: 10).stroke(Color.primary.opacity(0.1), lineWidth: 1) }
            })
        case .paragraph, .heading:
            return AnyView(proseView([block], inlines: inlines))
        case .image(let alt, let url):
            return AnyView(VStack(alignment: .leading, spacing: 6) {
                if !alt.isEmpty { Text(alt).font(.caption).foregroundStyle(.secondary).textSelection(.enabled) }
                Link("Open image", destination: url).font(.caption)
            })
        }
    }

    private func tableRow(
        _ cells: [String], alignments: [ChatTableAlignment], header: Bool, inlines: [String: AttributedString]
    ) -> some View {
        GridRow {
            ForEach(Array(cells.enumerated()), id: \.offset) { index, cell in
                let colAlign = alignments.indices.contains(index) ? alignments[index] : .leading
                ChatMarkdownTableCellLayout {
                    Text(inlines[cell] ?? AttributedString(cell)).font(bodyFont).fontWeight(header ? .semibold : .regular)
                        .textSelection(.enabled)
                        .frame(maxWidth: .infinity, alignment: colAlign == .leading ? .leading : colAlign == .center ? .center : .trailing)
                }
                .frame(maxHeight: .infinity, alignment: .top)
                .padding(.horizontal, 14).padding(.vertical, 10)
                .background(Color.primary.opacity(header ? 0.055 : 0), in: Rectangle())
                .overlay(alignment: .bottom) { Rectangle().fill(Color.primary.opacity(0.08)).frame(height: 0.5) }
                .gridColumnAlignment(colAlign == .leading ? .leading : colAlign == .center ? .center : .trailing)
            }
        }
    }

    private var bodyFont: Font {
        if let font = style.bodyFont { return font }
        #if os(iOS)
        return .body
        #else
        return .system(size: 15)
        #endif
    }

    private func headingFont(_ level: Int) -> Font {
        switch level { case 1: .title2.weight(.bold); case 2: .title3.weight(.semibold); default: .headline }
    }

    private func styledInline(_ content: AttributedString) -> AttributedString {
        var result = content
        for run in result.runs {
            if run[AttributeScopes.FoundationAttributes.InlinePresentationIntentAttribute.self]?.contains(.code) == true {
                result[run.range][AttributeScopes.SwiftUIAttributes.FontAttribute.self] = style.inlineCodeFont ?? .system(.callout, design: .monospaced)
                result[run.range][AttributeScopes.SwiftUIAttributes.BackgroundColorAttribute.self] = style.inlineCodeBackground ?? Color.primary.opacity(0.075)
            }
            if let linkColor = style.linkColor, run[AttributeScopes.FoundationAttributes.LinkAttribute.self] != nil {
                result[run.range][AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = linkColor
            }
            if let url = run[AttributeScopes.FoundationAttributes.LinkAttribute.self], !["http", "https", "mailto"].contains(url.scheme?.lowercased() ?? "") {
                result[run.range][AttributeScopes.FoundationAttributes.LinkAttribute.self] = nil
            }
        }
        return result
    }
}
