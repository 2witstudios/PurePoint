#if os(macOS)
import AppKit
#else
import UIKit
#endif
import SwiftUI

/// The strip at the top of every pane: its tabs, then the pane's actions.
///
/// Always shown, even for a single tab, so a background agent's state is visible without
/// switching to it and the pane actions never hide behind a hover.
struct PaneTabBar: View {
    let workspaceId: String
    let leafId: Int
    let isFocused: Bool
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry
    @Environment(\.showsWorkspaceSidebarToggle) private var showsWorkspaceSidebarToggle
    @Environment(\.titlebarClearance) private var titlebarClearance
    @State private var isDropTargeted = false
    @State private var tabStripWidth: CGFloat = 0
    @State private var paneWidth: CGFloat = .infinity

    static let height: CGFloat = 30
    fileprivate static let controlForeground = Color(white: 0.75)
    fileprivate static let tabForeground = Color(white: 0.92)

    private var workspace: Workspace? { registry.workspace(id: workspaceId) }
    private var pane: Pane? { workspace?.panes[leafId] }
    private var isPointGuard: Bool { pane?.activeTab?.content == .pointGuard }

    private var isCompact: Bool {
        // Leave room for the action row and a visible part of the tab strip.
        !isPointGuard && paneWidth - titlebarClearance.leading < 184
    }

    var body: some View {
        HStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 0) {
                    ForEach(pane?.tabs ?? []) { surface in
                        PaneTab(
                            workspaceId: workspaceId,
                            surface: surface,
                            isActive: surface.id == pane?.activeTabId,
                            isFocusedPane: isFocused
                        )
                    }
                }
                .onGeometryChange(for: CGFloat.self) { geometry in
                    geometry.size.width
                } action: { width in
                    tabStripWidth = width
                }
            }
            // Hug short tab stacks; shrink to the available viewport when tabs overflow.
            .frame(minWidth: 0, maxWidth: tabStripWidth)
            .layoutPriority(1)
            // Dropping past the last tab appends to this pane.
            .dropDestination(for: String.self) { items, _ in
                guard let surfaceId = items.lazy.compactMap(TabDragPayload.surfaceId(from:)).first else { return false }
                registry.moveTab(workspaceId: workspaceId, surfaceId: surfaceId, toLeaf: leafId)
                return true
            } isTargeted: {
                isDropTargeted = $0
            }

            paneButton(icon: "plus", help: "New Tab", action: newTab)
                .padding(.horizontal, isCompact ? 2 : 4)
                .fixedSize()
            Spacer(minLength: 0)
            Divider()
            actions
                .fixedSize(horizontal: true, vertical: false)
        }
        // In a narrow top-left pane the window controls need their own row.
        .padding(.leading, isCompact ? 0 : titlebarClearance.leading)
        .frame(height: Self.height)
        .padding(.top, isCompact ? titlebarClearance.height : 0)
        .frame(minWidth: isPointGuard ? nil : 0, maxWidth: isPointGuard ? nil : .infinity)
        .onGeometryChange(for: CGFloat.self) {
            $0.size.width
        } action: {
            paneWidth = $0
        }
        .background(isDropTargeted ? Color.accentColor.opacity(0.12) : Color(nsColor: Theme.tabBarBackground))
        .overlay(alignment: .bottom) { Divider().allowsHitTesting(false) }
        .environment(\.colorScheme, .dark)
    }

    private var actions: some View {
        HStack(spacing: isCompact ? 0 : 2) {
            if isPointGuard {
                PointGuardPaneControls(model: appState.pointGuardChat)
            }
            if let workspace, workspace.root.canSplit(axis: .vertical) {
                paneButton(icon: "rectangle.split.2x1", help: "Split Right") { split(.vertical) }
            }
            if let workspace, workspace.root.canSplit(axis: .horizontal) {
                paneButton(icon: "rectangle.split.1x2", help: "Split Below") { split(.horizontal) }
            }
            if (workspace?.paneCount ?? 1) > 1 {
                paneButton(icon: "xmark.rectangle", help: "Close Pane", action: closePane)
            }
            // The hidden workspace sidebar reopens from the strip's trailing end, where its header sat.
            if showsWorkspaceSidebarToggle, workspace?.root.topTrailingLeafId == leafId {
                WorkspaceSidebarToggle()
            }
        }
        .padding(.horizontal, isCompact ? 2 : 4)
    }

    private func paneButton(icon: String, help: String, action: @escaping () -> Void) -> TabBarButton {
        TabBarButton(
            icon: icon, help: help, width: isCompact ? 18 : 24,
            foreground: Self.controlForeground, action: action)
    }

    private func newTab() {
        registry.pendingPaletteSurfaceId = registry.newTab(workspaceId: workspaceId, leafId: leafId)
    }

    private func split(_ axis: PaneSplitNode.Axis) {
        registry.setFocus(workspaceId: workspaceId, leafId: leafId)
        registry.split(workspaceId: workspaceId, leafId: leafId, axis: axis)
        registry.pendingPaletteSurfaceId = registry.workspace(id: workspaceId)?.focusedSurface?.id
    }

    private func closePane() {
        guard let pane else { return }
        TabCloseConfirmation.close(pane.tabs, in: workspaceId, appState: appState, registry: registry) {
            [registry, workspaceId, leafId] in
            registry.closePane(workspaceId: workspaceId, leafId: leafId)
        }
    }
}

