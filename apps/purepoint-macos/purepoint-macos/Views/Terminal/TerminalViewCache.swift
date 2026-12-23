#if os(macOS)
import AppKit
#else
import UIKit
#endif
import Foundation

/// Caches terminal NSViews by agent ID. Uses hide/show pattern — never
/// creates/destroys views on switch. LRU eviction removes completed agent
/// views after 30s idle.
@Observable
final class TerminalViewCache {
    @ObservationIgnored private var views: [String: TerminalPaneNSView] = [:]
    @ObservationIgnored private var lastAccess: [String: Date] = [:]
    @ObservationIgnored private var evictionTimer: Timer?
    /// The app's current model of an agent, or nil if it does not know it.
    /// Set by the app; a view's own `agent` is a stale creation-time snapshot.
    @ObservationIgnored var agentLookup: ((String) -> AgentModel?)?
    /// The daemon owning an agent; remote agents attach through their machine's forward.
    @ObservationIgnored var clientForAgent: ((String) -> DaemonClient?)?
    /// Whether an agent cannot be reached now (its machine's daemon is unreachable).
    @ObservationIgnored var agentIsUnreachable: ((String) -> Bool)?
    /// Whether something in front of the workspace holds the keyboard (Settings).
    @ObservationIgnored var isCovered: (() -> Bool)?
    /// Terminals created off screen by a hover and not shown yet, capped (PERF-NAV-2).
    @ObservationIgnored private var prewarmed = TerminalPrewarmSet()
    /// Agents whose terminal printed output while it was off screen (a background tab),
    /// since it was last shown. Drives the tab bar's unseen-output dot.
    private(set) var unseenOutput: Set<String> = []
    private static let evictionDelay: TimeInterval = 30

    init() {
        evictionTimer = Timer.scheduledTimer(withTimeInterval: 20, repeats: true) { [weak self] _ in
            self?.evictStale()
        }
    }

    deinit {
        evictionTimer?.invalidate()
        for (_, view) in views {
            view.tearDown()
        }
    }

    /// Get or create a terminal view for an agent.
    func terminalView(for agent: AgentModel) -> TerminalPaneNSView {
        lastAccess[agent.id] = Date()
        // Asked for by a pane: a prewarmed terminal is an ordinary cached one from now on.
        prewarmed.remove(agent.id)

        if let existing = views[agent.id] {
            existing.reconnectIfNeeded()
            return existing
        }
        return makeView(for: agent)
    }

    private func makeView(for agent: AgentModel) -> TerminalPaneNSView {
        let view = TerminalPaneNSView(agent: agent)
        let agentId = agent.id
        if let client = clientForAgent?(agentId) { view.client = client }
        view.agentPresence = { [weak self] in self?.presence(agentId) ?? .unknown }
        view.isCovered = { [weak self] in self?.isCovered?() ?? false }
        view.onBackgroundOutput = { [weak self] in self?.markUnseenOutput(agentId) }
        views[agent.id] = view
        return view
    }

    #if os(macOS)
    /// Creates and attaches the terminals of these agents off screen, so showing them draws a
    /// terminal that already holds its snapshot (PERF-NAV-2). Agents that cannot draw now, or
    /// already have a terminal, are skipped. At most the cap are built; the least recently
    /// prewarmed terminals beyond it are torn down.
    func prewarm(agentIds: [String]) {
        let size = prewarmSize
        let eligible = agentIds.compactMap { agentId -> AgentModel? in
            guard let agent = agentLookup?(agentId),
                TerminalPrewarm.isEligible(
                    agent, hasView: views[agentId] != nil, isUnavailable: agentIsUnreachable?(agentId) ?? true)
            else { return nil }
            return agent
        }
        for agent in eligible.prefix(prewarmed.capacity) {
            let agentId = agent.id
            makeView(for: agent).prewarm(size: size)
            lastAccess[agentId] = Date()
            for evicted in prewarmed.insert(agentId) where views[evicted]?.window == nil {
                remove(agentId: evicted)
            }
        }
    }

