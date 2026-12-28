import SwiftUI
import UserNotifications
import ImageIO
#if os(macOS)
import AppKit
#else
import UIKit
#endif

// The agent chat transcript and its cards (CHAT-3.2, CHAT-3.3), shared by macOS, iPad and
// iPhone: user bubbles, full-width agent sections, inline tool disclosures, code
// blocks, diffs, the compaction divider, notices and the banners.
// What to draw comes from `AgentChatTranscriptModel.swift`; every color, size and radius from
// `AgentChatTheme`.

/// What the transcript needs from its host besides the items.
nonisolated struct AgentChatTranscriptContext {
    /// The agent's display name: "Claude", "Codex".
    var agentName: String
    /// Paths inside it are shown relative to it.
    var projectRoot: String? = nil
    /// Its end time also freezes any subagent the daemon left marked as running.
    var turn: ConversationTurn? = nil
    var deliveriesByMessage: [String: ConversationDelivery] = [:]
    /// Fetches the daemon's stored image using its message id and attachment index.
    var fetchAttachment: ((String, Int) async -> Data?)? = nil
    /// Asks for the question with a plan that a request stands in for, by the request's ID.
    var fetchPlan: ((String) async -> AgentChatPlanQuestion?)? = nil
    /// Whom the person can confirm beside a question; nil where the chat isn't this computer's.
    var confirming: AgentChatConfirming? = nil
    /// Opens a file in the app's editor ("Open" on diff cards); nil hides "Open" (iPhone, iPad).
    var onOpenFile: ((String) -> Void)? = nil
    var agentNames: [String: String] = [:]
    var onToolDisclosureChange: (() -> Void)? = nil
    /// Rewind and redo (`capabilities.rewind`, `redo`); nil hides the ↺ button.
    var rewind: AgentChatRewindActions? = nil
    /// The running review's request ID: its "Reviewing …" line shows only while it runs.
    var runningReviewId: String? = nil
}

// MARK: - Transcript

/// Every item of the conversation as the transcript draws it.
struct AgentChatTranscriptItems: View {
    let items: [ConversationItem]
    /// Draw only the newest rows of a long conversation (PERF-NAV-7); nil draws every row. Pass
    /// the same window to `AgentChatTranscript` so older rows page in near the top.
    var window: AgentChatTranscriptWindow? = nil
    /// The grouping, kept by the conversation so a chat drawn again does not regroup its items;
    /// nil keeps it in this view.
    var cache: AgentChatTranscriptCache? = nil
    let context: AgentChatTranscriptContext
    /// Not observed: refilling it during `body` does not invalidate the view.
    @State private var ownCache = AgentChatTranscriptCache()
    /// The latest context, for the rewind and fork actions of rows SwiftUI skipped: their closures
    /// were made by an earlier body. Not observed, like the cache.
    @State private var live = AgentChatTranscriptLiveContext()
    /// The last undo the agent can still redo.
    @State private var undo: AgentChatUndo?
    @State private var redoing = false

    var body: some View {
        ChatPerf.measure("AgentChatTranscriptItems.body", count: items.count) { rows }
    }

    private var rows: some View {
        // Batched while the reader is away from the latest (PERF-NAV-7).
        let items = window?.items(self.items) ?? self.items
        var context = self.context
        context.runningReviewId = AgentChatReviewResult.runningReviewId(items: items, turn: context.turn)
        live.context = context
        let live = self.live
        let undo = $undo
        let activeCache = cache ?? ownCache
        let rows = activeCache.rows(for: items, projectRoot: context.projectRoot)
        let firstUserItemId = activeCache.derived(for: items, projectRoot: context.projectRoot).firstUserItemId
        let drawn = window?.visible(rows) ?? rows[...]
        return Group {
            ForEach(drawn) { row in
                AgentChatTranscriptRowView(
                    row: row, delivery: delivery(for: row.entry), context: context,
                    menus: Self.menus(for: row.entry, firstUserItemId: firstUserItemId, context: context),
                    onRewind: { item, option in Self.rewind(item, option, live: live, undo: undo) },
                    onFork: { Self.fork($0, live: live) })
                    .equatable()
            }
            if let current = self.undo, current.isCurrent(in: context.rewind?.snapshot) {
                undoRow(current)
            }
        }
        .environment(\.chatMarkdownStyle, .agentChat)
    }

    private func delivery(for entry: AgentChatEntry) -> ConversationDelivery? {
        guard case .user(let item) = entry else { return nil }
        return context.deliveriesByMessage[item.id]
    }

    /// A user message's rewind menu and Fork from here, as values the row compares.
    private static func menus(
        for entry: AgentChatEntry, firstUserItemId: String?, context: AgentChatTranscriptContext
    ) -> AgentChatTranscriptRowView.Menus {
        guard case .user(let item) = entry, let actions = context.rewind else { return .init() }
        return .init(
            rewind: AgentChatRewindMenu(item: item, snapshot: actions.snapshot, agentName: context.agentName),
            fork: actions.openAgent == nil
                ? nil : AgentChatForkFromHere(item: item, firstUserItemId: firstUserItemId, snapshot: actions.snapshot))
    }

    /// "Undid 3 messages · Redo"; Redo waits for a running turn.
    private func undoRow(_ undo: AgentChatUndo) -> some View {
        HStack(spacing: 6) {
            Image(systemName: "arrow.uturn.backward").font(.system(size: 12)).accessibilityHidden(true)
            Text(undo.label)
            Text("·").accessibilityHidden(true)
            Button("Redo", action: redo)
                .buttonStyle(.plain)
                .foregroundStyle(AgentChatTheme.accentText)
                .disabled(redoing || context.rewind?.snapshot?.isRunning == true)
        }
        .font(AgentChatTheme.smallFont)
        .foregroundStyle(AgentChatTheme.textTertiary)
        .accessibilityElement(children: .contain)
    }

    private static func rewind(
        _ item: ConversationItem, _ option: AgentChatRewindMenu.Option, live: AgentChatTranscriptLiveContext,
        undo: Binding<AgentChatUndo?>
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

    /// Fork from here: the new chat opens beside this one with the message in its box. A
    /// refusal shows as this chat's error.
    private static func fork(_ fork: AgentChatForkFromHere, live: AgentChatTranscriptLiveContext) {
        guard let actions = live.context?.rewind, let open = actions.openAgent else { return }
        Task {
            guard let agentId = await AgentChatCommands.forkFromHere(fork, perform: actions.perform) else { return }
            open(agentId)
            AgentChatAnnouncer.post(AgentChatForkFromHere.announcement)
        }
    }

    private func redo() {
        guard let actions = context.rewind else { return }
        redoing = true
        Task {
            defer { redoing = false }
            guard await actions.perform(.redo) != nil else { return }
            undo = nil
            AgentChatAnnouncer.post(AgentChatUndo.redoneAnnouncement)
        }
    }
}

/// The transcript's latest context, read by actions a skipped row still holds.
@MainActor
final class AgentChatTranscriptLiveContext {
    var context: AgentChatTranscriptContext?
}

/// One transcript row. Equal, and so skipped by SwiftUI, while its row revision and what it draws
/// from the context are unchanged: O(1) in the length of the transcript and of the row's text.
/// Closures compare by presence only; hosts pass stable actions (the conversation's methods) and
/// the values the pane's closures capture (the project root) are compared themselves.
struct AgentChatTranscriptRowView: View, Equatable {
    let row: AgentChatTranscriptRow
    /// The user message's delivery; nil for other rows.
    let delivery: ConversationDelivery?
    let context: AgentChatTranscriptContext
    /// The user message's rewind menu and Fork from here; empty for other rows.
    let menus: Menus
    let onRewind: (ConversationItem, AgentChatRewindMenu.Option) -> Void
    let onFork: (AgentChatForkFromHere) -> Void
    /// What the row draws from `context`, as a Sendable value `==` can read off the main actor.
    let drawn: Drawn

