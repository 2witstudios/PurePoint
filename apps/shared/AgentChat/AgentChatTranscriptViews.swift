import SwiftUI
import UserNotifications
import ImageIO
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// The agent chat transcript and its cards (CHAT-3.2, CHAT-3.3), shared by macOS, iPad and
// iPhone: user bubbles, agent sections beside the logo, the Thought line, activity groups, code
// blocks, diff, command and subagent cards, the compaction divider, notices and the banners.
// What to draw comes from `AgentChatTranscriptModel.swift`; every color, size and radius from
// `AgentChatTheme`.

/// What the transcript needs from its host besides the items.
struct AgentChatTranscriptContext {
    /// The agent's display name: "Claude", "Codex".
    var agentName: String
    /// Paths inside it are shown relative to it.
    var projectRoot: String? = nil
    /// Its end time also freezes any subagent the daemon left marked as running.
    var turn: ConversationTurn? = nil
    /// Attachment paths belong to the agent's host.
    var showsLocalAttachments = false
    /// Downloads an image from the agent's host using its message id and attachment index.
    var fetchAttachment: ((String, Int) async -> Data?)? = nil
    /// Opens a file in the app's editor ("Open" on diff cards); nil hides "Open" (iPhone, iPad).
    var onOpenFile: ((String) -> Void)? = nil
}

// MARK: - Transcript

/// Every item of the conversation as the transcript draws it.
struct AgentChatTranscriptItems: View {
    let items: [ConversationItem]
    let context: AgentChatTranscriptContext

    var body: some View {
        ForEach(AgentChatTranscriptBuilder.entries(items)) { entry in
            switch entry {
            case .user(let item):
                AgentChatUserBubble(
                    item: item, showsLocalAttachments: context.showsLocalAttachments,
                    fetchAttachment: context.fetchAttachment)
            case .agent(_, let blocks):
                AgentChatAgentSection(blocks: blocks, context: context)
            case .compaction:
                AgentChatCompactionDivider()
            }
        }
        .environment(\.chatMarkdownStyle, .agentChat)
    }
}

extension ChatMarkdownStyle {
    /// The design's assistant text: 15pt at 1.65, accent-light links, inline code on a chip, code
    /// blocks on the code surface (REQ-CHATUI-004, REQ-CHATUI-010).
    static var agentChat: ChatMarkdownStyle {
        var style = ChatMarkdownStyle()
        style.bodyFont = AgentChatTheme.bodyFont
        style.textColor = AgentChatTheme.textBody
        style.lineSpacing = AgentChatTheme.assistantLineHeight - 15
        style.linkColor = AgentChatTheme.accentText
        style.inlineCodeFont = AgentChatTheme.codeFont
        style.inlineCodeBackground = AgentChatTheme.inlineCode
        style.codeFont = AgentChatTheme.codeFont
        style.codeBackground = AgentChatTheme.codeBackground
        style.codeBorder = AgentChatTheme.codeBorder
        style.codeHeaderText = AgentChatTheme.textMuted
        style.codeText = AgentChatTheme.textMono
        style.unlabeledCode = ""
        return style
    }
}

/// The scrolling transcript column. It follows new output while the reader is at the bottom,
/// text growing in place included, stops the moment they scroll up, and offers a jump back to
/// the latest (CHATUI-009, REQ-CHATUI-016). The same behaviour as the Point Guard chat's
/// `PiTranscriptScrollCoordinator`.
struct AgentChatTranscript<Content: View>: View {
    /// Changes whenever the content does (the snapshot's revision).
    var followKey: Int
    var historyCursor: String? = nil
    var loadOlder: ((String) async -> Bool)? = nil
    @ViewBuilder var content: () -> Content
    @State private var follow = AgentChatFollowState()
    @State private var scroller = AgentChatScrollRequester()
    @State private var visible = false
    @State private var historyPaging = AgentChatHistoryPaging()
    @State private var historyTask: Task<Void, Never>?

    private static var bottomID: String { "agent-chat-bottom" }

