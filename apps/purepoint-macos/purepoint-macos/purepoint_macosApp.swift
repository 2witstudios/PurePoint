#if os(macOS)
import Sparkle
import SwiftUI

@main
struct purepoint_macosApp: App {
    @NSApplicationDelegateAdaptor(PurePointApplicationDelegate.self) private var applicationDelegate
    @State private var appState = AppState()
    @State private var settingsState = SettingsState()
    @State private var viewCache = TerminalViewCache()
    @State private var registry = WorkspaceRegistry()
    @State private var keyBindingState = KeyBindingState()
    @State private var hotkeyMonitor = HotkeyMonitor()
    #if DEBUG
    @StateObject private var updaterViewModel = CheckForUpdatesViewModel(
        startingUpdater: ChatChromeFixture.current == nil && PerfFixture.current == nil)
    #else
    @StateObject private var updaterViewModel = CheckForUpdatesViewModel()
    #endif

    init() {
        // The earliest app code: launch signposts open here; their logged times count from
        // process start.
        AppPerf.beginLaunch()
        AppState.removeScheduleColors()
        SSHMachineCleanup.run()
    }

    var body: some Scene {
        WindowGroup {
            ContentView()
                .environment(appState)
                .environment(settingsState)
                .environment(viewCache)
                .environment(registry)
                .environment(keyBindingState)
                .environmentObject(updaterViewModel)
                #if DEBUG
                .defaultAppStorage(ChatChromeFixture.current?.defaults ?? PerfFixture.current?.defaults ?? .standard)
                .overlay(alignment: .bottomTrailing) {
                    if PerfFixture.current != nil { PerfFixtureProbeView() }
                }
                #endif
                .preferredColorScheme(settingsState.appearance.colorScheme)
                .frame(
                    minWidth: PurePointTheme.windowMinWidth,
                    minHeight: PurePointTheme.windowMinHeight
                )
                .onAppear {
                    // "Tab" means a pane tab here. macOS window tabs would add a second,
                    // unrelated tab bar and View-menu items, and compete for ⌘T.
                    NSWindow.allowsAutomaticWindowTabbing = false
                    appState.registry = registry
                    #if DEBUG
                    if let fixture = ChatChromeFixture.current {
                        fixture.install(appState: appState, registry: registry)
                        return
                    }
                    if let fixture = PerfFixture.current {
                        fixture.install(appState: appState, registry: registry, viewCache: viewCache)
                        return
                    }
                    #endif
                    applicationDelegate.appState = appState
                    viewCache.agentLookup = { [weak appState] agentId in
                        appState?.agent(byId: agentId)
                    }
                    viewCache.isCovered = { [weak appState] in appState?.isWorkspaceCovered ?? false }
                    viewCache.clientForAgent = { [weak appState] agentId in
                        appState?.client(forAgentId: agentId)
                    }
                    viewCache.agentIsUnreachable = { [weak appState] agentId in
                        guard let appState, let project = appState.projectState(forAgentId: agentId) else { return true }
                        return project.isUnavailable
                            || MachineConnectivity.shared.shouldWait(forMachine: appState.client(forAgentId: agentId)?.machineId)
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
                    AppState.removeChannelDefaults()
                    PointGuardCleanup.run()
                    openProjectFromArguments()
                    appState.loadMachines()
                }
                .onReceive(NotificationCenter.default.publisher(for: NSApplication.willTerminateNotification)) { _ in
                    #if DEBUG
                    if ChatChromeFixture.current != nil || PerfFixture.current != nil {
                        registry.saveAll()
                        return
                    }
                    #endif
                    appState.shutdownWithSuspend()
                }
        }
        .defaultSize(
            width: PurePointTheme.windowDefaultWidth,
            height: PurePointTheme.windowDefaultHeight
        )
        // No title bar band: the sidebar and the pane tab strip both start at the top edge.
        .windowStyle(.hiddenTitleBar)
        .commands {
            AppCommands(
                appState: appState,
                settingsState: settingsState,
                registry: registry,
                keyBindingState: keyBindingState,
                updaterViewModel: updaterViewModel
            )
        }
    }

    private func openProjectFromArguments() {
        // Check command-line arguments for --project-root
        let args = ProcessInfo.processInfo.arguments
        for (i, arg) in args.enumerated() {
            if arg == "--project-root", i + 1 < args.count {
                let path = args[i + 1]
                appState.restoreProjects(projectRoot: path)
                return
            }
        }

        // Restore saved projects from UserDefaults
        appState.restoreProjects()

        appState.restoreSidebarSelection()
    }
}

#if DEBUG
/// Supplies two Codex states to the real window without launching any daemon or provider.
@MainActor
struct ChatChromeFixture {
    let root: URL
    let active: Bool
    var defaults: UserDefaults { UserDefaults(suiteName: root.lastPathComponent) ?? .standard }

