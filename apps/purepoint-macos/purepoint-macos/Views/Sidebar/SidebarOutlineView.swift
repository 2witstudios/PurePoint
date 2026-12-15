#if os(macOS)
import SwiftUI

/// NSViewControllerRepresentable wrapping SidebarOutlineViewController.
/// Bridges SwiftUI state (selection, appState, workspace registry) to the AppKit outline view.
struct SidebarOutlineView: NSViewControllerRepresentable {
    @Environment(SettingsState.self) private var settingsState
    @Binding var selection: SidebarSelection?
    var appState: AppState
    var registry: WorkspaceRegistry
    var viewCache: TerminalViewCache
    var compact = false
    /// The sidebar header's location filter, kept per window (D-H18).
    var locationFilter: SidebarLocationFilter = .all
    var onOutlineViewReady: ((NSOutlineView) -> Void)?

    func makeNSViewController(context: Context) -> SidebarOutlineViewController {
        let vc = SidebarOutlineViewController(expansionStore: SidebarExpansionStore())
        vc.outlineView.onWindowAttached = onOutlineViewReady

        Self.wireCallbacks(
            vc, selection: $selection, appState: appState, registry: registry, viewCache: viewCache,
            settingsState: settingsState)
        return vc
    }

    func updateNSViewController(_ vc: SidebarOutlineViewController, context: Context) {
        // Advances only when a signal becomes current or stale (see `AppState.signalClock`).
        _ = appState.signalClock
        // The canonical workspace list is the sidebar's only input.
        vc.workspacesByProject = registry.workspacesByProject

        // Rebuild tree when data changes
        _ = appState.projectGroupOrderRevision
        vc.projectGroupRenames = appState.projectGroupRenames
        vc.rebuildNodes(
            projects: appState.projects, machines: appState.sidebarMachines,
            localName: appState.localMachineName, localHome: appState.localMachineHome,
            order: appState.projectGroupOrder.order, filter: locationFilter, localHealth: appState.localDaemonHealth)

        // Handle incoming programmatic selection (e.g., pendingSelectAgentId)
        vc.setCompact(compact)
        vc.selectNode(for: selection)
    }
}
#endif
