import SwiftUI

/// Keep the pane grid's identity stable when the inspector is hidden or resized.
struct WorkspaceFilesLayout<Content: View>: View {
    let rootPath: String
    let host: any ProjectHost
    @ViewBuilder let content: () -> Content
    @AppStorage(SidebarVisibility.workspaceSidebarKey) private var showSidebar = true
    @Environment(AppState.self) private var appState

    /// Resolved from the app's cache while building this frame, so the first frame after a
    /// switch already shows this root's rows, tab and expansion, never the previous root's.
    /// Each root has its own state, so an in-flight read cannot populate another root's panel.
    private var filesState: WorkspaceFilesState { appState.workspaceFiles.state(rootPath: rootPath, host: host) }

    var body: some View {
        let filesState = filesState
        return Group {
            #if os(macOS)
            // Each split child is its own hosting view, which takes the title-bar inset back from the
            // window; without ignoring it the tab strips start below a band of window background.
            HSplitView {
                content()
                    .frame(minWidth: 160, maxWidth: .infinity, maxHeight: .infinity)
                    .layoutPriority(1)
                    // While hidden, the top-right pane's tab bar carries the button that reopens it.
                    .environment(\.showsWorkspaceSidebarToggle, !showSidebar)
                    .accessibilityHiddenWhileCovered()
                    .ignoresSafeArea(.container, edges: .top)
                if showSidebar {
                    WorkspaceFilesSidebar(state: filesState)
                        .id(filesState.identity)
                        .frame(minWidth: 240, idealWidth: 360, maxWidth: 640, maxHeight: .infinity)
                        .accessibilityHiddenWhileCovered()
                        .ignoresSafeArea(.container, edges: .top)
                }
            }
            #else
            // The same limits, with a divider the iPad can drag (the iOS `HSplitView` has none).
            WorkspaceFilesSplit(showSidebar: showSidebar) {
                content()
                    .environment(\.showsWorkspaceSidebarToggle, !showSidebar)
            } sidebar: {
                WorkspaceFilesSidebar(state: filesState)
                    .id(filesState.identity)
            }
            #endif
        }
        // No `.toolbar` here: any toolbar gives the window a title-bar band above the pane tab strips.
        // The toggle lives in the top strip instead: the sidebar's header, or the pane tab bar while hidden.
    }
}

/// The button that shows or hides the workspace sidebar, at the trailing end of the top strip.
struct WorkspaceSidebarToggle: View {
    @AppStorage(SidebarVisibility.workspaceSidebarKey) private var showSidebar = true

    var body: some View {
        TabBarButton(
            icon: "sidebar.right", help: showSidebar ? "Hide Workspace Sidebar" : "Show Workspace Sidebar"
        ) {
            withAnimation { showSidebar.toggle() }
        }
    }
}

private struct ShowsWorkspaceSidebarToggleKey: EnvironmentKey {
    static let defaultValue = false
}

extension EnvironmentValues {
    /// True inside a workspace whose sidebar is hidden, so a pane tab bar can offer to reopen it.
    var showsWorkspaceSidebarToggle: Bool {
        get { self[ShowsWorkspaceSidebarToggleKey.self] }
        set { self[ShowsWorkspaceSidebarToggleKey.self] = newValue }
    }
}