    var body: some View {
        ScrollViewReader { proxy in
            let tracking = AgentChatFollowTracking(
                follow: $follow, scroller: scroller, requestScroll: { requestScroll(proxy) },
                topChanged: loadHistory)
            ScrollView {
                // Eager on purpose: a LazyVStack re-lays out selectable text on every pass while
                // scrolling, and layout never settles (the Point Guard chat's lesson).
                VStack(alignment: .leading, spacing: AgentChatTheme.space28) {
                    content()
                    Color.clear.frame(height: AgentChatTheme.space16).id(Self.bottomID)
                }
                .agentChatColumn(width: AgentChatTheme.transcriptWidth)
                .padding(.top, AgentChatTheme.space32)
                #if os(iOS)
                .background {
                    if #unavailable(iOS 18.0) {
                        AgentChatLegacyScrollObserver(
                            geometryChanged: tracking.geometryChanged,
                            scrollBegan: tracking.scrollBegan,
                            scrollEnded: tracking.scrollEnded)
                            .accessibilityHidden(true)
                            .allowsHitTesting(false)
                    }
                }
                #endif
            }
            .modifier(tracking)
            .onAppear {
                visible = true
                scroller.reset()
                requestScroll(proxy)
            }
            .onDisappear {
                visible = false
                scroller.reset()
                historyTask?.cancel()
                historyTask = nil
                historyPaging = AgentChatHistoryPaging()
            }
            .onChange(of: followKey) { _, _ in
                scroller.outputChanged()
                requestScroll(proxy)
            }
            .overlay(alignment: .bottom) {
                if follow.showsJumpToLatest {
                    Button {
                        follow.jumpToLatest()
                        scroller.outputChanged()
                        requestScroll(proxy)
                    } label: {
                        Image(systemName: "arrow.down")
                            .font(.system(size: 13, weight: .semibold))
                            .foregroundStyle(AgentChatTheme.textPrimary)
                            .frame(width: 32, height: 32)
                            .background(AgentChatTheme.raised, in: Circle())
                            .overlay(Circle().strokeBorder(AgentChatTheme.borderStrong))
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

    private func loadHistory(atTop: Bool) {
        guard visible, let loadOlder,
            let cursor = historyPaging.request(atTop: atTop, cursor: historyCursor)
        else { return }
        historyTask = Task {
            let prepended = await loadOlder(cursor)
            guard !Task.isCancelled else { return }
            if prepended && !follow.shouldFollowNewOutput { scroller.preservePositionOnNextLayout() }
            historyPaging.finish()
            historyTask = nil
        }
    }

    private func requestScroll(_ proxy: ScrollViewProxy) {
        guard visible, follow.shouldFollowNewOutput else { return }
        scroller.request(canScroll: { visible && follow.shouldFollowNewOutput }) {
            proxy.scrollTo(Self.bottomID, anchor: .bottom)
        }
    }
}

/// Reads the scroll position and the reader's gestures.
private struct AgentChatFollowTracking: ViewModifier {
    @Binding var follow: AgentChatFollowState
    let scroller: AgentChatScrollRequester
    let requestScroll: () -> Void
    let topChanged: (Bool) -> Void

    struct Geometry: Equatable {
        let contentHeight: CGFloat
        let viewportHeight: CGFloat
        let offsetY: CGFloat
        let topInset: CGFloat

        var offsetFromTop: CGFloat { max(0, offsetY + topInset) }
        var atTop: Bool { viewportHeight > 0 && offsetFromTop <= 8 }
        var distanceFromBottom: CGFloat {
            AgentChatFollowState.distanceFromBottom(
                contentHeight: contentHeight, viewportHeight: viewportHeight, offsetY: offsetY)
        }
    }

    func body(content: Content) -> some View {
        if #available(iOS 18.0, macOS 15.0, *) {
            content.modifier(AgentChatModernScrollTracking(tracking: self))
        } else {
            content
        }
    }

    func scrollBegan() {
        scroller.cancel()
        follow.userBeganScrolling()
    }

    func scrollEnded(_ geometry: Geometry) {
        topChanged(geometry.atTop && !follow.isFollowing)
        follow.userEndedScrolling(distanceFromBottom: geometry.distanceFromBottom)
        if follow.shouldFollowNewOutput { requestScroll() }
    }

    func geometryChanged(from old: Geometry?, to geometry: Geometry) -> CGFloat? {
        let restoredOffset = scroller.update(geometry)
        if let restoredOffset, !follow.shouldFollowNewOutput {
            return restoredOffset
        }
        topChanged(geometry.atTop && (!follow.isFollowing || geometry.contentHeight <= geometry.viewportHeight))
        if follow.resumes(atDistanceFromBottom: geometry.distanceFromBottom) { follow.jumpToLatest() }
        // Streaming Markdown can resize after its update. Moving only the offset must not
        // request another scroll.
        if old?.contentHeight != geometry.contentHeight || old?.viewportHeight != geometry.viewportHeight {
            requestScroll()
        }
        return nil
    }
}

@available(iOS 18.0, macOS 15.0, *)
private struct AgentChatModernScrollTracking: ViewModifier {
    let tracking: AgentChatFollowTracking
    @State private var position = ScrollPosition()

    func body(content: Content) -> some View {
        content
            .defaultScrollAnchor(.bottom, for: .initialOffset)
            .scrollPosition($position)
            .onScrollGeometryChange(for: AgentChatFollowTracking.Geometry.self) { geometry in
                AgentChatFollowTracking.Geometry(
                    contentHeight: geometry.contentSize.height, viewportHeight: geometry.containerSize.height,
                    offsetY: geometry.contentOffset.y, topInset: geometry.contentInsets.top)
            } action: { old, geometry in
                if let offset = tracking.geometryChanged(from: old, to: geometry) {
                    position.scrollTo(y: offset)
                }
            }
            .onScrollPhaseChange { oldPhase, phase, context in
                if phase == .tracking || phase == .interacting {
                    tracking.scrollBegan()
                }
                if phase == .idle && oldPhase != .animating {
                    let geometry = context.geometry
                    guard geometry.containerSize.height > 0 else { return }
                    tracking.scrollEnded(AgentChatFollowTracking.Geometry(
                        contentHeight: geometry.contentSize.height,
                        viewportHeight: geometry.containerSize.height, offsetY: geometry.contentOffset.y,
                        topInset: geometry.contentInsets.top))
                }
            }
    }
}

#if os(iOS)
/// iOS 17's SwiftUI scroll view has no scroll geometry or phase callbacks. Observe its native
/// scroll view without replacing the delegate SwiftUI uses for ScrollViewReader.
private struct AgentChatLegacyScrollObserver: UIViewRepresentable {
    typealias Geometry = AgentChatFollowTracking.Geometry
    var geometryChanged: (Geometry?, Geometry) -> CGFloat?
    var scrollBegan: () -> Void
    var scrollEnded: (Geometry) -> Void

    func makeUIView(context: Context) -> Marker { Marker() }

    func updateUIView(_ view: Marker, context: Context) {
        view.geometryChanged = geometryChanged
        view.scrollBegan = scrollBegan
        view.scrollEnded = scrollEnded
        view.connect()
    }

    final class Marker: UIView {
        var geometryChanged: ((Geometry?, Geometry) -> CGFloat?)?
        var scrollBegan: (() -> Void)?
        var scrollEnded: ((Geometry) -> Void)?
        private weak var scrollView: UIScrollView?
        private var observations: [NSKeyValueObservation] = []
        private var lastGeometry: Geometry?
        private var updatePending = false

        override func didMoveToWindow() {
            super.didMoveToWindow()
            connect()
        }

        func connect() {
            var ancestor = window == nil ? nil : superview
            while let view = ancestor, !(view is UIScrollView) {
                ancestor = view.superview
            }
            let parent = ancestor as? UIScrollView
            guard parent !== scrollView else { return }
            scrollView?.panGestureRecognizer.removeTarget(self, action: #selector(panChanged))
            observations.removeAll()
            lastGeometry = nil
            scrollView = parent
            guard let parent else { return }
            parent.panGestureRecognizer.addTarget(self, action: #selector(panChanged))
            observations = [
                parent.observe(\.contentOffset) { [weak self] _, _ in self?.scheduleUpdate() },
                parent.observe(\.contentSize) { [weak self] _, _ in self?.scheduleUpdate() },
                parent.observe(\.bounds) { [weak self] _, _ in self?.scheduleUpdate() },
            ]
            scheduleUpdate()
        }

        private func scheduleUpdate() {
            guard !updatePending else { return }
            updatePending = true
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                self.updatePending = false
                guard let geometry = self.geometry, geometry != self.lastGeometry else { return }
                let old = self.lastGeometry
                self.lastGeometry = geometry
                if let offset = self.geometryChanged?(old, geometry), let scrollView = self.scrollView {
                    scrollView.setContentOffset(
                        CGPoint(x: scrollView.contentOffset.x, y: offset - geometry.topInset), animated: false)
                }
            }
        }

        @objc private func panChanged(_ gesture: UIPanGestureRecognizer) {
            switch gesture.state {
            case .began:
                scrollBegan?()
            case .ended, .cancelled, .failed:
                if let geometry { scrollEnded?(geometry) }
            default:
                break
            }
        }

        private var geometry: Geometry? {
            guard let scrollView, scrollView.bounds.height > 0 else { return nil }
            return Geometry(
                contentHeight: scrollView.contentSize.height + scrollView.adjustedContentInset.bottom,
                viewportHeight: scrollView.bounds.height,
                offsetY: scrollView.contentOffset.y, topInset: scrollView.adjustedContentInset.top)
        }
    }
}
#endif

/// Scrolls to the bottom outside SwiftUI's layout pass, at most once per content size, so a
/// layout that keeps resizing cannot loop (a port of `PiTranscriptScrollCoordinator`).
@MainActor private final class AgentChatScrollRequester {
    private struct Size: Hashable {
        let content: CGFloat
        let viewport: CGFloat
    }

    private var size: Size?
    private var atBottom = false
    private var attempted = Set<Size>()
    private var pending: UUID?
    private var geometry: AgentChatFollowTracking.Geometry?
    private var historyAnchor: AgentChatFollowTracking.Geometry?

    func update(_ geometry: AgentChatFollowTracking.Geometry) -> CGFloat? {
        self.geometry = geometry
        size = Size(content: geometry.contentHeight, viewport: geometry.viewportHeight)
        atBottom = geometry.viewportHeight > 0 && geometry.distanceFromBottom <= 1
        guard let anchor = historyAnchor else { return nil }
        historyAnchor = nil
        return AgentChatHistoryPaging.restoredOffset(
            offset: anchor.offsetFromTop, oldHeight: anchor.contentHeight, newHeight: geometry.contentHeight)
    }

    func preservePositionOnNextLayout() {
        historyAnchor = geometry
    }

    /// New output: sizes tried before may be tried again.
    func outputChanged() {
        attempted.removeAll()
    }

    func cancel() {
        pending = nil
    }

    func reset() {
        cancel()
        size = nil
        geometry = nil
        historyAnchor = nil
        atBottom = false
        outputChanged()
    }

    func request(canScroll: @escaping @MainActor () -> Bool, scroll: @escaping @MainActor () -> Void) {
        guard pending == nil else { return }
        let token = UUID()
        pending = token
        // A main-queue hop unwinds the hosting view's layout before the scroll action runs.
        DispatchQueue.main.async { [weak self] in
            guard let self, self.pending == token else { return }
            self.pending = nil
            guard canScroll(), !self.atBottom else { return }
            if let size = self.size {
                guard size.viewport > 0, self.attempted.insert(size).inserted else { return }
            }
            scroll()
        }
    }
}

// MARK: - Messages

/// The person's message: a right-aligned bubble at most 80% of the column (REQ-CHATUI-003).
struct AgentChatUserBubble: View {
    let item: ConversationItem
    var showsLocalAttachments = false
    var fetchAttachment: ((String, Int) async -> Data?)? = nil

    private var text: String {
        if case .userMessage(let text) = item.body { return text }
        return ""
    }

    var body: some View {
        let layout = AgentChatTrailingFraction(fraction: 0.8)
        layout {
            VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
                ForEach(Array(item.attachments.enumerated()), id: \.offset) { index, attachment in
                    if showsLocalAttachments, attachment.mime.hasPrefix("image/"), attachment.path.hasPrefix("/") {
                        AgentChatThumbnail(url: URL(fileURLWithPath: attachment.path))
                            .frame(width: 72, height: 72)
                            .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius8))
                            .accessibilityLabel(attachment.name)
                    } else if let fetchAttachment, attachment.mime.hasPrefix("image/") {
                        AgentChatRemoteThumbnail(item: item, index: index, fetch: fetchAttachment)
                    } else {
                        Label(attachment.name, systemImage: "paperclip")
                            .font(AgentChatTheme.captionFont)
                            .lineLimit(1)
                            .truncationMode(.middle)
                    }
                }
                if !text.isEmpty {
                    Text(text)
                        .font(AgentChatTheme.bodyFont)
                        .lineSpacing(AgentChatTheme.bodyLineSpacing)
                        .foregroundStyle(AgentChatTheme.textPrimary)
                        .textSelection(.enabled)
                        .modifier(AgentChatMessageActions(text: text, isUserMessage: true))
                }
            }
                .padding(.horizontal, AgentChatTheme.space16)
                .padding(.vertical, AgentChatTheme.space12)
                .background(AgentChatTheme.chip, in: Self.shape)
        }
        .accessibilityElement(children: .combine)
    }

    /// 18 on every corner but the tail, bottom right, which is 6.
    static let shape = UnevenRoundedRectangle(
        topLeadingRadius: AgentChatTheme.radius18, bottomLeadingRadius: AgentChatTheme.radius18,
        bottomTrailingRadius: AgentChatTheme.radius6, topTrailingRadius: AgentChatTheme.radius18,
        style: .continuous)
}

private struct AgentChatRemoteThumbnail: View {
    let item: ConversationItem
    let index: Int
    let fetch: (String, Int) async -> Data?
    @State private var thumbnail: CGImage?