    nonisolated struct Menus: Equatable, Sendable {
        var rewind: AgentChatRewindMenu? = nil
        var fork: AgentChatForkFromHere? = nil
    }

    nonisolated struct Drawn: Equatable, Sendable {
        let agentName: String
        let projectRoot: String?
        let turn: ConversationTurn?
        let agentNames: [String: String]
        let fetchesAttachments: Bool
        let opensFiles: Bool
        let reportsDisclosure: Bool
        /// Its "Reviewing …" line shows only while that review runs.
        let runningReviewId: String?
        /// A plan card's buttons read the whole snapshot: rows with one redraw on each revision.
        let hasActions: Bool
        let planRevision: Int?

        init(_ context: AgentChatTranscriptContext, entry: AgentChatEntry, referencedAgentIDs: Set<String>) {
            agentName = context.agentName
            projectRoot = context.projectRoot
            turn = Self.observesTurn(entry) ? context.turn : nil
            agentNames = Self.scopedAgentNames(referencedAgentIDs, from: context.agentNames)
            fetchesAttachments = context.fetchAttachment != nil
            opensFiles = context.onOpenFile != nil
            reportsDisclosure = context.onToolDisclosureChange != nil
            runningReviewId = Self.hasReviewStart(entry) ? context.runningReviewId : nil
            hasActions = context.rewind != nil
            planRevision = Self.hasPlan(entry) ? context.rewind?.snapshot?.revision : nil
        }

        private static func hasPlan(_ entry: AgentChatEntry) -> Bool {
            guard case .agent(_, let blocks) = entry else { return false }
            return blocks.contains { if case .planProposal = $0 { return true } else { return false } }
        }

        private static func hasReviewStart(_ entry: AgentChatEntry) -> Bool {
            guard case .agent(_, let blocks) = entry else { return false }
            return blocks.contains { if case .reviewStart = $0 { return true } else { return false } }
        }

        private static func observesTurn(_ entry: AgentChatEntry) -> Bool {
            guard case .agent(_, let blocks) = entry else { return false }
            return blocks.contains { block in
                switch block {
                case .subagent, .planProposal, .reviewResult: return true
                default: return false
                }
            }
        }

        /// The roster entries for the IDs the row names (`AgentChatTranscriptRow.referencedAgentIDs`),
        /// so unrelated roster changes do not redraw it. A dictionary lookup per named ID: this runs
        /// for every drawn row on every transcript body, once per streamed snapshot.
        private static func scopedAgentNames(_ ids: Set<String>, from roster: [String: String]) -> [String: String] {
            guard !roster.isEmpty, !ids.isEmpty else { return [:] }
            var scoped: [String: String] = [:]
            for id in ids {
                if let name = roster[id], !name.isEmpty { scoped[id] = name }
            }
            return scoped
        }
    }

    init(
        row: AgentChatTranscriptRow, delivery: ConversationDelivery?, context: AgentChatTranscriptContext,
        menus: Menus = .init(),
        onRewind: @escaping (ConversationItem, AgentChatRewindMenu.Option) -> Void = { _, _ in },
        onFork: @escaping (AgentChatForkFromHere) -> Void = { _ in }
    ) {
        self.row = row
        self.delivery = delivery
        self.context = context
        self.menus = menus
        self.onRewind = onRewind
        self.onFork = onFork
        self.drawn = Drawn(context, entry: row.entry, referencedAgentIDs: row.referencedAgentIDs)
    }

    nonisolated static func == (lhs: Self, rhs: Self) -> Bool {
        ChatPerf.measure("TranscriptRow.==") {
            lhs.row == rhs.row && lhs.delivery == rhs.delivery && lhs.menus == rhs.menus && lhs.drawn == rhs.drawn
        }
    }

    var body: some View {
        switch row.entry {
        case .user(let item):
            AgentChatUserBubble(
                item: item, delivery: delivery, fetchAttachment: context.fetchAttachment,
                rewind: menus.rewind, onRewind: { onRewind(item, $0) },
                forkFromHere: menus.fork, onFork: onFork)
        case .agent(_, let blocks):
            AgentChatAgentSection(blocks: blocks, context: context)
        case .compaction(let item):
            AgentChatCompactionDivider(item: item)
        }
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
        style.cacheKey = "agentChat"
        return style
    }
}

/// The scrolling transcript column. It follows new output while the reader is at the bottom,
/// text growing in place included, stops the moment they scroll up, and offers a jump back to
/// the latest (CHATUI-009, REQ-CHATUI-016).
struct AgentChatTranscript<Content: View>: View {
    /// Changes whenever the content does (the snapshot's revision).
    var followKey: Int
    var historyCursor: String? = nil
    var loadOlder: ((String) async -> Bool)? = nil
    /// The window `AgentChatTranscriptItems` draws: near the top its hidden rows are drawn
    /// first, before `loadOlder` asks for older history.
    var window: AgentChatTranscriptWindow? = nil
    @ViewBuilder var content: () -> Content
    @State private var follow = AgentChatFollowState()
    @State private var scroller = AgentChatScrollRequester()
    @State private var visible = false
    @State private var historyPaging = AgentChatHistoryPaging()
    @State private var historyTask: Task<Void, Never>?

    private static var bottomID: String { "agent-chat-bottom" }

    var body: some View {
        ChatPerf.measure("AgentChatTranscript.body") { column }
    }

