#if os(iOS)
import SwiftUI

/// UIViewControllerRepresentable wrapping SidebarOutlineViewController: the iOS twin of the
/// Mac representable, bridging the same SwiftUI state to the `UICollectionView` outline.
struct SidebarOutlineView: UIViewControllerRepresentable {
    @Environment(SettingsState.self) private var settingsState
    @Binding var selection: SidebarSelection?
    var appState: AppState
    var registry: WorkspaceRegistry
    var viewCache: TerminalViewCache
    var compact = false
    var onOutlineViewReady: ((UIView) -> Void)?

    func makeUIViewController(context: Context) -> SidebarOutlineViewController {
        let vc = SidebarOutlineViewController(expansionStore: SidebarExpansionStore())
        vc.outlineView.onWindowAttached = onOutlineViewReady

        Self.wireCallbacks(
            vc, selection: $selection, appState: appState, registry: registry, viewCache: viewCache,
            settingsState: settingsState)
        return vc
    }

    func updateUIViewController(_ vc: SidebarOutlineViewController, context: Context) {
        // Advances only when a signal becomes current or stale (see `AppState.signalClock`).
        _ = appState.signalClock
        // The canonical workspace list is the sidebar's only input.
        vc.workspacesByProject = registry.workspacesByProject

        // Rebuild tree when data changes
        vc.projectGroupRenames = appState.projectGroupRenames
        vc.rebuildNodes(
            projects: appState.projects, machines: appState.machines, order: appState.projectSettings.order,
            showsHeadings: !compact)

        // Handle incoming programmatic selection (e.g., pendingSelectAgentId)
        vc.setCompact(compact)
        // No row looks selected while the Agents & skills page is what is shown.
        vc.selectNode(for: appState.showLibrary ? nil : selection)
    }
}
#endif
