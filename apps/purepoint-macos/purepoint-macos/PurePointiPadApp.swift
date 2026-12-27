#if os(iOS)
import SwiftUI

/// The iPad app: the Mac app's shell over remote machines only. It shares every state type
/// with the Mac App, minus Sparkle updates (IPAD-001).
@main
struct PurePointiPadApp: App {
    @State private var appState = AppState()
    @State private var settingsState = SettingsState()
    @State private var viewCache = TerminalViewCache()
    @State private var registry = WorkspaceRegistry()
    @State private var keyBindingState = KeyBindingState()
    @State private var hotkeyMonitor = HotkeyMonitor()
    @Environment(\.scenePhase) private var scenePhase
    @UIApplicationDelegateAdaptor(PushAppDelegate.self) private var pushDelegate

    init() {
        SSHMachineCleanup.run()
        MacControlAppearance.install()
        AppState.removeScheduleColors()
    }

    var body: some Scene {
        // Each window (scene) gets its own shell over the shared state, as each Mac window does.
        WindowGroup {
            VStack(spacing: 0) {
                ContentView()
                TabletDemoBar(mesh: appState.deviceMesh)
            }
                .environment(appState)
                .environment(settingsState)
                .environment(viewCache)
                .environment(registry)
                .environment(keyBindingState)
                .preferredColorScheme(settingsState.appearance.colorScheme)
                // The Mac's 13pt default for text that names no font (MacTextStyles+iOS.swift).
                .font(.body)
                // Mac checkboxes and push buttons for controls that name no style (MacControlStyles+iOS.swift).
                .macControlDefaults()
                .onAppear { [appState] in
                    appState.registry = registry
                    viewCache.agentLookup = { [weak appState] agentId in
                        appState?.agent(byId: agentId)
                    }
                    viewCache.isCovered = { [weak appState] in appState?.isWorkspaceCovered ?? false }
                    viewCache.clientForAgent = { [weak appState] agentId in
                        appState?.client(forAgentId: agentId)
                    }
                    registry.onCloseAgent = { [viewCache] projectId, agentId in
                        viewCache.remove(agentId: agentId)
                        appState.projectState(forId: projectId)?.removeAndKillAgent(agentId)
                    }
                    BrowserLinks.open = { [weak registry] agentId, url in
                        guard let registry, let workspaceId = registry.workspaceId(forAgent: agentId),
                            let workspace = registry.workspace(id: workspaceId)
                        else { return false }
                        let content = SurfaceContent.browser(tabId: nil, url: url.absoluteString)
                        return registry.newTab(workspaceId: workspaceId, leafId: workspace.focusedLeafId, content: content) != nil
                    }
                    registry.agentName = { projectId, agentId in
                        appState.projectState(forId: projectId)?.agent(byId: agentId)?.displayName
                    }
                    registry.workspaceName = { workspace, projectId in
                        guard let project = appState.projectState(forId: projectId) else {
                            return workspace.primaryAgentId ?? workspace.id
                        }
                        return SidebarRenderState.workspace(workspace, in: project).title
                    }
                    registry.onCloseBrowserTab = { projectId, tabId in
                        guard let project = appState.projectState(forId: projectId) else { return }
                        let (client, root) = (project.client, project.projectRoot)
                        Task { _ = try? await client.send(.browser(projectRoot: root, op: .close(tabId: tabId))) }
                    }
                    hotkeyMonitor.keyBindingState = keyBindingState
                    hotkeyMonitor.start()
                    CommandPalettePanel.registerPresenter()
                    AppState.removeChannelDefaults()
                    PointGuardCleanup.run()
                    appState.restoreSidebarSelection()
                    appState.loadMachines()
                    PushRegistrar.shared.appState = appState
                    PushRegistrar.shared.refresh()
                }
        }
        .onChange(of: scenePhase) { _, phase in
            AppLifecycleHooks.scenePhaseChanged?(phase)
        }
        .commands {
            AppCommands(
                appState: appState,
                settingsState: settingsState,
                registry: registry,
                keyBindingState: keyBindingState
            )
        }
    }
}
#endif
