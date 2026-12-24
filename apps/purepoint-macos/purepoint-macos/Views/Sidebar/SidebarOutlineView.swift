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
        vc.projectGroupRenames = appState.projectGroupRenames
        vc.rebuildNodes(
            projects: appState.projects, machines: appState.machines,
            localName: appState.localMachineName, localHome: appState.localMachineHome,
            order: appState.projectSettings.order, localHealth: appState.localDaemonHealth,
            showsHeadings: !compact)

        // Handle incoming programmatic selection (e.g., pendingSelectAgentId)
        vc.setCompact(compact)
        // No row looks selected while the Agents & skills page is what is shown.
        vc.selectNode(for: appState.showLibrary ? nil : selection)
    }
}
#endif