/// One tab: kind/status icon, name, and a trailing slot that shows the close button on the
/// active or hovered tab and the unseen-output dot otherwise.
private struct PaneTab: View {
    let workspaceId: String
    let surface: Surface
    let isActive: Bool
    let isFocusedPane: Bool
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry
    @Environment(TerminalViewCache.self) private var viewCache
    @State private var isHovered = false
    @State private var isDropTargeted = false

    private var agent: AgentModel? { surface.content.agentId.flatMap { appState.observedAgent(byId: $0) } }
    /// What a tab waiting on its spawn is called until the agent arrives (PERF-AG-1).
    private var placeholderTitle: String? {
        appState.projectState(forWorkspace: workspaceId, registry: registry)?
            .placeholder(workspaceId: workspaceId, surface: surface)?.title
    }

    private var hasUnseenOutput: Bool {
        guard !isActive, let agentId = surface.content.agentId else { return false }
        return viewCache.unseenOutput.contains(agentId)
    }

    var body: some View {
        HStack(spacing: 6) {
            icon
                .font(.system(size: 11, weight: .medium))
                .frame(width: 14)
            Text(title)
                .font(.system(size: 12))
                .lineLimit(1)
                .truncationMode(.tail)
            trailingSlot
                .frame(width: 16, height: 16)
        }
        .padding(.leading, 10)
        .padding(.trailing, 6)
        .frame(minWidth: 84, maxWidth: 200, maxHeight: .infinity)
        .foregroundStyle(textStyle)
        .background(isActive ? Color(nsColor: TerminalTheme.background) : Color.clear)
        .overlay(alignment: .top) {
            if isActive && isFocusedPane {
                Rectangle().fill(Color.accentColor).frame(height: 2)
            }
        }
        .overlay(alignment: .leading) {
            if isDropTargeted {
                Rectangle().fill(Color.accentColor).frame(width: 2)
            }
        }
        .overlay(alignment: .trailing) { Divider() }
        .contentShape(Rectangle())
        .onHover { isHovered = $0 }
        .onTapGesture { registry.selectTab(workspaceId: workspaceId, surfaceId: surface.id) }
        .onMiddleClick { close() }
        .help(helpText)
        #if os(macOS)
        .draggable(TabDragPayload.string(for: surface.id)) {
            Text(title).font(.system(size: 12)).padding(6)
        }
        // Dropping on a tab inserts before it.
        .dropDestination(for: String.self) { items, _ in
            guard let moved = items.lazy.compactMap(TabDragPayload.surfaceId(from:)).first, moved != surface.id
            else { return false }
            registry.moveTab(workspaceId: workspaceId, surfaceId: moved, before: surface.id)
            return true
        } isTargeted: {
            isDropTargeted = $0
        }
        #else
        // UIKit drag and drop (and the tab's taps and hover) on iPad; dropping inserts before it.
        .overlay {
            TabDragDropInteraction(
                surfaceId: surface.id, title: title, closeVisible: isActive || isHovered,
                isHovered: $isHovered, isDropTargeted: $isDropTargeted,
                onSelect: { registry.selectTab(workspaceId: workspaceId, surfaceId: surface.id) },
                onDrop: { moved in registry.moveTab(workspaceId: workspaceId, surfaceId: moved, before: surface.id) })
        }
        #endif
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(isActive ? [.isButton, .isSelected] : .isButton)
        .accessibilityLabel(helpText)
        .accessibilityIdentifier("pane-tab-\(surface.id)")
        .accessibilityAction(named: "Close Tab") { close() }
    }