    var body: some View {
        let attachment = item.attachments[index]
        Group {
            if let thumbnail {
                Image(decorative: thumbnail, scale: 1)
                    .resizable().scaledToFill()
            } else {
                Image(systemName: "photo")
                    .foregroundStyle(AgentChatTheme.textSecondary)
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background(AgentChatTheme.surface)
            }
        }
        .frame(width: 72, height: 72)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius8))
        .accessibilityLabel(attachment.name)
        .task(id: attachment.path) {
            thumbnail = nil
            guard let data = await AgentChatAttachmentPreview.load(item: item, index: index, fetch: fetch),
                !Task.isCancelled,
                let source = CGImageSourceCreateWithData(data as CFData, nil)
            else { return }
            thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: 216,
            ] as CFDictionary)
        }
    }
}

/// Places its one child against the trailing edge, offering it `fraction` of the width.
private struct AgentChatTrailingFraction: Layout {
    var fraction: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let width = proposal.width
        let size = child.sizeThatFits(ProposedViewSize(width: width.map { $0 * fraction }, height: nil))
        return CGSize(width: width ?? size.width, height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        guard let child = subviews.first else { return }
        let size = child.sizeThatFits(ProposedViewSize(width: bounds.width * fraction, height: nil))
        child.place(
            at: CGPoint(x: bounds.maxX, y: bounds.minY), anchor: .topTrailing,
            proposal: ProposedViewSize(width: size.width, height: size.height))
    }
}