    /// The size a terminal on screen has now, so a prewarmed one is created at the size it
    /// will be shown at; a typical pane before any terminal is shown.
    private var prewarmSize: NSSize {
        views.values.first { $0.window != nil && !$0.isHiddenOrHasHiddenAncestor && $0.bounds.width > 1 }?
            .bounds.size ?? NSSize(width: 900, height: 600)
    }
    #endif

    /// Record that an agent's terminal is on screen. Visibility itself is
    /// owned by each pane's container, so sibling grid panes stay shown.
    func show(agentId: String) {
        lastAccess[agentId] = Date()
        if unseenOutput.contains(agentId) { unseenOutput.remove(agentId) }
    }

    /// Writes only on the first chunk after the terminal was last seen, so a busy
    /// background agent does not invalidate observers on every chunk.
    private func markUnseenOutput(_ agentId: String) {
        if !unseenOutput.contains(agentId) { unseenOutput.insert(agentId) }
    }

    /// The agent's terminal if one exists, without marking it accessed or shown.
    func existingView(for agentId: String) -> TerminalPaneNSView? {
        views[agentId]
    }

    /// Check if a terminal exists for an agent.
    func hasView(for agentId: String) -> Bool {
        views[agentId] != nil
    }

    #if os(iOS)
    /// The terminal Focus Content moves to in `window`: the focused pane's, else the first
    /// terminal on screen in layout order. The Mac finds it by walking the window's `NSView`
    /// tree; here the workspace says which agents are on screen and the cache holds their views.
    func terminalToFocus(in workspace: Workspace?, window: UIWindow) -> TerminalPaneNSView? {
        guard let workspace else { return nil }
        for agentId in Self.focusOrder(of: workspace) {
            guard let view = views[agentId], view.terminal != nil, view.window === window,
                view.isShownInHierarchy
            else { continue }
            return view
        }
        return nil
    }

    /// The workspace's agents with the focused pane's first, then the rest in layout order.
    static func focusOrder(of workspace: Workspace) -> [String] {
        let focused = workspace.focusedAgentId
        return (focused.map { [$0] } ?? []) + workspace.agentIds.filter { $0 != focused }
    }
    #endif

    /// Remove a specific agent's terminal view immediately.
    func remove(agentId: String) {
        views[agentId]?.tearDown()
        views[agentId]?.removeFromSuperview()
        views.removeValue(forKey: agentId)
        lastAccess.removeValue(forKey: agentId)
        unseenOutput.remove(agentId)
        prewarmed.remove(agentId)
    }

    /// Evict terminal views for completed/killed/failed agents that haven't
    /// been viewed in evictionDelay seconds and are not currently visible.
    private func presence(_ agentId: String) -> AgentAttachPresence {
        AgentAttachPresence(agentLookup?(agentId))
    }

    private func isAlive(_ agentId: String) -> Bool {
        presence(agentId).isAlive
    }

    private func evictStale() {
        let now = Date()
        var toEvict: [String] = []

        for (id, view) in views {
            // Agent confirmed gone by the daemon and the app — evict immediately
            if view.isAgentGone, !isAlive(id) {
                toEvict.append(id)
                continue
            }
            // Still on screen in some pane
            if view.window != nil && !view.isHidden { continue }
            guard !isAlive(id) else { continue }
            guard let access = lastAccess[id],
                now.timeIntervalSince(access) > Self.evictionDelay
            else { continue }
            toEvict.append(id)
        }

        for id in toEvict {
            views[id]?.tearDown()
            views[id]?.removeFromSuperview()
            views.removeValue(forKey: id)
            lastAccess.removeValue(forKey: id)
            prewarmed.remove(id)
        }
    }
}

#if os(iOS)
private extension UIView {
    /// Neither this view nor any ancestor is hidden, as the Mac's walk skips hidden subtrees.
    var isShownInHierarchy: Bool {
        var view: UIView? = self
        while let current = view {
            if current.isHidden { return false }
            view = current.superview
        }
        return true
    }
}
#endif