    // MARK: - Pieces

    @ViewBuilder
    private var icon: some View {
        switch surface.content {
        case .agent:
            if let agent, agent.agentType == "terminal" {
                Image(systemName: "terminal")
                    .foregroundStyle(agent.status.isAlive ? Color.secondary : Color(nsColor: .systemRed))
            } else if let agent, !agent.status.isAlive {
                Image(systemName: "xmark.circle").foregroundStyle(Color(nsColor: .systemRed))
            } else {
                Image("PurePointLogo")
                    .resizable()
                    .scaledToFit()
                    .frame(width: 11, height: 11)
                    .accessibilityHidden(true)
            }
        case .pointGuard:
            Image(systemName: "bubble.left.and.bubble.right").foregroundStyle(.secondary)
        case .file:
            Image(systemName: "doc.text").foregroundStyle(.secondary)
        case .browser:
            Image(systemName: "globe").foregroundStyle(.secondary)
        case .empty:
            Image(systemName: placeholderTitle == nil ? "magnifyingglass" : "hourglass").foregroundStyle(.secondary)
        }
    }

    @ViewBuilder
    private var trailingSlot: some View {
        if isActive || isHovered {
            Button(action: close) {
                Image(systemName: "xmark")
                    .font(.system(size: 9, weight: .semibold))
                    .frame(width: 16, height: 16)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .foregroundStyle(.secondary)
            .accessibilityLabel("Close Tab")
        } else if hasUnseenOutput {
            Circle()
                .fill(Color.accentColor)
                .frame(width: 6, height: 6)
                .accessibilityHidden(true)
        }
    }

    private var title: String {
        switch surface.content {
        case .agent(let agentId):
            return agent?.displayName ?? placeholderTitle ?? agentId
        case .pointGuard:
            return "Point Guard"
        case .file(let path):
            return path.map { ($0 as NSString).lastPathComponent } ?? "Files"
        case .browser(_, let url):
            return BrowserAddress.tabTitle(for: url)
        case .empty:
            return placeholderTitle ?? "New Tab"
        }
    }

    private var textStyle: Color {
        if isActive || hasUnseenOutput { return PaneTabBar.tabForeground }
        return PaneTabBar.controlForeground
    }

    private var helpText: String {
        var parts = [title]
        if let agent {
            parts.append(agent.status.isAlive ? "running" : "exited")
        }
        if hasUnseenOutput { parts.append("new output") }
        return parts.joined(separator: " — ")
    }

    private func close() {
        TabCloseConfirmation.close([surface], in: workspaceId, appState: appState, registry: registry) {
            [registry, workspaceId, surface] in
            registry.closeTab(workspaceId: workspaceId, surfaceId: surface.id)
        }
    }
}

/// An icon button in the window's top strips: the pane tab bar, the workspace sidebar header and the sidebar toggle.
struct TabBarButton: View {
    let icon: String
    let help: String
    var width: CGFloat = 24
    var foreground: Color = .secondary
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            Image(systemName: icon)
                .font(.system(size: 11))
                .frame(width: width, height: 22)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(foreground)
        .help(help)
        .accessibilityLabel(help)
        .accessibilityIdentifier("pane-action-\(help)")
    }
}

/// Drag payload for a tab. Tabs only move within a workspace, and surface IDs are unique
/// there, so the ID alone identifies the tab; the prefix keeps stray text drops out.
nonisolated enum TabDragPayload {
    private static let prefix = "purepoint-tab:"

    static func string(for surfaceId: Int) -> String { prefix + String(surfaceId) }

    static func surfaceId(from string: String) -> Int? {
        guard string.hasPrefix(prefix) else { return nil }
        return Int(string.dropFirst(prefix.count))
    }
}

