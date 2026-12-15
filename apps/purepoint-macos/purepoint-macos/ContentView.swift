import Combine
import SwiftUI

struct ContentView: View {
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry
    @Environment(TerminalViewCache.self) private var viewCache
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage(SidebarWidth.preferenceKey) private var preferredSidebarWidth = Double(SidebarWidth.ideal)
    @AppStorage(SidebarWidth.expandedKey) private var expandedSidebarWidth = Double(SidebarWidth.ideal)
    @State private var sidebarDrag: CGFloat?
    @State private var sidebarCapacity = SidebarWidth.maximum
    @State private var selection: SidebarSelection? = .nav(.dashboard)
    @AppStorage(SidebarVisibility.sidebarKey) private var sidebarVisible = true
    #if os(macOS)
    @State private var sidebarOutlineView: NSOutlineView?
    #else
    @State private var sidebarOutlineView: UIView?
    #endif
    /// A focus request that arrived while the sidebar was hidden, waiting for its outline view to join a window.
    @State private var sidebarFocusPending = false

    /// Clears the traffic-light buttons, which sit over the top of the sidebar.
    private let trafficLightInset: CGFloat = 28
    #if os(macOS)
    /// Puts the sidebar toggle just past the traffic-light buttons.
    private let sidebarToggleLeadingInset: CGFloat = 72
    /// Clears the traffic lights and the sidebar toggle when the sidebar is hidden and the detail starts at the left edge.
    private let hiddenSidebarLeadingInset: CGFloat = 100
    /// The band the sidebar toggle sits in, as tall as the title bar.
    private var sidebarToggleBand: CGFloat { trafficLightInset }
    #else
    /// The window's top safe area: the status bar, when the window reaches it.
    @State private var topSafeArea: CGFloat = 0
    /// Where the iPadOS window controls (the iPad's traffic lights) end: below them, and to
    /// their right. Zero when the window shows none.
    @State private var windowControls = WindowControlsInsets()

    /// Puts the sidebar toggle just past the window controls, as the Mac's sits past its traffic lights.
    private var sidebarToggleLeadingInset: CGFloat { windowControls.leading + 8 }
    /// Clears the window controls and the sidebar toggle when the sidebar is hidden and the detail
    /// starts at the left edge, as the Mac clears its traffic lights.
    private var hiddenSidebarLeadingInset: CGFloat { sidebarToggleLeadingInset + trafficLightInset }

    /// The sidebar's rows start where the Mac's do, below a band as tall as the title bar that
    /// holds the sidebar toggle, or below the window controls when those reach lower.
    private var sidebarTopInset: CGFloat {
        max(trafficLightInset, windowControls.bottom - topSafeArea)
    }
    private var sidebarToggleBand: CGFloat { sidebarTopInset }
    #endif