/// Everything the agent did in one stretch, beside the 24-point logo.
struct AgentChatAgentSection: View {
    let blocks: [AgentChatBlock]
    let context: AgentChatTranscriptContext

    var body: some View {
        HStack(alignment: .top, spacing: AgentChatTheme.space14) {
            AgentChatAvatar(size: AgentChatTheme.avatarSize)
                .padding(.top, 2)
            VStack(alignment: .leading, spacing: AgentChatTheme.space14) {
                ForEach(blocks) { block in
                    AgentChatBlockView(block: block, context: context)
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
        }
    }
}

private struct AgentChatMessageActions: ViewModifier {
    let text: String
    var isUserMessage = false
    @State private var hovering = false
    @State private var copied = false
    @FocusState private var copyFocused: Bool

    func body(content: Content) -> some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
            content
                .overlay(alignment: .leading) {
                    if isUserMessage { copyButton.offset(x: -AgentChatTheme.space24) }
                }
            if !isUserMessage { copyButton }
        }
        .onHover { hovering = $0 }
        .contextMenu {
            Button("Copy", systemImage: "doc.on.doc") { AgentChatPasteboard.copy(text) }
        }
        .accessibilityAction(named: Text("Copy message")) {
            AgentChatPasteboard.copy(text)
        }
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { copied = false }
        }
    }

    @ViewBuilder
    private var copyButton: some View {
        #if os(macOS)
        button.opacity(hovering || copyFocused || copied ? 1 : 0)
        #else
        if hovering || copyFocused || copied {
            button
        }
        #endif
    }

    private var button: some View {
        Button {
            AgentChatPasteboard.copy(text)
            copied = true
        } label: {
            Image(systemName: copied ? "checkmark" : "doc.on.doc")
                .font(.system(size: 12))
                .foregroundStyle(AgentChatTheme.textMuted)
                .frame(width: 24, height: 24)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focused($copyFocused)
        .onHover { hovering = $0 }
        .help("Copy")
        .accessibilityLabel("Copy message")
    }
}

/// The plain logo used as the agent's avatar (the welcome state rings it: `AgentChatLogo`).
struct AgentChatAvatar: View {
    var size: CGFloat

    var body: some View {
        Image("PurePointLogo")
            .resizable()
            .scaledToFit()
            .frame(width: size, height: size)
            .accessibilityHidden(true)
    }
}

/// One block of an agent's section.
struct AgentChatBlockView: View {
    let block: AgentChatBlock
    let context: AgentChatTranscriptContext

    var body: some View {
        switch block {
        case .text(let item):
            if case .assistantMessage(let text) = item.body {
                ChatMarkdownView(text: text).equatable()
                    .modifier(AgentChatMessageActions(text: text))
            }
        case .thought(let item):
            AgentChatThoughtLine(item: item)
        case .activity(_, let items):
            AgentChatActivityGroup(items: items, projectRoot: context.projectRoot)
        case .live(let item):
            AgentChatLiveLine(item: item, projectRoot: context.projectRoot)
        case .command(let item):
            AgentChatCommandCard(item: item)
        case .fileChange(let item):
            if case .fileChange(let changes) = item.body {
                VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
                    ForEach(Array(changes.enumerated()), id: \.offset) { _, change in
                        AgentChatDiffCard(change: change, status: item.status, context: context)
                    }
                }
            }
        case .subagent(let item, let children, let reply, let nested):
            AgentChatSubagentCard(
                item: item, children: children, reply: reply, nested: nested, context: context)
        case .plan:
            // The plan is drawn by the plan panel beside the transcript (CHAT-3.5).
            EmptyView()
        case .notice(let item):
            if case .notice(let level, let text) = item.body {
                Text(text)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(level == "error" ? AgentChatTheme.error : AgentChatTheme.textMuted)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

// MARK: - Thought

/// "Thought · 12s", expanding to the reasoning when the agent sent any (REQ-CHATUI-005, A7);
/// "Thinking · 4s" while it runs, from the item's own start.
struct AgentChatThoughtLine: View {
    let item: ConversationItem
    @State private var expanded = false

    private var text: String {
        if case .reasoning(let text) = item.body { return text }
        return ""
    }

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            if text.isEmpty {
                label(showsChevron: false)
            } else {
                Button { expanded.toggle() } label: { label(showsChevron: true) }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(expanded ? .isSelected : [])
                    .accessibilityHint(expanded ? "" : "Shows the reasoning")
            }
            if expanded && !text.isEmpty {
                Text(text)
                    .font(AgentChatTheme.smallFont)
                    .foregroundStyle(AgentChatTheme.textTertiary)
                    .lineSpacing(3)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.leading, 22)
            }
        }
    }

    private func label(showsChevron: Bool) -> some View {
        HStack(spacing: AgentChatTheme.space8) {
            Image(systemName: "lightbulb").font(.system(size: 12))
            AgentChatTicking(running: item.status == .running) { nowMs in
                Text(AgentChatDuration.thoughtTitle(item, nowMs: nowMs))
            }
            if showsChevron {
                Image(systemName: "chevron.right")
                    .font(.system(size: 10, weight: .semibold))
                    .rotationEffect(.degrees(expanded ? 90 : 0))
            }
        }
        .font(AgentChatTheme.smallFont)
        .foregroundStyle(AgentChatTheme.textTertiary)
        .contentShape(Rectangle())
    }
}

/// Redraws its content every second while `running`, with the time now in milliseconds.
struct AgentChatTicking<Content: View>: View {
    var running: Bool
    @ViewBuilder var content: (Int64) -> Content

    var body: some View {
        if running {
            TimelineView(.periodic(from: .now, by: 1)) { timeline in
                content(Int64((timeline.date.timeIntervalSince1970 * 1000).rounded()))
            }
        } else {
            content(ConversationSnapshot.nowMs())
        }
    }
}

// MARK: - Activity

/// Consecutive activity as one summary line ("Read 3 files, searched 2, ran 1") that expands to
/// one row per item; each row expands once more to its raw input and output (REQ-CHATUI-006 to 008).
struct AgentChatActivityGroup: View {
    let items: [ConversationItem]
    var projectRoot: String?
    @State private var opened: Set<String> = []

    private var summary: String { AgentChatActivity.summary(items) }

    private var icon: String {
        switch items.lazy.compactMap({ AgentChatActivity.kind(of: $0) }).first {
        case .read: return "doc.text"
        case .command: return "terminal"
        case .web: return "globe"
        case .tool: return "wrench.and.screwdriver"
        case .search, nil: return "magnifyingglass"
        }
    }