    private var column: some View {
        ScrollViewReader { proxy in
            let tracking = AgentChatFollowTracking(
                follow: $follow, scroller: scroller, requestScroll: { requestScroll(proxy) },
                topChanged: loadHistory)
            ScrollView {
                // Eager on purpose: a LazyVStack re-lays out selectable text on every pass while
                // scrolling, and layout never settles.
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
            .task(id: follow) {
                // Away from the latest, streamed changes are drawn about once a second, and not
                // mid-gesture: a batch landing under a reader flinging to the bottom would leave
                // them short of it. Back at the latest, held changes are drawn at once, and
                // followed.
                guard let window else { return }
                let following = follow.shouldFollowNewOutput
                if window.batchChanges(!following), following {
                    scroller.outputChanged()
                    requestScroll(proxy)
                }
                guard !following, !follow.isUserScrolling else { return }
                while !Task.isCancelled {
                    window.applyBatch()
                    try? await Task.sleep(for: AgentChatTranscriptWindow.batchInterval)
                }
            }
            .onChange(of: follow.isFollowing) { _, following in
                // Back at the latest: older pages revealed while reading back stop being drawn.
                if following { window?.returnToNewestPage() }
            }
            .onChange(of: followKey) { _, _ in
                // Following new output: rows it adds do not widen the window either.
                if follow.shouldFollowNewOutput { window?.returnToNewestPage() }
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

    private func loadHistory(atTop: Bool) {
        let revealing = window?.hasHiddenRows == true
        guard visible, revealing || loadOlder != nil,
            let cursor = historyPaging.request(atTop: atTop, cursor: revealing ? Self.windowCursor : historyCursor)
        else { return }
        if revealing {
            // Rows already loaded: draw the next page now, keeping the reader's place.
            if !follow.shouldFollowNewOutput { scroller.preservePositionOnNextLayout() }
            window?.revealOlder()
            historyPaging.finish()
            return
        }
        guard let loadOlder else { return historyPaging.finish() }
        historyTask = Task {
            let prepended = await loadOlder(cursor)
            guard !Task.isCancelled else { return }
            if prepended {
                if !follow.shouldFollowNewOutput { scroller.preservePositionOnNextLayout() }
                // The page just loaded sits above the first drawn row: draw it, with any
                // streamed changes held until now.
                window?.applyBatch(force: true)
                window?.revealOlder(force: true)
            }
            historyPaging.finish()
            historyTask = nil
        }
    }

    /// The paging request for rows already loaded but not drawn.
    private static var windowCursor: String { "agent-chat-window" }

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
                ChatPerf.event("scroll.geometry")
                if let offset = tracking.geometryChanged(from: old, to: geometry) {
                    position.scrollTo(y: offset)
                }
            }
            .onScrollPhaseChange { oldPhase, phase, context in
                ChatPerf.event("scroll.phase")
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
private struct AgentChatMeshMemberNamesKey: EnvironmentKey {
    static let defaultValue: [String: String] = [:]
}

extension EnvironmentValues {
    /// Mesh member ID to name, for messages from another machine or device ("from Studio").
    /// Each app sets it from the mesh roster it holds; a member without one is "another machine".
    var agentChatMeshMemberNames: [String: String] {
        get { self[AgentChatMeshMemberNamesKey.self] }
        set { self[AgentChatMeshMemberNamesKey.self] = newValue }
    }
}

struct AgentChatUserBubble: View {
    let item: ConversationItem
    var delivery: ConversationDelivery? = nil
    var fetchAttachment: ((String, Int) async -> Data?)? = nil
    /// The ↺ menu's options; nil hides it.
    var rewind: AgentChatRewindMenu? = nil
    var onRewind: (AgentChatRewindMenu.Option) -> Void = { _ in }
    /// Fork from here; nil hides it.
    var forkFromHere: AgentChatForkFromHere? = nil
    var onFork: (AgentChatForkFromHere) -> Void = { _ in }

    @State private var hovering = false
    @Environment(\.agentChatMeshMemberNames) private var meshMemberNames
    @FocusState private var rewindFocused: Bool
    @FocusState private var forkFocused: Bool

    private var text: String {
        if case .userMessage(let text) = item.body { return text }
        return ""
    }

    func storedThumbnail(at index: Int) -> AgentChatStoredThumbnail? {
        guard item.attachments.indices.contains(index),
            item.attachments[index].mime.hasPrefix("image/"), let fetchAttachment
        else { return nil }
        return AgentChatStoredThumbnail(item: item, index: index, fetch: fetchAttachment)
    }

    var body: some View {
        let _ = ChatPerf.event("row.userBubble.body")
        let layout = AgentChatTrailingFraction(fraction: 0.8)
        layout {
            VStack(alignment: .leading, spacing: AgentChatTheme.space8) {
                if let sender = item.sender?.label(meshMemberNames: meshMemberNames) {
                    if item.sender?.source == "trigger" {
                        HStack(spacing: 5) {
                            Image(systemName: "bolt.fill").imageScale(.small).accessibilityHidden(true)
                            Text(sender)
                        }
                        .font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.accentText)
                    } else {
                        Text(sender).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textSecondary)
                    }
                }
                if let status = delivery?.label {
                    Text(status).font(AgentChatTheme.captionFont).foregroundStyle(AgentChatTheme.textSecondary)
                }
                ForEach(Array(item.attachments.enumerated()), id: \.offset) { index, attachment in
                    if let thumbnail = storedThumbnail(at: index) {
                        thumbnail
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
                        .modifier(AgentChatMessageActions(
                            text: text, isUserMessage: true, rewind: rewind, onRewind: onRewind,
                            forkFromHere: forkFromHere, onFork: onFork))
                }
            }
                .padding(.horizontal, AgentChatTheme.space16)
                .padding(.vertical, AgentChatTheme.space12)
                .background(AgentChatTheme.chip, in: Self.shape)
                .overlay(alignment: .topLeading) {
                    HStack(spacing: 0) {
                        if let forkFromHere { forkButton(forkFromHere) }
                        if let rewind { rewindButton(rewind) }
                    }
                    .fixedSize()
                    .alignmentGuide(.leading) { $0.width + 12 }
                    .offset(y: 4)
                }
                // Copy sits under the bubble, where it is found at the end of a long message.
                .modifier(AgentChatCopyBelow(text: text, revealed: hovering))
        }
        .onHover { hovering = $0 }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(item.sender?.label(meshMemberNames: meshMemberNames) ?? "You")
    }

    /// ↺ on hover or keyboard focus: "Rewind to before this message" and the agent's options.
    /// Avoids mounting an AppKit `NSPopUpButton` (`Menu`) for every offscreen/unhovered bubble.
    @ViewBuilder
    private func rewindButton(_ rewind: AgentChatRewindMenu) -> some View {
        let shown = hovering || rewindFocused || forkFocused
        // Keep the control focusable when there is no adjacent Fork button to receive Tab focus
        // (e.g. the first user message).
        if shown || forkFromHere == nil {
            Menu {
                Section(AgentChatRewindMenu.title) { AgentChatRewindItems(rewind: rewind, onRewind: onRewind) }
            } label: {
                Image(systemName: "arrow.counterclockwise")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(AgentChatTheme.textMuted)
                    .frame(width: 24, height: 24)
                    .contentShape(Rectangle())
            }
            .menuIndicator(.hidden)
            .menuStyle(.button)
            .buttonStyle(.plain)
            .fixedSize()
            .opacity(shown ? 1 : 0)
            .focused($rewindFocused)
            .help(AgentChatRewindMenu.buttonLabel)
            .accessibilityLabel(AgentChatRewindMenu.buttonLabel)
        } else {
            Color.clear
                .frame(width: 24, height: 24)
                .accessibilityHidden(true)
        }
    }

    /// Fork from here, beside ↺ on hover or keyboard focus.
    private func forkButton(_ fork: AgentChatForkFromHere) -> some View {
        Button { onFork(fork) } label: {
            Image(systemName: "arrow.triangle.branch")
                .font(.system(size: 12, weight: .medium))
                .foregroundStyle(AgentChatTheme.textMuted)
                .frame(width: 24, height: 24)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .focused($forkFocused)
        .opacity(hovering || rewindFocused || forkFocused ? 1 : 0)
        .help(AgentChatForkFromHere.tooltip)
        .accessibilityLabel(AgentChatForkFromHere.label)
    }

    /// 18 on every corner but the tail, bottom right, which is 6.
    static let shape = UnevenRoundedRectangle(
        topLeadingRadius: AgentChatTheme.radius18, bottomLeadingRadius: AgentChatTheme.radius18,
        bottomTrailingRadius: AgentChatTheme.radius6, topTrailingRadius: AgentChatTheme.radius18,
        style: .continuous)
}

struct AgentChatStoredThumbnail: View {
    let item: ConversationItem
    let index: Int
    let fetch: (String, Int) async -> Data?
    @State private var thumbnail: CGImage?

    func loadPreview() async -> Data? {
        await AgentChatAttachmentPreview.load(item: item, index: index, fetch: fetch)
    }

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
            guard let data = await loadPreview(),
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
/// Caches the measured child size between `sizeThatFits` and `placeSubviews` to avoid double-measuring.
private struct AgentChatTrailingFraction: Layout {
    var fraction: CGFloat

    struct Cache {
        var proposedWidth: CGFloat?
        var childSize: CGSize = .zero
    }

    func makeCache(subviews: Subviews) -> Cache { Cache() }

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) -> CGSize {
        guard let child = subviews.first else { return .zero }
        let width = proposal.width
        let offered = width.map { $0 * fraction }
        let size = child.sizeThatFits(ProposedViewSize(width: offered, height: nil))
        cache.proposedWidth = offered
        cache.childSize = size
        return CGSize(width: width ?? size.width, height: size.height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout Cache) {
        guard let child = subviews.first else { return }
        let offered = bounds.width * fraction
        let size: CGSize
        if let cachedWidth = cache.proposedWidth, abs(cachedWidth - offered) < 0.5 {
            size = cache.childSize
        } else {
            size = child.sizeThatFits(ProposedViewSize(width: offered, height: nil))
            cache.proposedWidth = offered
            cache.childSize = size
        }
        child.place(
            at: CGPoint(x: bounds.maxX, y: bounds.minY), anchor: .topTrailing,
            proposal: ProposedViewSize(width: size.width, height: size.height))
    }
}

/// Everything the agent did in one stretch, across the transcript column.
struct AgentChatAgentSection: View {
    let blocks: [AgentChatBlock]
    let context: AgentChatTranscriptContext
    @State private var disclosure = AgentChatToolDisclosure()

    var body: some View {
        let _ = ChatPerf.event("row.agentSection.body")
        VStack(alignment: .leading, spacing: 0) {
            ForEach(blocks) { block in
                AgentChatBlockView(block: block, context: context)
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
        .environment(\.agentChatToolDisclosure, Binding(get: { disclosure }, set: { updated in
            context.onToolDisclosureChange?()
            disclosure = updated
        }))
        .accessibilityElement(children: .contain)
        .accessibilityLabel(Text(verbatim: context.agentName))
    }
}

struct AgentChatWorkingIndicator: View {
    let agentName: String

    var body: some View {
        TypingDots()
            .frame(height: AgentChatTheme.space24)
            .accessibilityElement(children: .ignore)
            .accessibilityLabel("\(agentName) is working")
    }
}

/// The transcript's last row while a turn runs: the compaction row when the agent is compacting,
/// else the typing dots when the host says the turn is working and nothing live already shows it.
struct AgentChatActivityIndicator: View {
    let agentName: String
    let compacting: AgentChatCompacting?
    let showsWorking: Bool

    var body: some View {
        if let compacting {
            AgentChatCompactionRow(agentName: agentName, sinceMs: compacting.sinceMs, contextUsed: compacting.contextUsed)
        } else if showsWorking {
            AgentChatWorkingIndicator(agentName: agentName)
        }
    }
}

/// The rewind options as menu items, each with its one-line description.
struct AgentChatRewindItems: View {
    let rewind: AgentChatRewindMenu
    let onRewind: (AgentChatRewindMenu.Option) -> Void

    var body: some View {
        ForEach(rewind.options) { option in
            Button {
                onRewind(option)
            } label: {
                Text(option.label)
                Text(option.description)
            }
            .disabled(option.isDisabled)
        }
    }
}

/// An accessibility label only when there is one; nil keeps the view's own.
private struct AgentChatOptionalLabel: ViewModifier {
    let label: String?

    func body(content: Content) -> some View {
        if let label { content.accessibilityLabel(label) } else { content }
    }
}

private struct AgentChatMessageActions: ViewModifier {
    let text: String
    var isUserMessage = false
    /// A user message's rewind options, after Copy in its context menu (long-press on iPhone).
    var rewind: AgentChatRewindMenu? = nil
    var onRewind: (AgentChatRewindMenu.Option) -> Void = { _ in }
    var forkFromHere: AgentChatForkFromHere? = nil
    var onFork: (AgentChatForkFromHere) -> Void = { _ in }
    @State private var hovering = false

    func body(content: Content) -> some View {
        let _ = ChatPerf.event("row.messageActions.body")
        // A user message's Copy button sits below its bubble (`AgentChatUserBubble`).
        VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
            content
            if !isUserMessage { AgentChatCopyButton(text: text, revealed: hovering) }
        }
        .onHover { hovering = $0 }
        .contextMenu {
            ForEach(Array(menu.sections.enumerated()), id: \.offset) { _, section in
                if let title = section.title {
                    Section(title) { menuItems(section.items) }
                } else {
                    menuItems(section.items)
                }
            }
        }
        #if os(iOS)
        .modifier(AgentChatOptionalLabel(label: isUserMessage ? AgentChatMessageActionsCopy.userBubbleLabel(text) : nil))
        #endif
        .accessibilityAction(named: Text("Copy message")) {
            AgentChatPasteboard.copy(text)
        }
        .accessibilityActions {
            if let rewind {
                ForEach(rewind.options.filter { !$0.isDisabled }) { option in
                    Button(option.label) { onRewind(option) }
                }
            }
            if let forkFromHere {
                Button(AgentChatForkFromHere.label) { onFork(forkFromHere) }
            }
        }
    }

    private var menu: AgentChatMessageMenu {
        #if os(iOS)
        AgentChatMessageMenu(touch: true, rewind: rewind, fork: forkFromHere)
        #else
        AgentChatMessageMenu(touch: false, rewind: rewind, fork: forkFromHere)
        #endif
    }

    private func menuItems(_ items: [AgentChatMessageMenu.Item]) -> some View {
        ForEach(Array(items.enumerated()), id: \.offset) { _, item in
            switch item {
            case .copy:
                Button(item.label, systemImage: "doc.on.doc") { AgentChatPasteboard.copy(text) }
            case .rewind(let option):
                Button {
                    onRewind(option)
                } label: {
                    Text(option.label)
                    Text(option.description)
                }
                .disabled(option.isDisabled)
            case .fork(let fork):
                Button(item.label, systemImage: "arrow.triangle.branch") { onFork(fork) }
            }
        }
    }
}

/// A user bubble with its Copy button below it, trailing, when the message has text.
private struct AgentChatCopyBelow: ViewModifier {
    let text: String
    var revealed: Bool

    @ViewBuilder
    func body(content: Content) -> some View {
        if text.isEmpty {
            content
        } else {
            VStack(alignment: .trailing, spacing: AgentChatTheme.space4) {
                content
                AgentChatCopyButton(text: text, revealed: revealed)
            }
        }
    }
}

/// A message's Copy button, shown while `revealed` (the message is hovered), focused, or for the
/// two seconds its check mark shows. On the Mac it keeps its space while hidden.
struct AgentChatCopyButton: View {
    let text: String
    var revealed: Bool
    @State private var hovering = false
    @State private var copied = false
    @FocusState private var focused: Bool

    var body: some View {
        let shown = revealed || hovering || focused || copied
        Group {
            #if os(macOS)
            button.opacity(shown ? 1 : 0)
            #else
            if shown { button }
            #endif
        }
        .task(id: copied) {
            guard copied else { return }
            try? await Task.sleep(for: .seconds(2))
            if !Task.isCancelled { copied = false }
        }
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
        .focused($focused)
        .onHover { hovering = $0 }
        .help("Copy")
        .accessibilityLabel("Copy message")
    }
}

/// One block of an agent's section.
struct AgentChatBlockView: View {
    let block: AgentChatBlock
    let context: AgentChatTranscriptContext

    /// The text of a message or notice.
    static func text(of item: ConversationItem) -> String {
        switch item.body {
        case .assistantMessage(let text), .notice(_, let text): return text
        default: return ""
        }
    }

    var body: some View {
        let _ = ChatPerf.event("row.block.body")
        switch block {
        case .text(let item):
            if case .assistantMessage(let text) = item.body {
                ChatMarkdownView(text: text, agentNames: context.agentNames).equatable()
                    .modifier(AgentChatMessageActions(text: text))
                    .padding(.vertical, 7)
            }
        case .activity(let id, let items):
            AgentChatActivityGroup(id: id, items: items, context: context)
        case .live(let item):
            AgentChatToolStep(item: item, context: context, nested: false)
        case .subagent(let item, let children, let reply, let nested):
            AgentChatSubagentTool(
                item: item, children: children, reply: reply, nested: nested, context: context)
        case .notice(let item):
            if case .notice(let level, let text) = item.body {
                Text(text)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(level == "error" ? AgentChatTheme.error : AgentChatTheme.textMuted)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }
        case .noticeGroup(let id, let level, let text, let items):
            AgentChatNoticeGroupView(group: AgentChatNoticeGroup(id: id, level: level, text: text, items: items))
        case .hook(let item):
            if let line = AgentChatHookLine(item) { AgentChatHookView(item: item, line: line) }
        case .denied(let item):
            if let line = AgentChatDenialLine(item) {
                AgentChatInlineTool(id: "item:" + item.id, parts: [.plain(line.title)], canExpand: line.reason != nil) {
                    if let reason = line.reason {
                        Text(reason)
                            .font(AgentChatTheme.smallFont)
                            .foregroundStyle(AgentChatTheme.textTertiary)
                            .textSelection(.enabled)
                            .padding(.bottom, AgentChatTheme.space8)
                    }
                }
            }
        case .turnDiff(let item):
            if case .turnDiff(let changes) = item.body {
                let parts = AgentChatTurnDiff.parts(changes)
                AgentChatInlineTool(
                    id: "item:" + item.id, parts: parts, accessibleLabel: parts.map(\.text).joined()
                ) {
                    VStack(alignment: .leading, spacing: 0) {
                        ForEach(AgentChatTurnDiff.files(itemId: item.id, changes), id: \.id) { file in
                            AgentChatDiffTool(id: file.id, change: file.change, failed: false, context: context)
                        }
                    }
                }
            }
        case .image(let item):
            if let image = AgentChatGeneratedImage(item) {
                AgentChatGeneratedImageCard(image: image, fetch: context.fetchAttachment)
            }
        case .planProposal(let item):
            AgentChatPlanProposalCard(item: item, actions: context.rewind, turn: context.turn)
        case .questionOutcome(let item):
            if let line = AgentChatAnsweredLine.text(item) {
                Text(line)
                    .font(AgentChatTheme.smallFont)
                    .foregroundStyle(AgentChatTheme.textTertiary)
                    .lineLimit(2)
                    .frame(maxWidth: .infinity, minHeight: 28, alignment: .leading)
            }
        case .reviewStart(let item, let request):
            if context.runningReviewId == request {
                AgentChatReviewStartLine(text: AgentChatReviewResult.startLine(item))
            }
        case .reviewResult(let item, let review):
            AgentChatReviewCard(
                item: item, review: review, rawText: Self.text(of: item), turn: context.turn,
                onOpenFile: context.onOpenFile)
        }
    }
}

/// The Codex plan card: the plan with Implement plan and Keep planning while it is the newest;
/// a "Plan" line that opens in place once implemented or replaced.
private struct AgentChatPlanProposalCard: View {
    let item: ConversationItem
    /// The snapshot and `perform`; nil (View only) hides the buttons.
    let actions: AgentChatRewindActions?
    let turn: ConversationTurn?
    @Environment(\.agentChatFocusComposer) private var focusComposer
    @State private var implementing = false

    private var text: String {
        if case .planProposal(let text) = item.body { return text }
        return ""
    }

    private var state: AgentChatPlanCard.State {
        let snapshot = actions?.snapshot
        return AgentChatPlanCard.state(
            items: snapshot?.items ?? [item], plan: item,
            canImplement: actions != nil && snapshot?.capabilities.implementPlan == true,
            running: snapshot?.isRunning ?? (turn?.status == "running"))
    }

    var body: some View {
        switch state {
        case .collapsed:
            AgentChatInlineTool(id: "item:" + item.id, parts: [.plain(AgentChatPlanCard.title)]) {
                ChatMarkdownView(text: text).equatable()
                    .padding(.bottom, AgentChatTheme.space8)
            }
        case .open, .plain:
            VStack(alignment: .leading, spacing: 12) {
                HStack(spacing: 10) {
                    AgentChatCardLogo(size: 22)
                    Text(AgentChatPlanCard.title).font(AgentChatTheme.titleFont).accessibilityAddTraits(.isHeader)
                }
                ChatMarkdownView(text: text).equatable()
                if state == .open {
                    HStack(spacing: 8) {
                        Button(AgentChatPlanCard.implementLabel, action: implement)
                            .buttonStyle(AgentChatButtonStyle(role: .primary))
                        Button(AgentChatPlanCard.keepPlanningLabel) { focusComposer?() }
                            .buttonStyle(AgentChatButtonStyle(role: .secondary))
                        Spacer(minLength: 0)
                    }
                    .disabled(implementing)
                }
            }
            .padding(16)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(AgentChatTheme.surface)
            .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
            .outline(AgentChatControlsStyle.cardBorder, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius16))
            .accessibilityElement(children: .contain)
            .accessibilityLabel(AgentChatPlanCard.title)
            .padding(.vertical, AgentChatTheme.space6)
        }
    }

    private func implement() {
        guard let actions, !implementing else { return }
        implementing = true
        Task {
            _ = await AgentChatCommands.implementPlan(itemId: item.id, perform: actions.perform)
            implementing = false
        }
    }
}

/// A collapsed run of consecutive equivalent notices: shows the message, count, and time span,
/// and expands chronologically to inspect every preserved original event.
private struct AgentChatNoticeGroupView: View {
    let group: AgentChatNoticeGroup

    var body: some View {
        let part: AgentChatActivityLabel = group.isError
            ? .failure(group.summaryLine)
            : .plain(group.summaryLine)
        AgentChatInlineTool(
            id: "notices:" + group.id,
            parts: [part],
            accessibleLabel: group.summaryLine,
            subtitle: group.timeRangeLabel()
        ) {
            let list = VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
                ForEach(group.items) { item in
                    HStack(alignment: .firstTextBaseline, spacing: AgentChatTheme.space8) {
                        if let ts = item.startedAtMs ?? item.endedAtMs {
                            Text(AgentChatNoticeGroup.formatTimestamp(ts))
                                .font(AgentChatTheme.captionFont)
                                .foregroundStyle(AgentChatTheme.textMuted)
                                .monospacedDigit()
                        }
                        if case .notice(_, let text) = item.body {
                            Text(text)
                                .font(AgentChatTheme.captionFont)
                                .foregroundStyle(group.isError ? AgentChatTheme.error : AgentChatTheme.textSecondary)
                                .textSelection(.enabled)
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            .padding(.bottom, AgentChatTheme.space8)

            if group.items.count > 12 {
                ScrollView {
                    list
                }
                .frame(maxHeight: 240)
            } else {
                list
            }
        }
    }
}

/// "Hook PreToolUse:Bash · exit 0", folded to its output; a hook that blocked or failed is amber
/// and opens to what it said. A running hook ticks.
private struct AgentChatHookView: View {
    let item: ConversationItem
    let line: AgentChatHookLine

    var body: some View {
        AgentChatTicking(running: line.running) { nowMs in
            AgentChatInlineTool(
                id: "item:" + item.id, parts: parts(nowMs: nowMs), accessibleLabel: line.title,
                running: line.running, canExpand: !line.output.isEmpty, fallbackOpen: line.warns
            ) {
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(line.output)
                        .font(AgentChatTheme.monoFont)
                        .foregroundStyle(line.warns ? AgentChatTheme.warningText : AgentChatTheme.textTertiary)
                        .textSelection(.enabled)
                        .fixedSize(horizontal: true, vertical: true)
                }
                .padding(.bottom, AgentChatTheme.space8)
            }
        }
    }

    private func parts(nowMs: Int64) -> [AgentChatActivityLabel] {
        if line.warns { return [.warning(line.title)] }
        guard line.running,
            let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: nil, nowMs: nowMs)
        else { return [.plain(line.title)] }
        return [.plain(line.title + " · " + AgentChatDuration.clock(ms: ms))]
    }
}

/// A generated image: the card enlarges (with the prompt the image model used) and Esc closes.
private struct AgentChatGeneratedImageCard: View {
    let image: AgentChatGeneratedImage
    let fetch: ((String, Int) async -> Data?)?
    @State private var picture: CGImage?
    @State private var enlarged = false

    var body: some View {
        Button { enlarged = true } label: {
            Group {
                if let picture {
                    Image(decorative: picture, scale: 1).resizable().scaledToFit()
                } else {
                    Image(systemName: "photo")
                        .font(.system(size: 22))
                        .foregroundStyle(AgentChatTheme.textMuted)
                        .frame(width: 220, height: 160)
                        .background(AgentChatTheme.surface)
                }
            }
            .frame(maxWidth: 320, maxHeight: 320, alignment: .leading)
            .clipShape(RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .outline(AgentChatTheme.border, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
        .buttonStyle(.plain)
        .accessibilityLabel(image.accessibilityLabel)
        .padding(.vertical, AgentChatTheme.space6)
        .task(id: image.itemId) {
            guard let fetch, let loaded = await image.picture(fetch), !Task.isCancelled else { return }
            picture = loaded
        }
        .sheet(isPresented: $enlarged) {
            VStack(alignment: .leading, spacing: AgentChatTheme.space12) {
                HStack {
                    Text(AgentChatGeneratedImage.dialogTitle).font(AgentChatTheme.titleFont)
                    Spacer()
                    Button("Done") { enlarged = false }
                        .keyboardShortcut(.cancelAction)
                        .accessibilityLabel(AgentChatGeneratedImage.closeLabel)
                }
                if let picture {
                    Image(decorative: picture, scale: 1).resizable().scaledToFit()
                        .accessibilityLabel(image.caption ?? AgentChatGeneratedImage.dialogTitle)
                }
                if let caption = image.caption {
                    Text(caption)
                        .font(AgentChatTheme.smallFont)
                        .foregroundStyle(AgentChatTheme.textSecondary)
                        .textSelection(.enabled)
                }
            }
            .padding(AgentChatTheme.space20)
            .frame(minWidth: 360, idealWidth: 720, minHeight: 280)
            .background(AgentChatTheme.raised)
            .accessibilityElement(children: .contain)
            .accessibilityLabel(AgentChatGeneratedImage.dialogTitle)
        }
    }
}

// MARK: - Inline tools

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

private struct AgentChatToolDisclosureKey: EnvironmentKey {
    static let defaultValue = Binding.constant(AgentChatToolDisclosure())
}

extension EnvironmentValues {
    var agentChatToolDisclosure: Binding<AgentChatToolDisclosure> {
        get { self[AgentChatToolDisclosureKey.self] }
        set { self[AgentChatToolDisclosureKey.self] = newValue }
    }
}

private struct AgentChatInlineTool<Content: View>: View {
    let id: String
    let parts: [AgentChatActivityLabel]
    var accessibleLabel: String? = nil
    var help: String = ""
    var running = false
    var canExpand = true
    var fallbackOpen = false
    /// A muted line under the label: a running subagent's tokens, tool uses and last tool.
    var subtitle: String? = nil
    @ViewBuilder var content: () -> Content

    @Environment(\.agentChatToolDisclosure) private var disclosure
    @FocusState private var focused: Bool
    @State private var hovering = false

    private var isOpen: Bool { disclosure.wrappedValue.isOpen(id, fallback: fallbackOpen) }

    private var lineHeight: CGFloat {
        #if os(iOS)
        44
        #else
        28
        #endif
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            if canExpand {
                Button { disclosure.wrappedValue.toggle(id, fallback: fallbackOpen) } label: { line }
                    .buttonStyle(.plain)
                    .focused($focused)
                    .onHover { hovering = $0 }
                    .accessibilityValue(isOpen ? "Expanded" : "Collapsed")
            } else {
                line
            }
            if let subtitle {
                Text(subtitle)
                    .font(AgentChatTheme.captionFont)
                    .foregroundStyle(AgentChatTheme.textMuted)
                    .monospacedDigit()
                    .lineLimit(1)
                    .padding(.leading, AgentChatTheme.space16)
                    .padding(.bottom, AgentChatTheme.space4)
            }
            if canExpand && isOpen {
                content()
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(.leading, AgentChatTheme.space16)
            }
        }
        .help(help)
    }

    private var line: some View {
        HStack(spacing: AgentChatTheme.space6) {
            Text(formattedLabel)
                .lineLimit(1)
                .truncationMode(.middle)
            if canExpand {
                Image(systemName: isOpen ? "chevron.down" : "chevron.right")
                    .font(.system(size: 10, weight: .semibold))
                    .accessibilityHidden(true)
            }
        }
        .font(AgentChatTheme.smallFont)
        .foregroundStyle(focused || hovering ? AgentChatTheme.textSecondary
            : running ? AgentChatTheme.textMono : AgentChatTheme.textTertiary)
        .frame(maxWidth: .infinity, minHeight: lineHeight, alignment: .leading)
        .contentShape(Rectangle())
        .accessibilityLabel(Text(verbatim: accessibleLabel ?? parts.map(\.accessibilityText).joined()))
    }

    private var formattedLabel: AttributedString {
        var label = AttributedString()
        for part in parts {
            var chunk = AttributedString(part.text)
            switch part {
            case .plain: break
            case .monospace: chunk[AttributeScopes.SwiftUIAttributes.FontAttribute.self] = AgentChatTheme.monoFont
            case .added: chunk[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = AgentChatTheme.addText
            case .removed, .failure: chunk[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = AgentChatTheme.removeText
            case .warning: chunk[AttributeScopes.SwiftUIAttributes.ForegroundColorAttribute.self] = AgentChatTheme.warning
            }
            label += chunk
        }
        return label
    }
}

private struct AgentChatActivityGroup: View {
    let id: String
    let items: [ConversationItem]
    let context: AgentChatTranscriptContext
    @Environment(\.agentChatToolDisclosure) private var disclosure

    var body: some View {
        if items.count == 1, let first = items.first, isStandalone(first) {
            if case .fileChange = first.body {
                AgentChatFileTools(item: first, context: context)
            } else {
                AgentChatToolStep(item: first, context: context, nested: false)
            }
        } else {
            AgentChatInlineTool(
                id: "group:" + id, parts: AgentChatActivity.summaryParts(items),
                fallbackOpen: disclosure.wrappedValue.hasOpenStep(in: items)
            ) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(items) { item in
                        if case .fileChange = item.body {
                            AgentChatFileTools(item: item, context: context)
                        } else {
                            AgentChatToolStep(item: item, context: context, nested: true)
                        }
                    }
                }
            }
        }
    }

    private func isStandalone(_ item: ConversationItem) -> Bool {
        switch item.body {
        case .reasoning: return true
        case .fileChange(let changes): return changes.count == 1
        default: return AgentChatActivity.kind(of: item) == .command
        }
    }
}

private struct AgentChatToolStep: View {
    let item: ConversationItem
    let context: AgentChatTranscriptContext
    let nested: Bool

    var body: some View {
        let running = item.status == .running
        let target = AgentChatActivity.target(item, projectRoot: context.projectRoot)
        let help = if case .command(let command, _, _) = item.body { command } else { target }
        AgentChatTicking(running: running) { nowMs in
            AgentChatInlineTool(
                id: "item:" + item.id, parts: label(target: target, nowMs: nowMs),
                help: help, running: running, canExpand: canExpand
            ) {
                if case .fileChange = item.body {
                    AgentChatFileTools(item: item, context: context)
                } else {
                    AgentChatRawDetail(item: item)
                }
            }
        }
    }

    private var canExpand: Bool {
        if case .reasoning(let text) = item.body {
            return !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        }
        return true
    }

    private func label(target: String, nowMs: Int64) -> [AgentChatActivityLabel] {
        let running = item.status == .running
        let kind = AgentChatActivity.kind(of: item)
        let failed = AgentChatActivity.failed(item)
        var parts: [AgentChatActivityLabel]
        if case .reasoning = item.body {
            parts = [.plain(AgentChatDuration.thoughtTitle(item, nowMs: nowMs))]
        } else {
            let verb = running ? (kind?.runningVerb ?? "Editing") : (kind?.verb ?? "Used")
            parts = [.plain(verb)]
            if !target.isEmpty { parts += [.plain(" "), nested ? .monospace(target) : .plain(target)] }
            if running,
                let ms = AgentChatDuration.elapsedMs(startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs, nowMs: nowMs)
            {
                parts.append(.plain(" " + AgentChatDuration.clock(ms: ms)))
            }
        }
        let row = nested && !running ? AgentChatActivity.row(item, projectRoot: context.projectRoot, nowMs: nowMs) : nil
        if let meta = row?.meta ?? (failed ? "1 failed" : nil) {
            parts += [.plain(", "), failed ? .failure(meta) : .plain(meta)]
        }
        return parts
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
            case .command(let command, let output, let exitCode):
                if command.contains("\n") { block(command) }
                block(output)
                if let exitCode {
                    Text("exit \(exitCode)")
                        .font(AgentChatTheme.captionFont)
                        .foregroundStyle(exitCode == 0 ? AgentChatTheme.textTertiary : AgentChatTheme.removeText)
                }
            case .reasoning:
                switch AgentChatThought.detail(item) {
                case .summary(let paragraphs):
                    ForEach(Array(paragraphs.enumerated()), id: \.offset) { _, paragraph in
                        Text((try? AttributedString(markdown: paragraph)) ?? AttributedString(paragraph))
                            .font(AgentChatTheme.smallFont)
                            .foregroundStyle(AgentChatTheme.textSecondary)
                            .textSelection(.enabled)
                    }
                    .padding(.bottom, AgentChatTheme.space4)
                case .raw(let text):
                    block(text)
                case nil:
                    EmptyView()
                }
            case .webSearch(let query, let results):
                block(query)
                ForEach(Array(AgentChatWebResultRow.rows(results).enumerated()), id: \.offset) { _, result in
                    Link(destination: result.url) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(result.title)
                                .font(AgentChatTheme.smallFont)
                                .foregroundStyle(AgentChatTheme.accentText)
                                .lineLimit(1)
                            Text(result.domain)
                                .font(AgentChatTheme.captionFont)
                                .foregroundStyle(AgentChatTheme.textMuted)
                                .lineLimit(1)
                                .accessibilityHidden(true)
                        }
                    }
                    .accessibilityLabel(result.title)
                    .padding(.bottom, AgentChatTheme.space4)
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
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .padding(.bottom, AgentChatTheme.space8)
        }
    }
}

// MARK: - Diffs

private struct AgentChatFileTools: View {
    let item: ConversationItem
    let context: AgentChatTranscriptContext

    var body: some View {
        if case .fileChange(let changes) = item.body {
            VStack(alignment: .leading, spacing: 0) {
                ForEach(Array(changes.enumerated()), id: \.offset) { _, change in
                    AgentChatDiffTool(
                        id: AgentChatDiff.disclosureID(itemID: item.id, path: change.path), change: change,
                        failed: AgentChatActivity.failed(item), context: context)
                }
            }
        }
    }
}

/// The full path is available to assistive technology and on hover.
private struct AgentChatDiffTool: View {
    let id: String
    let change: ConversationFileChange
    let failed: Bool
    let context: AgentChatTranscriptContext
    @Environment(\.agentChatToolDisclosure) private var disclosure

    private var moreID: String { "more:" + id }

    var body: some View {
        let lines = AgentChatDiff.lines(change)
        let counts = AgentChatDiff.counts(lines)
        let verb = AgentChatDiff.verb(kind: change.kind)
        let diagnostics = AgentChatDiagnostics(change)
        let details = AgentChatActivity.lineCounts(added: counts.added, removed: counts.removed)
            + (failed ? [.plain(", "), .failure("1 failed")] : [])
            + (diagnostics.badge.map { [.plain(" · "), .failure($0)] } ?? [])
        AgentChatInlineTool(
            id: id,
            parts: [.plain(verb + " " + AgentChatDiff.fileName(change.path))] + details,
            accessibleLabel: verb + " " + change.path
                + (AgentChatActivity.lineCounts(added: counts.added, removed: counts.removed)
                    + (failed ? [.plain(", "), .failure("1 failed")] : [])).map(\.accessibilityText).joined()
                + (diagnostics.badge == nil ? "" : ", " + diagnostics.badgeAccessibilityLabel),
            help: change.path
        ) {
            VStack(alignment: .leading, spacing: 0) {
                let showsMoreLines = disclosure.wrappedValue.isOpen(moreID)
                let preview = AgentChatDiff.visible(lines, expanded: showsMoreLines)
                let numbered = !change.hunks.isEmpty
                let language = AgentChatDiff.language(forPath: change.path)
                ForEach(Array(preview.shown.enumerated()), id: \.offset) { _, line in
                    AgentChatDiffRow(line: line, numbered: numbered, language: language)
                }
                HStack(spacing: AgentChatTheme.space12) {
                    if preview.more > 0 && !showsMoreLines {
                        action("\(preview.more) more \(preview.more == 1 ? "line" : "lines")") {
                            disclosure.wrappedValue.toggle(moreID)
                        }
                    }
                    if let open = context.onOpenFile, change.kind != "delete" {
                        action("Open") { open(change.path) }
                    }
                }
                if !diagnostics.rows.isEmpty {
                    AgentChatDiagnosticsList(diagnostics: diagnostics)
                }
            }
            .font(AgentChatTheme.monoFont)
            .textSelection(.enabled)
        }
    }

    private func action(_ title: String, perform: @escaping () -> Void) -> some View {
        Button(action: perform) { Text(title).underline() }
            .buttonStyle(.plain)
            .font(AgentChatTheme.smallFont)
            .foregroundStyle(AgentChatTheme.textTertiary)
            .frame(minHeight: 28)
    }
}

/// The language servers' errors and warnings for an edit, under its diff.
private struct AgentChatDiagnosticsList: View {
    let diagnostics: AgentChatDiagnostics

    var body: some View {
        VStack(alignment: .leading, spacing: AgentChatTheme.space4) {
            ForEach(Array(diagnostics.rows.enumerated()), id: \.offset) { _, row in
                HStack(alignment: .firstTextBaseline, spacing: AgentChatTheme.space8) {
                    Image(systemName: row.isError ? "xmark.octagon" : "exclamationmark.triangle")
                        .foregroundStyle(row.isError ? AgentChatTheme.error : AgentChatTheme.warning)
                        .accessibilityHidden(true)
                    Text(row.location).foregroundStyle(AgentChatTheme.textMuted).monospacedDigit()
                    Text(row.message).foregroundStyle(AgentChatTheme.textSecondary)
                    if let source = row.source {
                        Text(source).foregroundStyle(AgentChatTheme.textMuted)
                    }
                }
                .font(AgentChatTheme.captionFont)
                .accessibilityElement(children: .combine)
                .accessibilityLabel(
                    "\(row.isError ? "Error" : "Warning") at \(row.location): \(row.message)")
            }
        }
        .textSelection(.enabled)
        .padding(.vertical, AgentChatTheme.space6)
        .accessibilityElement(children: .contain)
        .accessibilityLabel(diagnostics.errorCount > 0 ? diagnostics.listTitle : "Diagnostics")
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

/// The subagent's activity and final reply remain under its own line.
private struct AgentChatSubagentTool: View {
    let item: ConversationItem
    let children: [ConversationItem]
    let reply: String?
    let nested: [AgentChatBlock]
    let context: AgentChatTranscriptContext

    var body: some View {
        let end = AgentChatSubagent.endedAtMs(item, turn: context.turn)
        let ticking = item.status == .running && end == nil
        let nestedByID = Dictionary(nested.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        AgentChatTicking(running: ticking) { nowMs in
            AgentChatInlineTool(
                id: "item:" + item.id, parts: label(nowMs: nowMs),
                accessibleLabel: AgentChatSubagent.accessibilityLabel(
                    item, turn: context.turn, nowMs: nowMs, agentNames: context.agentNames),
                running: ticking, subtitle: AgentChatSubagent.progressLine(item)
            ) {
                VStack(alignment: .leading, spacing: 0) {
                    ForEach(children) { child in
                        if case .subagent(let item, let children, let reply, let nested) = nestedByID[child.id] {
                            AgentChatSubagentTool(
                                item: item, children: children, reply: reply, nested: nested, context: context)
                        } else if case .fileChange = child.body {
                            AgentChatFileTools(item: child, context: context)
                        } else if AgentChatTranscriptBuilder.isInlineActivity(child) {
                            AgentChatToolStep(item: child, context: context, nested: true)
                        }
                    }
                    if let reply {
                        Text(reply)
                            .font(AgentChatTheme.smallFont)
                            .foregroundStyle(AgentChatTheme.textSecondary)
                            .textSelection(.enabled)
                            .padding(.bottom, AgentChatTheme.space8)
                    }
                }
            }
        }
    }

    private func label(nowMs: Int64) -> [AgentChatActivityLabel] {
        let title = AgentChatSubagent.title(item, agentNames: context.agentNames)
        let duration = AgentChatSubagent.duration(item, turn: context.turn, nowMs: nowMs)
        let text = [title, duration].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: ", ")
        return AgentChatActivity.failed(item) ? [.plain(text + ", "), .failure("1 failed")] : [.plain(text)]
    }
}

// MARK: - Dividers

/// "Compacted automatically · 165.2k → 13.6k tokens · 0:24" between two rules, or "Earlier
/// messages summarized" when the agent says nothing about it (REQ-CHATUI-015).
struct AgentChatCompactionDivider: View {
    let stats: ConversationCompactionStats?

    /// From the item, so every transcript says what the compaction freed.
    init(item: ConversationItem) {
        if case .compaction(_, let stats) = item.body { self.stats = stats } else { stats = nil }
    }

    var body: some View {
        HStack(spacing: AgentChatTheme.space12) {
            Rectangle().fill(AgentChatTheme.border).frame(height: 1)
            Text(AgentChatCompactionText.divider(stats))
                .font(AgentChatTheme.captionFont)
                .foregroundStyle(AgentChatTheme.textMuted)
                .monospacedDigit()
                .lineLimit(1)
                .layoutPriority(1)
            Rectangle().fill(AgentChatTheme.border).frame(height: 1)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(AgentChatCompactionText.dividerAccessibilityLabel(stats))
    }
}

/// While the agent compacts: what is happening and for how long, where the typing dots would be,
/// so a compaction does not look like a long call.
struct AgentChatCompactionRow: View {
    let agentName: String
    let sinceMs: Int64
    var contextUsed: Int? = nil

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let seconds = max(0, Int((Int64(context.date.timeIntervalSince1970 * 1000) - sinceMs) / 1000))
            HStack(alignment: .top, spacing: AgentChatTheme.space12) {
                ProgressView().controlSize(.small).tint(AgentChatTheme.accent).frame(width: 16, height: 16)
                VStack(alignment: .leading, spacing: 3) {
                    Text(AgentChatCompactionText.liveTitle(seconds: seconds))
                        .font(AgentChatTheme.cardTitleFont).foregroundStyle(AgentChatTheme.textPrimary)
                        .monospacedDigit()
                    Text(AgentChatCompactionText.liveDetail(agentName: agentName, contextUsed: contextUsed))
                        .font(AgentChatTheme.smallFont).foregroundStyle(AgentChatTheme.textTertiary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .padding(.horizontal, 14).padding(.vertical, 12)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(AgentChatTheme.accent.opacity(0.07), in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
            .outline(
                AgentChatTheme.accent.opacity(0.22), in: RoundedRectangle(cornerRadius: AgentChatTheme.radius10))
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("\(agentName) is compacting the conversation")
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
            case .lostConnection, .retryAfterSignIn:
                Image(systemName: "exclamationmark.circle").font(.system(size: 16)).foregroundStyle(AgentChatTheme.error)
                    .accessibilityHidden(true)
                Text(banner == .lostConnection ? AgentChatBanner.lostConnectionTitle(agentName: agentName) : "Message failed")
                    .foregroundStyle(AgentChatTheme.errorText)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let onRetry {
                    Button("Retry", action: onRetry)
                        .buttonStyle(AgentChatBannerButtonStyle(
                            foreground: AgentChatTheme.textPrimary, fill: AgentChatTheme.chip, stroke: .clear))
                }
            case .turnError(let message):
                Image(systemName: "exclamationmark.circle").font(.system(size: 16)).foregroundStyle(AgentChatTheme.error)
                    .accessibilityHidden(true)
                Text(message)
                    .foregroundStyle(AgentChatTheme.errorText)
                    .textSelection(.enabled)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let onRetry {
                    Button("Retry", action: onRetry)
                        .buttonStyle(AgentChatBannerButtonStyle(
                            foreground: AgentChatTheme.textPrimary, fill: AgentChatTheme.chip, stroke: .clear))
                }
            case .signIn:
                AgentChatCardLogo(size: 22)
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
        .outline(stroke, in: RoundedRectangle(cornerRadius: AgentChatTheme.radius14))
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
        case .lostConnection, .retryAfterSignIn, .turnError: return AgentChatTheme.errorBackground
        case .signIn: return AgentChatTheme.surface
        }
    }

    private var stroke: Color {
        switch banner {
        case .usageLimit: return AgentChatTheme.warning.opacity(0.28)
        case .lostConnection, .retryAfterSignIn, .turnError: return AgentChatTheme.error.opacity(0.28)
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
            .outline(stroke, in: RoundedRectangle(cornerRadius: 9))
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

// MARK: - Typing

/// Three dots rising in turn. Static when Reduce Motion is on.
struct TypingDots: View {
    var diameter: CGFloat = 7
    var spacing: CGFloat = 5
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        TimelineView(.animation(paused: reduceMotion)) { context in
            let time = context.date.timeIntervalSinceReferenceDate
            HStack(spacing: spacing) {
                ForEach(0..<3, id: \.self) { index in
                    let lift = reduceMotion ? 0.3 : Self.lift(at: time, delay: Double(index) * 0.15)
                    Circle()
                        .fill(Color.secondary)
                        .frame(width: diameter, height: diameter)
                        .opacity(0.35 + 0.65 * lift)
                        .offset(y: -diameter * 0.45 * lift)
                }
            }
        }
        .accessibilityHidden(true)
    }

    /// One 1.2s cycle per dot: rise and fall over the first half, then rest.
    static func lift(at time: TimeInterval, delay: TimeInterval) -> Double {
        let period = 1.2
        let phase = (time - delay).truncatingRemainder(dividingBy: period)
        let progress = (phase < 0 ? phase + period : phase) / period
        return progress < 0.6 ? sin(progress / 0.6 * .pi) : 0
    }
}