    var body: some View {
        @Bindable var appState = appState

        GeometryReader { geometry in
            let capacity = SidebarWidth.capacity(windowWidth: geometry.size.width)
            let base = SidebarWidth.visible(preference: preferredSidebarWidth, capacity: capacity)
            let sidebarWidth = sidebarVisible
                ? sidebarDrag.map { SidebarWidth.preview(base + $0, capacity: capacity) } ?? base : 0
            let rail = sidebarWidth < SidebarWidth.railPresentationThreshold
            let clearance = max(0, hiddenSidebarLeadingInset - sidebarWidth)

            HStack(spacing: 0) {
                if sidebarVisible {
                    SidebarView(
                        selection: $selection, width: sidebarWidth, onOpenProjects: openSidebarProjects,
                        onOutlineViewReady: { outlineView in
                            DispatchQueue.main.async {
                                guard outlineView.window != nil else { return }
                                sidebarOutlineView = outlineView
                                if sidebarFocusPending { focusSidebarOutline() }
                            }
                        }
                    )
                    .padding(.top, sidebarToggleBand)
                    .frame(width: sidebarWidth)
                    .frame(maxHeight: .infinity)
                    #if os(macOS)
                    .background(Color(nsColor: Theme.sidebarBackground))
                    #else
                    .background(Color(nsColor: Theme.sidebarBackground).ignoresSafeArea())
                    #endif

                    Rectangle()
                        .fill(Color.primary.opacity(0.06))
                        .frame(width: 1)
                        #if os(iOS)
                        .ignoresSafeArea()
                        #endif
                }

                DetailView(selection: $selection)
                    .environment(\.titlebarClearance, clearance > 0
                        ? TitlebarClearance(leading: clearance, height: sidebarToggleBand) : .none)
                    #if os(iOS)
                    .background(alignment: .top) {
                        Color(nsColor: Theme.statusBarBand)
                            .frame(height: topSafeArea)
                            .offset(y: -topSafeArea)
                    }
                    #endif
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
            }
            .overlay(alignment: .topLeading) {
                if sidebarVisible, capacity >= SidebarWidth.minimumExpanded {
                    SidebarResizeHandle(
                        width: sidebarWidth, capacity: capacity,
                        onResize: { sidebarDrag = $0 },
                        onCommit: { commitSidebarWidth(base + $0, capacity: capacity) },
                        onCancel: { sidebarDrag = nil },
                        onToggleRail: {
                            commitSidebarWidth(base == SidebarWidth.rail ? expandedSidebarWidth : SidebarWidth.rail,
                                               capacity: capacity)
                        }
                    )
                    .padding(.top, sidebarToggleBand)
                    .offset(x: sidebarWidth + 0.5 - SidebarResizeHandle.hitWidth / 2)
                }
            }
            .onChange(of: sidebarVisible) { _, visible in
                if !visible {
                    sidebarDrag = nil
                    sidebarOutlineView = nil
                }
            }
            .onChange(of: capacity, initial: true) { _, value in sidebarCapacity = value }
            .onChange(of: rail) { _, inRail in
                if inRail { sidebarOutlineView = nil }
            }
        }
        // One spot whether the sidebar is shown or not: in the sidebar's top band, or the detail's leading gutter.
        .overlay(alignment: .topLeading) {
            TabBarButton(icon: "sidebar.left", help: sidebarVisible ? "Hide Sidebar" : "Show Sidebar") {
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
                    sidebarDrag = nil
                    sidebarVisible.toggle()
                }
            }
            .frame(height: sidebarToggleBand)
            .padding(.leading, sidebarToggleLeadingInset)
        }
        #if os(macOS)
        // The configurator makes the content view span the title bar; this drops the inset that leaves.
        .ignoresSafeArea(.container, edges: .top)
        #else
        // iPad content stays below the status bar or window controls, where the Mac's sits below
        // its title bar; only the column fills reach the window edges. At the bottom it runs to
        // the window edge as the Mac's does: the home indicator floats over it, as over any
        // full-screen content, and the keyboard still insets it.
        .ignoresSafeArea(.container, edges: .bottom)
        .onGeometryChange(for: CGFloat.self) { $0.safeAreaInsets.top } action: { topSafeArea = $0 }
        .background(WindowControlsProbe { windowControls = $0 }.ignoresSafeArea())
        .background(Color(nsColor: .windowBackgroundColor).ignoresSafeArea())
        #endif
        .background(WindowChromeConfigurator())
        .navigationTitle("")
        #if os(iOS) && DEBUG
        .task {
            if let debugSelection = await DebugLaunchArguments.current.selectAgentWorkspace(registry: registry) {
                selection = debugSelection
            }
        }
        .task {
            await DebugLaunchArguments.current.runOpen(appState: appState) { selection = $0 }
        }
        #endif
        .task {
            while !Task.isCancelled {
                appState.updateAgentSignals()
                do { try await Task.sleep(for: .seconds(1)) } catch { return }
            }
        }
        .overlay(alignment: .bottom) {
            if let toast = appState.toast {
                ErrorToast(
                    message: toast.text,
                    grant: toast.grant == nil ? nil : (MeshGrants.Text.grant, { appState.reviewToastGrant() })
                ) { appState.dismissToast() }
                    .id(toast.id)
            }
        }
        .confirmationDialog(
            appState.pendingMeshGrant?.title ?? "",
            isPresented: Binding(
                get: { appState.pendingMeshGrant != nil }, set: { if !$0 { appState.pendingMeshGrant = nil } }),
            presenting: appState.pendingMeshGrant
        ) { draft in
            // The dialog clears `pendingMeshGrant` as it closes: sign the draft it showed.
            Button(MeshGrants.Text.draftConfirm) { Task { await appState.confirmMeshGrant(draft) } }
            Button("Cancel", role: .cancel) { appState.pendingMeshGrant = nil }
        } message: { draft in
            Text(draft.message)
        }
        .animation(.easeInOut(duration: 0.2), value: appState.toast)
        .overlay {
            if appState.showSettings {
                Color.black.opacity(0.3)
                    .ignoresSafeArea()
                    .onTapGesture { appState.showSettings = false }

                SettingsView()
                    .clipShape(RoundedRectangle(cornerRadius: 12))
                    .shadow(color: .black.opacity(0.3), radius: 20, y: 10)
                    #if os(macOS)
                    .onExitCommand { appState.showSettings = false }
                    #else
                    .onKeyPress(.escape) { appState.showSettings = false; return .handled }
                    #endif
                    .transition(.opacity.combined(with: .scale(scale: 0.95)))
            }
        }
        .animation(.easeInOut(duration: 0.2), value: appState.showSettings)
        .onReceive(NotificationCenter.default.publisher(for: .hotkeyAction)) { notification in
            guard let action = notification.userInfo?["action"] as? HotkeyAction else { return }
            handleHotkeyAction(action)
        }
        // The iPad never hosts Point Guard, so it has no hosted working directory (IPAD-011).
        #if os(macOS)
        .onReceive(appState.pointGuardService.$activeCwd.removeDuplicates()) { cwd in
            let root = cwd.isEmpty ? nil : URL(fileURLWithPath: cwd).standardizedFileURL.path
            guard root != appState.pointGuardRoot else { return }
            appState.updatePointGuardRoot(cwd)
            if selection == .nav(.dashboard) {
                appState.activatePointGuardWorkspace()
            }
        }
        #endif
        .onChange(of: appState.pendingSignalDestination) { _, _ in
            selectSignalDestination()
        }
        .onChange(of: appState.pendingSelectAgentId) { _, agentId in
            guard agentId != nil else { return }
            selectPendingAgentIfReady()
        }
        .onChange(of: registry.workspacesByProject) { _, _ in
            // Closing a workspace's last tab removes the workspace; fall back to the dashboard
            // rather than leaving a dangling selection, whichever path closed it.
            if case .workspace(let id) = selection, registry.workspace(id: id) == nil {
                selection = .nav(.dashboard)
            }
            // A spawn's workspace only exists once the manifest lands and reconcile runs.
            selectPendingAgentIfReady()
            selectPendingWorkspaceIfReady()
        }
        .onChange(of: appState.pendingSelectWorkspaceId, initial: true) { _, workspaceId in
            guard workspaceId != nil else { return }
            selectPendingWorkspaceIfReady()
        }
        .onChange(of: appState.worktreeSelectionToRestore, initial: true) { _, worktreeSelection in
            guard let worktreeSelection, selection == .nav(.dashboard) else { return }
            selection = worktreeSelection
        }
        .onChange(of: appState.pendingSelectWorktree) { _, worktreeSelection in
            guard let worktreeSelection else { return }
            appState.pendingSelectWorktree = nil
            selection = worktreeSelection
        }
        .onChange(of: appState.pendingSelectProjectGroup) { _, groupSelection in
            // A selected project row whose project ID changed (published) stays selected.
            guard let groupSelection else { return }
            appState.pendingSelectProjectGroup = nil
            selection = groupSelection
        }
        .sheet(item: Bindable(appState).publishProject) { model in
            PublishProjectSheet(model: model).environment(appState)
        }
        .sheet(item: Bindable(appState).openAtComputer) { model in
            OpenAtComputerSheet(model: model).environment(appState)
        }
        .sheet(item: Bindable(appState).newWorktree) { model in
            NewWorktreeSheet(model: model).environment(appState)
        }
        .onChange(of: selection) { _, newValue in
            // A sidebar click has already applied this in the same transaction (one body
            // pass); programmatic selections are applied here.
            appState.applySidebarSelection(newValue)
        }
    }

    /// Restore the last session's workspace as soon as reconcile has produced it.
    private func selectPendingWorkspaceIfReady() {
        guard let workspaceId = appState.resolvePendingWorkspaceSelection() else { return }
        selection =
            registry.workspace(id: workspaceId)?.isPointGuard == true ? .nav(.dashboard) : .workspace(workspaceId)
    }

    private func selectSignalDestination() {
        guard let destination = appState.pendingSignalDestination else { return }
        // Consume once. Ambiguous or expired destinations never fall back to global ID lookup.
        appState.pendingSignalDestination = nil
        guard let project = appState.projectState(forRoot: destination.projectID),
            let agent = project.agent(byId: destination.agentID),
            destination.matches(agent.signal), agent.status.isAlive, !agent.suspended, !project.isUnavailable,
            let target = AgentSignalRouting.target(for: destination, among: appState.signalRoutingTargets)
        else { return }
        appState.activeProjectRoot = destination.projectID
        registry.selectTab(workspaceId: target.workspaceID, surfaceId: target.surfaceID)
        registry.setFocus(workspaceId: target.workspaceID, leafId: target.leafID)
        selection = registry.workspace(id: target.workspaceID)?.isPointGuard == true
            ? .nav(.dashboard) : .workspace(target.workspaceID)
    }

    /// Resolve a just-spawned agent to the workspace that now holds it.
    private func selectPendingAgentIfReady() {
        guard let agentId = appState.pendingSelectAgentId,
            let workspaceId = registry.workspaceId(forAgent: agentId)
        else { return }

        appState.pendingSelectAgentId = nil
        appState.pendingFocusAgentId = agentId
        selection =
            registry.workspace(id: workspaceId)?.isPointGuard == true ? .nav(.dashboard) : .workspace(workspaceId)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
            appState.pendingFocusAgentId = nil
        }
    }

    private func commitSidebarWidth(_ width: CGFloat, capacity: CGFloat) {
        let settled = SidebarWidth.settle(width, capacity: capacity)
        withAnimation(reduceMotion ? nil : .easeOut(duration: 0.18)) {
            preferredSidebarWidth = settled
            if settled > SidebarWidth.rail { expandedSidebarWidth = settled }
            sidebarDrag = nil
        }
    }

    private func openSidebarProjects() {
        guard sidebarCapacity >= SidebarWidth.minimumExpanded else { return }
        sidebarFocusPending = true
        sidebarVisible = true
        commitSidebarWidth(max(200, expandedSidebarWidth), capacity: sidebarCapacity)
    }

    private func focusSidebarOutline() {
        guard let outline = sidebarOutlineView, let window = outline.window else { return }
        sidebarFocusPending = false
        #if os(macOS)
        if outline.selectedRow >= 0 { outline.scrollRowToVisible(outline.selectedRow) }
        #else
        if let outline = outline as? UICollectionView, let selected = outline.indexPathsForSelectedItems?.first {
            outline.scrollToItem(at: selected, at: .centeredVertically, animated: false)
        }
        #endif
        window.makeFirstResponder(outline)
    }

    // MARK: - Hotkey Dispatch

    private func handleHotkeyAction(_ action: HotkeyAction) {
        switch action {
        case .focusSidebar:
            if SidebarWidth.visible(preference: preferredSidebarWidth, capacity: sidebarCapacity) == SidebarWidth.rail {
                openSidebarProjects()
            } else if sidebarVisible, sidebarOutlineView?.window != nil {
                focusSidebarOutline()
            } else {
                sidebarFocusPending = true
                sidebarVisible = true
            }

        case .focusContent:
            // Find the terminal in the current view and focus it
            #if os(macOS)
            DispatchQueue.main.async {
                guard let window = NSApp.keyWindow else { return }
                focusTerminalInWindow(window)
            }
            #else
            DispatchQueue.main.async {
                guard let window = NSApp.keyWindow else { return }
                viewCache.terminalToFocus(in: registry.activeWorkspace, window: window)?.focusTerminal()
            }
            #endif

        case .navDashboard:
            selection = .nav(.dashboard)

        case .navAgents:
            selection = .nav(.agents)

        case .navSchedule:
            selection = .nav(.schedule)

        case .closeAgent:
            // ⌘W closes the focused tab; its pane goes with its last tab, and the workspace
            // with its last pane.
            // (A workspace left with nothing open is removed; the selection then falls back
            // to the dashboard via the workspacesByProject observer.)
            guard let workspace = registry.activeWorkspace, let surface = workspace.focusedSurface else { break }
            let workspaceId = workspace.id
            TabCloseConfirmation.close([surface], in: workspaceId, appState: appState, registry: registry) {
                [registry] in
                registry.closeTab(workspaceId: workspaceId, surfaceId: surface.id)
            }

        case .toggleChatSidebar:
            NotificationCenter.default.post(name: .toggleChatSidebar, object: nil)

        default:
            break
        }
    }

    #if os(macOS)
    private func focusTerminalInWindow(_ window: NSWindow) {
        // Walk the view hierarchy to find a visible terminal pane.
        func findTerminalPane(in view: NSView) -> TerminalPaneNSView? {
            if let pane = view as? TerminalPaneNSView,
                pane.terminal != nil
            {
                return pane
            }
            for sub in view.subviews where !sub.isHidden {
                if let found = findTerminalPane(in: sub) { return found }
            }
            return nil
        }

        guard let contentView = window.contentView,
            let pane = findTerminalPane(in: contentView)
        else { return }
        pane.focusTerminal()
    }
    #endif
}