    var body: some View {
        AgentChatToolCard {
            HStack(spacing: AgentChatTheme.space10) {
                Image(systemName: icon).font(.system(size: 13)).frame(width: 16)
                    .accessibilityHidden(true)
                Text(summary).frame(maxWidth: .infinity, alignment: .leading)
            }
            .font(AgentChatTheme.smallFont)
            .foregroundStyle(AgentChatTheme.textButton)
        } content: {
            AgentChatTicking(running: items.contains { $0.status == .running }) { nowMs in
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(items) { item in
                        row(item, nowMs: nowMs)
                    }
                }
                .padding(.vertical, AgentChatTheme.space6)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
        .help(summary)
    }

    @ViewBuilder
    private func row(_ item: ConversationItem, nowMs: Int64) -> some View {
        let isOpen = opened.contains(item.id)
        VStack(alignment: .leading, spacing: 0) {
            if let row = AgentChatActivity.row(item, projectRoot: projectRoot, nowMs: nowMs) {
                Button {
                    if isOpen { opened.remove(item.id) } else { opened.insert(item.id) }
                } label: {
                    AgentChatActivityRowView(row: row)
                }
                .buttonStyle(.plain)
                .padding(.leading, 40 - AgentChatTheme.space14)
                if isOpen {
                    AgentChatRawDetail(item: item)
                        .padding(.leading, 40)
                        .padding(.trailing, AgentChatTheme.space14)
                        .padding(.bottom, AgentChatTheme.space8)
                }
            } else {
                AgentChatThoughtLine(item: item)
                    .padding(.leading, 40)
                    .padding(.trailing, AgentChatTheme.space14)
            }
        }
    }
}

/// verb · target (monospace, truncated in the middle, full text on hover) · meta.
struct AgentChatActivityRowView: View {
    let row: AgentChatActivityRow

    var body: some View {
        HStack(spacing: AgentChatTheme.space10) {
            Text(row.verb)
                .foregroundStyle(AgentChatTheme.textMuted)
                .frame(width: 88, alignment: .leading)
                .lineLimit(1)
            Text(row.target)
                .font(AgentChatTheme.monoFont)
                .foregroundStyle(AgentChatTheme.textMono)
                .lineLimit(1)
                .truncationMode(.middle)
                .frame(maxWidth: .infinity, alignment: .leading)
                .help(row.target)
            if let meta = row.meta {
                Text(meta)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(row.failed ? AgentChatTheme.error : AgentChatTheme.textMuted)
                    .lineLimit(1)
                    .monospacedDigit()
            }
        }
        .font(AgentChatTheme.smallFont)
        .padding(.horizontal, AgentChatTheme.space14)
        .padding(.vertical, AgentChatTheme.space6)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

/// An item's raw input and output, or a web search's result links.
struct AgentChatRawDetail: View {
    let item: ConversationItem

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
            switch item.body {
            case .tool(_, _, _, let input, let output):
                block(input)
                block(output)
            case .command(let command, let output, _):
                block(command)
                block(output)
            case .reasoning(let text):
                block(text)
            case .webSearch(let query, let results):
                block(query)
                ForEach(Array(results.enumerated()), id: \.offset) { _, result in
                    if let url = URL(string: result.url), url.scheme == "https" || url.scheme == "http" {
                        Link(destination: url) {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(result.title.isEmpty ? result.url : result.title)
                                    .font(AgentChatTheme.smallFont)
                                    .foregroundStyle(AgentChatTheme.accentText)
                                    .lineLimit(1)
                                Text(url.host ?? result.url)
                                    .font(AgentChatTheme.captionFont)
                                    .foregroundStyle(AgentChatTheme.textMuted)
                                    .lineLimit(1)
                            }
                        }
                    }
                }
            default:
                EmptyView()
            }
        }
    }

    @ViewBuilder
    private func block(_ text: String) -> some View {
        if !text.isEmpty {
            ScrollView(.horizontal, showsIndicators: false) {
                Text(text)
                    .font(AgentChatTheme.monoFont)
                    .foregroundStyle(AgentChatTheme.textTertiary)
                    .textSelection(.enabled)
                    .fixedSize(horizontal: true, vertical: true)
                    .padding(AgentChatTheme.space10)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(AgentChatTheme.codeBackground, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius8))
        }
    }
}

/// A live tool header with its elapsed time and an on-demand view of input and output.
struct AgentChatLiveLine: View {
    let item: ConversationItem
    var projectRoot: String?

    var body: some View {
        let kind = AgentChatActivity.kind(of: item) ?? .tool
        let target = AgentChatActivity.target(item, projectRoot: projectRoot)
        AgentChatToolCard {
            HStack(spacing: AgentChatTheme.space10) {
                ProgressView().controlSize(.small).tint(AgentChatTheme.accent)
                    .frame(width: 16, height: 16)
                    .accessibilityHidden(true)
                Text(kind.runningVerb).foregroundStyle(AgentChatTheme.textButton)
                Text(target)
                    .font(AgentChatTheme.monoFont)
                    .foregroundStyle(AgentChatTheme.textMono)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .help(target)
                AgentChatTicking(running: item.status == .running) { nowMs in
                    if let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs, nowMs: nowMs) {
                        Text("· \(AgentChatDuration.clock(ms: ms))")
                            .foregroundStyle(AgentChatTheme.textMuted)
                            .monospacedDigit()
                    }
                }
            }
            .font(AgentChatTheme.smallFont)
        } content: {
            AgentChatRawDetail(item: item)
                .padding(.horizontal, AgentChatTheme.space14)
        }
    }
}

/// A command on its own: "Ran" and the command, its duration and exit, its last output lines,
/// expandable to all of them.
struct AgentChatCommandCard: View {
    let item: ConversationItem
    @State private var showsAllOutput = false

    private static let previewLines = 6