    static var current: Self? {
        let environment = ProcessInfo.processInfo.environment
        guard let value = environment["PP_CHAT_CHROME_FIXTURE"], let id = UUID(uuidString: value) else { return nil }
        // XCTest's sandbox has a different temporary directory. Pass only a fixture ID so
        // the app always creates and reopens the layout inside its own disposable directory.
        let root = FileManager.default.temporaryDirectory.appendingPathComponent("pp-chat-chrome-\(id)")
        return Self(root: root, active: environment["PP_CHAT_CHROME_ACTIVE"] == "1")
    }

    func install(appState: AppState, registry: WorkspaceRegistry) {
        let project = DaemonEndpoint.$transportOverride.withValue({ _ in OfflineFixtureTransport() }) {
            ProjectState(projectRoot: root.path, service: DaemonWorkspaceService(), registry: registry)
        }
        let agentId = active ? "ag-ui-active" : "ag-ui-fresh"
        var agent = AgentModel(
            id: agentId, name: active ? "Existing Codex" : "Fresh Codex",
            agentType: "codex", status: .running, prompt: "", startedAt: ""
        )
        agent.isChat = true
        if active {
            let data = Data("""
                {"agent_id":"ag-ui-active","revision":1,"thread":{"driver":"codex"},
                 "capabilities":{},"requests":[],
                 "items":[{"id":"message-1","turn_id":"turn-1","status":"completed","type":"user_message",
                           "text":"Check restored workspace tabs"}]}
                """.utf8)
            if let snapshot = try? JSONDecoder().decode(ConversationSnapshot.self, from: data) {
                AgentConversationStore.shared.conversation(for: agentId).installFixtureSnapshot(snapshot)
            }
        }
        let worktreeID = "wt-fixture"
        // Outside the project, as the daemon places worktrees.
        let worktreePath = root.deletingLastPathComponent()
            .appendingPathComponent("\(root.lastPathComponent)-worktrees/wt-fixture")
        try? FileManager.default.createDirectory(at: worktreePath, withIntermediateDirectories: true)
        var companion = AgentModel(
            id: "ag-ui-companion", name: "Companion Codex", agentType: "codex",
            status: .running, prompt: "", startedAt: "")
        companion.isChat = true
        var separate = AgentModel(
            id: "ag-ui-separate", name: "Separate Codex", agentType: "codex",
            status: .running, prompt: "", startedAt: "")
        separate.isChat = true
        let worktree = WorktreeModel(
            id: worktreeID, name: "Fixture worktree", path: worktreePath.path, branch: "fixture",
            status: "active", agents: [agent, companion, separate])
        if !FileManager.default.fileExists(atPath: WorkspacePersistence.filePath(projectRoot: root.path)) {
            var workspace = Workspace.adopting(agentId: agentId, container: .worktree(worktreeID))
            _ = workspace.newTab(leafId: 0, content: .agent(companion.id))
            workspace.selectTab(0)
            WorkspacePersistence.save([workspace, Workspace.adopting(
                agentId: separate.id, container: .worktree(worktreeID))], projectRoot: root.path)
        }
        project.appState = appState
        project.worktrees = [worktree]
        project.markWorktreesLoadedForTesting()
        appState.projects = [project]
        appState.activeProjectRoot = root.path
        appState.unsavedRecoveryKey = ProcessInfo.processInfo.environment["PP_CHAT_CHROME_RECOVERY_KEY"]
        registry.reconcile(projectRoot: root.path, rootAgents: [], worktrees: [worktree])
        let workspaceId = registry.workspaceId(forAgent: agentId)
        DispatchQueue.main.async { appState.pendingSelectWorkspaceId = workspaceId }
    }
}

/// A daemon connection nothing answers. Shared with `PerfFixture`.
nonisolated struct OfflineFixtureTransport: DaemonTransport {
    func openStream(cancellable: Bool) async throws -> any DaemonByteStream {
        throw DaemonClientError.notRunning
    }
}
#endif
#endif