/// Asks before closing tabs would lose something: unsaved edits in a file tab, or — when
/// a whole pane goes — more than one running agent (one is what closing a tab does anyway).
@MainActor
enum TabCloseConfirmation {
    /// Run `close` once the user agreed, or at once when closing loses nothing. The Mac asks
    /// with a modal alert; the iPad, which has no modal run loop, closes from the alert's
    /// button instead.
    static func close(
        _ tabs: [Surface], in workspaceId: String, appState: AppState, registry: WorkspaceRegistry,
        perform close: @escaping @MainActor () -> Void
    ) {
        #if os(macOS)
        guard confirm(closing: tabs, in: workspaceId, appState: appState, registry: registry) else { return }
        close()
        #else
        let reasons = reasons(closing: tabs, in: workspaceId, appState: appState, registry: registry)
        guard !reasons.isEmpty else {
            close()
            return
        }
        if var presenter = NSApp.keyWindow?.rootViewController {
            while let presented = presenter.presentedViewController { presenter = presented }
            presenter.present(alert(closing: tabs.count, reasons: reasons, close: close), animated: true)
        }
        #endif
    }

    /// What closing `tabs` would lose, or nothing when it needs no confirmation.
    static func reasons(
        closing tabs: [Surface], in workspaceId: String, appState: AppState, registry: WorkspaceRegistry
    ) -> [String] {
        let running = tabs.compactMap(\.content.agentId).filter {
            appState.agent(byId: $0)?.status.isAlive ?? false
        }
        let unsaved = tabs.compactMap { tab -> String? in
            guard case .file = tab.content,
                let session = registry.fileTabs.existingSession(workspaceId: workspaceId, surfaceId: tab.id),
                session.hasUnsavedChanges
            else { return nil }
            return session.editor.currentFile?.name ?? "a file"
        }
        guard running.count > 1 || !unsaved.isEmpty else { return [] }

        var reasons: [String] = []
        if running.count > 1 { reasons.append("\(running.count) running agents will be stopped.") }
        if !unsaved.isEmpty {
            reasons.append("Unsaved changes to \(unsaved.joined(separator: ", ")) will be lost.")
        }
        return reasons
    }

    #if os(macOS)
    static func confirm(
        closing tabs: [Surface], in workspaceId: String, appState: AppState, registry: WorkspaceRegistry
    ) -> Bool {
        let reasons = reasons(closing: tabs, in: workspaceId, appState: appState, registry: registry)
        guard !reasons.isEmpty else { return true }

        let alert = NSAlert()
        alert.messageText = tabs.count > 1 ? "Close this pane?" : "Close this tab?"
        alert.informativeText = reasons.joined(separator: " ")
        alert.alertStyle = .warning
        alert.addButton(withTitle: tabs.count > 1 ? "Close Pane" : "Close Tab")
        alert.addButton(withTitle: "Cancel")
        return alert.runModal() == .alertFirstButtonReturn
    }
    #else
    /// The Mac's confirmation as a UIKit alert: the close button runs `close`.
    static func alert(
        closing count: Int, reasons: [String], close: @escaping @MainActor () -> Void
    ) -> UIAlertController {
        let alert = UIAlertController(
            title: count > 1 ? "Close this pane?" : "Close this tab?",
            message: reasons.joined(separator: " "), preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: count > 1 ? "Close Pane" : "Close Tab", style: .destructive) { _ in close() })
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        return alert
    }
    #endif
}

private struct MiddleClickModifier: ViewModifier {
    let action: () -> Void

    func body(content: Content) -> some View {
        content.overlay(MiddleClickCatcher(action: action))
    }
}

#if os(macOS)
/// Catches only the middle mouse button; every other event passes through to SwiftUI.
private struct MiddleClickCatcher: NSViewRepresentable {
    let action: () -> Void

    func makeNSView(context: Context) -> CatcherView {
        let view = CatcherView()
        view.action = action
        return view
    }

    func updateNSView(_ nsView: CatcherView, context: Context) {
        nsView.action = action
    }

    final class CatcherView: NSView {
        var action: (() -> Void)?

        override func hitTest(_ point: NSPoint) -> NSView? {
            NSApp.currentEvent?.type == .otherMouseDown ? super.hitTest(point) : nil
        }

        override func otherMouseDown(with event: NSEvent) {
            if event.buttonNumber == 2 { action?() }
        }
    }
}
#else
/// UIKit delivers no middle-button clicks to a view, so on iOS the catcher is a no-op and the
/// tab keeps its close button.
private struct MiddleClickCatcher: View {
    let action: () -> Void

    var body: some View { EmptyView() }
}
#endif

extension View {
    fileprivate func onMiddleClick(perform action: @escaping () -> Void) -> some View {
        modifier(MiddleClickModifier(action: action))
    }
}