    var body: some View {
        if case .command(let command, let output, let exitCode) = item.body {
            let failed = AgentChatActivity.failed(item)
            AgentChatToolCard {
                HStack(spacing: AgentChatTheme.space10) {
                    Image(systemName: "terminal").font(.system(size: 13)).foregroundStyle(AgentChatTheme.textButton)
                        .accessibilityHidden(true)
                    Text(item.status == .running ? "Running" : "Ran")
                        .font(AgentChatTheme.smallFont.weight(.medium))
                        .foregroundStyle(AgentChatTheme.textPrimary)
                    Text(AgentChatActivity.firstLine(command))
                        .font(AgentChatTheme.monoFont)
                        .foregroundStyle(AgentChatTheme.textMono)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .help(command)
                    AgentChatTicking(running: item.status == .running) { nowMs in
                        if let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs, nowMs: nowMs) {
                            Text("· \(AgentChatDuration.clock(ms: ms))")
                                .font(AgentChatTheme.captionFont)
                                .foregroundStyle(AgentChatTheme.textMuted)
                                .monospacedDigit()
                                .fixedSize()
                        }
                    }
                    if let exitCode {
                        Text("exit \(exitCode)")
                            .font(AgentChatTheme.captionFont)
                            .foregroundStyle(failed ? AgentChatTheme.error : AgentChatTheme.textMuted)
                    } else if failed {
                        Text("failed").font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.error)
                    }
                }
            } content: {
                if !output.isEmpty {
                    let lines = output.split(separator: "\n", omittingEmptySubsequences: false)
                    let preview = Self.lastLines(output, count: Self.previewLines)
                    VStack(alignment: .leading, spacing: AgentChatTheme.space6) {
                        ScrollView(.horizontal, showsIndicators: false) {
                            Text(showsAllOutput ? output : preview)
                                .font(AgentChatTheme.monoFont)
                                .foregroundStyle(AgentChatTheme.textTertiary)
                                .textSelection(.enabled)
                                .fixedSize(horizontal: true, vertical: true)
                        }
                        if lines.count > Self.previewLines {
                            Button(showsAllOutput ? "Fewer lines" : "\(lines.count - Self.previewLines) more lines") {
                                showsAllOutput.toggle()
                            }
                            .buttonStyle(.plain)
                            .font(AgentChatTheme.captionFont)
                            .foregroundStyle(AgentChatTheme.textMuted)
                        }
                    }
                    .padding(.horizontal, AgentChatTheme.space14)
                    .padding(.vertical, AgentChatTheme.space10)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
        }
    }

    /// The last `count` lines of `output`, without a trailing empty line.
    static func lastLines(_ output: String, count: Int) -> String {
        var lines = output.split(separator: "\n", omittingEmptySubsequences: false)
        while lines.last?.isEmpty == true { lines.removeLast() }
        return lines.suffix(count).joined(separator: "\n")
    }
}

/// A tool card shows its one-line header until the reader opens it.
private struct AgentChatToolCard<Header: View, Content: View>: View {
    @ViewBuilder var header: () -> Header
    @ViewBuilder var content: () -> Content
    @State private var disclosure = AgentChatToolDisclosure()

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Button {
                disclosure.toggle()
            } label: {
                HStack(spacing: AgentChatTheme.space10) {
                    header()
                    Image(systemName: disclosure.isOpen ? "chevron.down" : "chevron.right")
                        .font(.system(size: 10, weight: .semibold))
                        .foregroundStyle(AgentChatTheme.textTertiary)
                        .accessibilityHidden(true)
                }
                .lineLimit(1)
                .padding(.leading, AgentChatTheme.space14)
                .padding(.trailing, AgentChatTheme.space12)
                .padding(.vertical, AgentChatTheme.space10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(AgentChatTheme.cardHeader)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(disclosure.isOpen ? "Expanded" : "Collapsed")
            if disclosure.isOpen { content() }
        }
        .background(AgentChatTheme.cardBody)
        .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius14))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius14).strokeBorder(AgentChatTheme.border))
    }
}

// MARK: - Diffs

/// "Edited <path> +n −n" opens the diff preview and the editor action.
struct AgentChatDiffCard: View {
    let change: ConversationFileChange
    let status: ConversationItemStatus
    let context: AgentChatTranscriptContext
    @State private var showsMoreLines = false

    var body: some View {
        let lines = AgentChatDiff.lines(change)
        let counts = AgentChatDiff.counts(lines)
        let path = AgentChatActivity.relativePath(change.path, to: context.projectRoot)
        AgentChatToolCard {
            HStack(spacing: AgentChatTheme.space10) {
                Image(systemName: icon).font(.system(size: 13)).foregroundStyle(AgentChatTheme.textButton)
                    .accessibilityHidden(true)
                Text(AgentChatDiff.verb(kind: change.kind))
                    .font(AgentChatTheme.smallFont.weight(.medium))
                    .foregroundStyle(status == .failed ? AgentChatTheme.error : AgentChatTheme.textPrimary)
                Text(path)
                    .font(AgentChatTheme.monoFont)
                    .foregroundStyle(AgentChatTheme.textMono)
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .help(path)
                Text("+\(counts.added)").font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.addText)
                    .accessibilityLabel("\(counts.added) added")
                Text("−\(counts.removed)").font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.removeText)
                    .accessibilityLabel("\(counts.removed) removed")
            }
        } content: {
            if let open = context.onOpenFile, change.kind != "delete" {
                Button("Open") { open(change.path) }
                    .buttonStyle(.plain)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(AgentChatTheme.textButton)
                    .padding(.horizontal, AgentChatTheme.space10)
                    .frame(minHeight: 28)
                    .overlay(
                        RoundedRectangle(cornerRadius: AgentChatTheme.radius8)
                            .strokeBorder(AgentChatTheme.borderButton))
                    .frame(maxWidth: .infinity, alignment: .trailing)
                    .padding(.horizontal, AgentChatTheme.space14)
                    .padding(.vertical, AgentChatTheme.space6)
            }
            if !lines.isEmpty {
                let preview = AgentChatDiff.visible(lines, expanded: showsMoreLines)
                let numbered = !change.hunks.isEmpty
                let language = AgentChatDiff.language(forPath: change.path)
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(Array(preview.shown.enumerated()), id: \.offset) { _, line in
                        AgentChatDiffRow(line: line, numbered: numbered, language: language)
                    }
                    if preview.more > 0 {
                        Button("\(preview.more) more \(preview.more == 1 ? "line" : "lines")") {
                            showsMoreLines = true
                        }
                            .buttonStyle(.plain)
                            .font(AgentChatTheme.captionFont)
                            .foregroundStyle(AgentChatTheme.textMuted)
                            .padding(.leading, numbered ? 64 : 28)
                            .padding(.top, AgentChatTheme.space6)
                            .padding(.bottom, AgentChatTheme.space8)
                    }
                }
                .font(AgentChatTheme.monoFont)
                .textSelection(.enabled)
            }
        }
    }

    private var icon: String {
        switch change.kind {
        case "add": return "plus.square"
        case "delete": return "trash"
        default: return "pencil"
        }
    }
}

/// One row of a diff card: number, sign and the line, highlighted for its language.
struct AgentChatDiffRow: View {
    let line: AgentChatDiffLine
    let numbered: Bool
    let language: String
    @Environment(\.chatCodeHighlighter) private var highlighter
    @State private var highlighted: (text: String, value: AttributedString)?

    var body: some View {
        if line.kind == .header {
            Text(line.text)
                .foregroundStyle(AgentChatTheme.textMuted)
                .lineLimit(1)
                .padding(.horizontal, AgentChatTheme.space14)
                .padding(.vertical, 2)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(AgentChatTheme.cardHeader)
        } else {
            HStack(alignment: .firstTextBaseline, spacing: 0) {
                if numbered {
                    Text(line.number.map { String($0) } ?? "")
                        .foregroundStyle(AgentChatTheme.textMuted)
                        .monospacedDigit()
                        .frame(width: 40, alignment: .trailing)
                        .padding(.trailing, AgentChatTheme.space10)
                        .accessibilityHidden(true)
                } else {
                    Spacer().frame(width: AgentChatTheme.space14)
                }
                Text(sign)
                    .foregroundStyle(signColor)
                    .frame(width: 14, alignment: .leading)
                Text(text)
                    .foregroundStyle(textColor)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
            .padding(.vertical, 1.5)
            .padding(.trailing, AgentChatTheme.space14)
            .background(background)
            .task(id: line.text) {
                guard !line.text.isEmpty else { return }
                highlighted = highlighter.highlight(line.text, language).map { (line.text, $0) }
            }
        }
    }

    private var text: AttributedString {
        if let highlighted, highlighted.text == line.text { return highlighted.value }
        return AttributedString(line.text.isEmpty ? " " : line.text)
    }

    private var sign: String {
        switch line.kind {
        case .added: return "+"
        case .removed: return "−"
        default: return " "
        }
    }

    private var signColor: Color {
        line.kind == .added ? AgentChatTheme.addText : line.kind == .removed ? AgentChatTheme.removeText : .clear
    }

    private var textColor: Color {
        switch line.kind {
        case .added: return AgentChatTheme.addLineText
        case .removed: return AgentChatTheme.removeLineText
        default: return AgentChatTheme.textMono
        }
    }

    private var background: Color {
        switch line.kind {
        case .added: return AgentChatTheme.addBackground
        case .removed: return AgentChatTheme.removeBackground
        default: return .clear
        }
    }
}

// MARK: - Subagents

/// The title and duration remain visible in the closed header. Opening the card shows its work and final reply.
struct AgentChatSubagentCard: View {
    let item: ConversationItem
    let children: [ConversationItem]
    let reply: String?
    let nested: [AgentChatBlock]
    let context: AgentChatTranscriptContext

    var body: some View {
        let title = AgentChatSubagent.title(item)
        let end = AgentChatSubagent.endedAtMs(item, turn: context.turn)
        let ticking = item.status == .running && end == nil
        AgentChatToolCard {
            HStack(spacing: AgentChatTheme.space10) {
                AgentChatAvatar(size: 20).opacity(0.85)
                Text(title)
                    .font(AgentChatTheme.cardTitleFont)
                    .foregroundStyle(AgentChatTheme.textPrimary)
                    .lineLimit(1)
                    .frame(maxWidth: .infinity, alignment: .leading)
                AgentChatTicking(running: ticking) { nowMs in
                    if let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: end, nowMs: nowMs) {
                        Text(AgentChatDuration.short(ms: ms))
                            .font(AgentChatTheme.captionFont)
                            .foregroundStyle(AgentChatTheme.textTertiary)
                            .monospacedDigit()
                            .fixedSize()
                    }
                }
            }
        } content: {
            let nestedByID = Dictionary(nested.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
            AgentChatTicking(running: ticking) { nowMs in
                VStack(alignment: .leading, spacing: AgentChatTheme.space6) {
                    ForEach(children) { child in
                        if case .subagent(let item, let children, let reply, let nested) = nestedByID[child.id] {
                            AgentChatSubagentCard(
                                item: item, children: children, reply: reply, nested: nested, context: context)
                        } else if let row = AgentChatSubagent.row(child, projectRoot: context.projectRoot, nowMs: end ?? nowMs) {
                            HStack(alignment: .firstTextBaseline, spacing: AgentChatTheme.space10) {
                                Text(row.verb)
                                    .foregroundStyle(AgentChatTheme.textMuted)
                                    .frame(width: 64, alignment: .leading)
                                    .lineLimit(1)
                                Text(row.target)
                                    .font(AgentChatTheme.monoFont)
                                    .foregroundStyle(AgentChatTheme.textMono)
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .help(row.target)
                            }
                            .font(AgentChatTheme.smallFont)
                            .accessibilityElement(children: .combine)
                        }
                    }
                    if let reply {
                        Text(reply)
                            .font(AgentChatTheme.cardTitleFont.weight(.regular))
                            .foregroundStyle(AgentChatTheme.textSecondary)
                            .lineSpacing(4)
                            .textSelection(.enabled)
                            .fixedSize(horizontal: false, vertical: true)
                            .padding(.top, AgentChatTheme.space4)
                    }
                }
                .padding(.leading, AgentChatTheme.space16)
                .overlay(alignment: .leading) {
                    Rectangle().fill(AgentChatTheme.borderStrong).frame(width: 2)
                }
                .padding(.leading, 23)
                .padding(.trailing, AgentChatTheme.space14)
                .padding(.top, AgentChatTheme.space10)
                .padding(.bottom, AgentChatTheme.space12)
                .frame(maxWidth: .infinity, alignment: .leading)
            }
        }
    }
}

// MARK: - Dividers

/// "Earlier messages summarized" between two rules (REQ-CHATUI-015).
struct AgentChatCompactionDivider: View {
    var body: some View {
        HStack(spacing: AgentChatTheme.space12) {
            Rectangle().fill(AgentChatTheme.border).frame(height: 1)
            Text("Earlier messages summarized")
                .font(AgentChatTheme.captionFont)
                .foregroundStyle(AgentChatTheme.textMuted)
                .fixedSize()
            Rectangle().fill(AgentChatTheme.border).frame(height: 1)
        }
        .accessibilityElement(children: .combine)
    }
}

// MARK: - Banners

/// A banner above the composer: usage limit, lost connection or sign-in (REQ-CHATUI-018 to 022).
/// A button whose action the host cannot perform is not drawn.
struct AgentChatBannerView: View {
    let banner: AgentChatBanner
    let agentName: String
    /// Sends `conversation_retry` (`AgentConversationControls.retry()`).
    var onRetry: (() -> Void)? = nil
    /// Opens a terminal running the agent's login command.
    var onSignIn: (() -> Void)? = nil
    var canNotify = true
    @State private var scheduledNotificationID: String?
    @State private var expiredReset: Int64?

    var body: some View {
        HStack(spacing: AgentChatTheme.space12) {
            switch banner {
            case .usageLimit(let resetsAtMs):
                Image(systemName: "clock").font(.system(size: 16)).foregroundStyle(AgentChatTheme.warning)
                    .accessibilityHidden(true)
                Text(AgentChatBanner.usageLimitTitle(resetsAtMs: resetsAtMs, nowMs: ConversationSnapshot.nowMs()))
                    .foregroundStyle(AgentChatTheme.warningText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let resetsAtMs, let notificationID, resetsAtMs != expiredReset, resetsAtMs > ConversationSnapshot.nowMs(),
                    canNotify, scheduledNotificationID != notificationID
                {
                    Button("Notify me") {
                        Task {
                            if await AgentChatUsageResetNotifier.schedule(agentName: agentName, resetsAtMs: resetsAtMs) {
                                scheduledNotificationID = notificationID
                            }
                        }
                    }
                    .buttonStyle(AgentChatBannerButtonStyle(
                        foreground: AgentChatTheme.warningText, fill: .clear,
                        stroke: AgentChatTheme.warning.opacity(0.4)))
                }
            case .lostConnection:
                Image(systemName: "exclamationmark.circle").font(.system(size: 16)).foregroundStyle(AgentChatTheme.error)
                    .accessibilityHidden(true)
                Text(AgentChatBanner.lostConnectionTitle(agentName: agentName))
                    .foregroundStyle(AgentChatTheme.errorText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let onRetry {
                    Button("Retry", action: onRetry)
                        .buttonStyle(AgentChatBannerButtonStyle(
                            foreground: AgentChatTheme.textPrimary, fill: AgentChatTheme.chip, stroke: .clear))
                }
            case .signIn:
                AgentChatAvatar(size: 22)
                Text(AgentChatBanner.signInTitle(agentName: agentName))
                    .foregroundStyle(AgentChatTheme.textPrimary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let onSignIn {
                    Button("Sign in", action: onSignIn)
                        .buttonStyle(AgentChatBannerButtonStyle(
                            foreground: AgentChatTheme.onAccent, fill: AgentChatTheme.accent, stroke: .clear,
                            weight: .semibold))
                }
            }
        }
        .font(AgentChatTheme.bannerFont)
        .padding(.horizontal, AgentChatTheme.space16)
        .padding(.vertical, AgentChatTheme.space14)
        .background(fill, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius14))
        .overlay(RoundedRectangle(cornerRadius: AgentChatTheme.radius14).strokeBorder(stroke))
        .accessibilityElement(children: .contain)
        .task(id: notificationID) {
            guard case .usageLimit(let resetsAtMs?) = banner else { return }
            if let notificationID, canNotify {
                let scheduled = await AgentChatUsageResetNotifier.isScheduled(id: notificationID)
                guard !Task.isCancelled else { return }
                if scheduled { scheduledNotificationID = notificationID }
            }
            let delay = resetsAtMs - ConversationSnapshot.nowMs()
            if delay > 0 { try? await Task.sleep(for: .milliseconds(delay)) }
            if !Task.isCancelled { expiredReset = resetsAtMs }
        }
    }

    private var notificationID: String? {
        guard case .usageLimit(let resetsAtMs?) = banner else { return nil }
        return AgentChatUsageResetNotifier.identifier(agentName: agentName, resetsAtMs: resetsAtMs)
    }

    private var fill: Color {
        switch banner {
        case .usageLimit: return AgentChatTheme.warningBackground
        case .lostConnection: return AgentChatTheme.errorBackground
        case .signIn: return AgentChatTheme.surface
        }
    }

    private var stroke: Color {
        switch banner {
        case .usageLimit: return AgentChatTheme.warning.opacity(0.28)
        case .lostConnection: return AgentChatTheme.error.opacity(0.28)
        case .signIn: return AgentChatTheme.borderStrong
        }
    }
}

private struct AgentChatBannerButtonStyle: ButtonStyle {
    var foreground: Color
    var fill: Color
    var stroke: Color
    var weight: Font.Weight = .regular

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(AgentChatTheme.smallFont.weight(weight))
            .foregroundStyle(foreground)
            .padding(.horizontal, AgentChatTheme.space12)
            .frame(minHeight: 32)
            .background(fill, in: RoundedRectangle(cornerRadius: 9))
            .overlay(RoundedRectangle(cornerRadius: 9).strokeBorder(stroke))
            .opacity(configuration.isPressed ? 0.75 : 1)
            .contentShape(RoundedRectangle(cornerRadius: 9))
    }
}

/// "Notify me": one local notification at the usage limit's reset, naming the agent
/// (REQ-CHATUI-019).
enum AgentChatUsageResetNotifier {
    /// The notification center exists only for a bundled app (it raises in a bare process, such
    /// as a test host without one).
    private static var hasNotificationCenter: Bool { Bundle.main.bundleIdentifier != nil }

    static func identifier(agentName: String, resetsAtMs: Int64) -> String {
        "agent-chat-usage-reset-\(agentName.lowercased())-\(resetsAtMs)"
    }

    /// Schedules it; false when notifications are not allowed or the reset has passed.
    static func schedule(agentName: String, resetsAtMs: Int64) async -> Bool {
        guard hasNotificationCenter else { return false }
        let center = UNUserNotificationCenter.current()
        guard (try? await center.requestAuthorization(options: [.alert, .sound])) == true else { return false }
        let seconds = Double(resetsAtMs - ConversationSnapshot.nowMs()) / 1000
        guard seconds > 0 else { return false }
        let content = UNMutableNotificationContent()
        content.title = agentName
        content.body = "Usage limit reset"
        content.sound = .default
        let request = UNNotificationRequest(
            identifier: identifier(agentName: agentName, resetsAtMs: resetsAtMs), content: content,
            trigger: UNTimeIntervalNotificationTrigger(timeInterval: max(1, seconds), repeats: false))
        do {
            try await center.add(request)
            return true
        } catch {
            return false
        }
    }

    static func isScheduled(id: String) async -> Bool {
        guard hasNotificationCenter else { return false }
        return await UNUserNotificationCenter.current().pendingNotificationRequests().contains { $0.identifier == id }
    }
}

// MARK: - Pasteboard

enum AgentChatPasteboard {
    static func copy(_ text: String) {
        #if os(macOS)
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
        #else
        UIPasteboard.general.string = text
        UIAccessibility.post(notification: .announcement, argument: "Copied")
        #endif
    }
}
