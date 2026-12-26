import SwiftUI

/// A single pane cell in the grid: its tab strip above the active tab's content —
/// a terminal, the file navigator, a browser, a simulator, or the empty-tab placeholder.
///
/// Only the active tab is rendered. A background agent's terminal view stays alive in
/// `TerminalViewCache` (keyed by agent ID), so switching back is instant and keeps scrollback.
struct PaneCellView: View {
    let workspaceId: String
    let leafId: Int
    let isFocused: Bool
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry
    @Environment(TerminalViewCache.self) private var terminalCache
    @Environment(\.titlebarClearance) private var titlebarClearance

    private var workspace: Workspace? { registry.workspace(id: workspaceId) }

    private var activeTab: Surface? { workspace?.panes[leafId]?.activeTab }

    private var fileRootPath: String? { appState.fileRoot(forWorkspace: workspaceId, registry: registry) }

    private var tabBar: PaneTabBar {
        PaneTabBar(workspaceId: workspaceId, leafId: leafId, isFocused: isFocused)
    }

    var body: some View {
        cell
            // Only the top-left pane's strip sits under the traffic lights.
            .environment(\.titlebarClearance, workspace?.root.firstLeafId == leafId ? titlebarClearance : .none)
    }

    private var cell: some View {
        VStack(spacing: 0) {
            tabBar
                .fixedSize(horizontal: false, vertical: true)
                .zIndex(1)
            content
                .frame(maxWidth: .infinity, minHeight: 0, maxHeight: .infinity)
                .clipped()
        }
    }

    @ViewBuilder
    private var content: some View {
        switch activeTab?.content {
        case .agent(let agentId):
            if let project = appState.projectAwaitingDaemon(agentId: agentId) {
                // Drawn from last session's files: the daemon has not confirmed this agent yet,
                // so attaching now would find no terminal. The pane holds until it does.
                AwaitingDaemonView(failure: project.daemonWaitFailure)
                    .background(Color(nsColor: TerminalTheme.background))
                    .onTapGesture(perform: focus)
            } else if let agent = appState.observedAgent(byId: agentId) {
                if agent.isChat {
                    // The daemon drives this agent: render its conversation, not a terminal.
                    AgentChatPane(
                        agent: agent, workspaceProjectId: registry.projectRoot(forWorkspace: workspaceId),
                        isFocused: isFocused, onFocus: focus, onOpenFile: openFile, onOpenAgent: openAgentTab)
                        .id(agent.id)
                } else if agent.agentType == "terminal", !agent.status.isAlive,
                    let home = appState.projectState(forWorkspace: workspaceId, registry: registry),
                    home.isMachineHome
                {
                    VStack(spacing: 10) {
                        Text("Terminal ended").foregroundStyle(.secondary)
                        Button("Reopen Terminal") {
                            terminalCache.remove(agentId: agent.id)
                            home.reopenHomeTerminal(agent.id)
                        }
                        .disabled(home.isUnavailable || home.homeInfo?.available != true)
                    }
                } else {
                    TerminalContainerView(agent: agent, isFocused: isFocused, onFocus: focus)
                }
            } else if let surface = activeTab,
                let spawn = appState.projectState(forWorkspace: workspaceId, registry: registry)?
                    .placeholder(workspaceId: workspaceId, surface: surface)
            {
                // The spawn reply named this agent; the snapshot has not listed it yet.
                SpawningTabView(title: spawn.title, isSlow: spawn.isSlow)
                    .onTapGesture(perform: focus)
            } else {
                // Bound to an agent the manifest has not delivered yet.
                Color(nsColor: TerminalTheme.background)
                    .onTapGesture(perform: focus)
            }
        case .file(let path):
            if let rootPath = fileRootPath, let surface = activeTab {
                FilePaneView(
                    rootPath: rootPath,
                    host: appState.host(forWorkspace: workspaceId, registry: registry),
                    initialPath: path,
                    session: registry.fileTabs.session(
                        workspaceId: workspaceId, surfaceId: surface.id, initialPath: path),
                    onFocus: focus,
                    onPathChange: { registry.openFile(workspaceId: workspaceId, surfaceId: surface.id, path: $0) }
                )
                // One view per tab; its state lives in the tab's FileTabSession, not the view.
                .id(surface.id)
            }
        case .browser(let tabId, let url):
            if let surface = activeTab,
                let project = appState.projectState(forWorkspace: workspaceId, registry: registry),
                !project.isProvisional
            {
                // The project's daemon runs the browser, so a remote project's pane shows its
                // machine's browser through the same connection as its terminals.
                BrowserPaneView(
                    workspaceId: workspaceId, surfaceId: surface.id, client: project.client,
                    projectRoot: project.projectRoot, tabId: tabId, url: url, registry: registry,
                    isLocal: !project.isRemote, machineName: appState.machine(for: project)?.machine.name,
                    onFocus: focus
                )
                .id(surface.id)
            } else {
                withoutDaemon
            }
        case .simulator(let simId, let name):
            if let surface = activeTab,
                let project = appState.projectState(forWorkspace: workspaceId, registry: registry),
                !project.isProvisional
            {
                // As the browser: the simulator runs on the project's machine.
                SimPaneView(
                    workspaceId: workspaceId, surfaceId: surface.id, project: project, simId: simId, name: name,
                    registry: registry, onFocus: focus
                )
                .id(surface.id)
            } else {
                withoutDaemon
            }
        case .empty, nil:
            if let surface = activeTab {
                if let spawn = appState.projectState(forWorkspace: workspaceId, registry: registry)?
                    .placeholder(workspaceId: workspaceId, surface: surface)
                {
                    // Waiting on its spawn (PERF-AG-1): the agent replaces this when it arrives.
                    SpawningTabView(title: spawn.title, isSlow: spawn.isSlow)
                        .id(surface.id)
                        .onTapGesture(perform: focus)
                } else {
                    EmptyTabView(workspaceId: workspaceId, surfaceId: surface.id)
                        .id(surface.id)
                        .onTapGesture(perform: focus)
                }
            }
        }
    }

    /// A page or simulator whose daemon, which runs it, has not confirmed the project yet.
    @ViewBuilder
    private var withoutDaemon: some View {
        if let project = appState.projectState(forWorkspace: workspaceId, registry: registry), project.isProvisional {
            AwaitingDaemonView(failure: project.daemonWaitFailure)
                .contentShape(Rectangle())
                .onTapGesture(perform: focus)
        } else {
            Text("The project is not connected")
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .onTapGesture(perform: focus)
        }
    }

    private func focus() {
        registry.setFocus(workspaceId: workspaceId, leafId: leafId)
    }

    /// A chat the daemon started from this one (Sessions… Open, Fork this chat): a new tab after
    /// this one in the same pane. The agent lives in the same worktree, so the tab belongs here;
    /// `setAgent` also takes it back from a workspace the manifest may already have adopted it into.
    private func openAgentTab(_ agentId: String) {
        guard let surfaceId = registry.newTab(workspaceId: workspaceId, leafId: leafId) else { return }
        registry.setAgent(agentId, workspaceId: workspaceId, surfaceId: surfaceId)
        registry.selectTab(workspaceId: workspaceId, surfaceId: surfaceId)
        focus()
    }

    /// Apply the palette result to the surface that opened it. An agent for another computer opens
    /// in its own workspace there, since a tab holds only its own computer's agents; the tab it was
    /// asked for in then closes, unless it is its pane's only one.
    static func fillSurface(
        _ result: CommandPaletteResult, workspaceId: String, surfaceId: Int,
        at location: SpawnLocationChoice?, appState: AppState, registry: WorkspaceRegistry
    ) {
        guard let project = appState.projectState(forWorkspace: workspaceId, registry: registry) else { return }
        appState.startAtLocation(result, from: project, at: location) { target, here in
            if here {
                fill(
                    result, workspaceId: workspaceId, surfaceId: surfaceId, project: project,
                    appState: appState, registry: registry)
            } else {
                target.handlePaletteResult(
                    result, selection: nil, parentWorktreeId: nil, definitions: appState.definitionsState
                ) { registry.closeLeftoverTab(workspaceId: workspaceId, surfaceId: surfaceId) }
            }
        }
    }

    private static func fill(
        _ result: CommandPaletteResult, workspaceId: String, surfaceId: Int, project: ProjectState,
        appState: AppState, registry: WorkspaceRegistry
    ) {
        switch result {
        case .spawnBuiltIn(let variant, let prompt, let role):
            project.spawnAgentForSurface(
                agent: variant.id, prompt: prompt ?? "", workspaceId: workspaceId, surfaceId: surfaceId,
                role: role)
        case .spawnAgentDef(let def, let prompt, let role):
            appState.definitionsState.launch(
                def, typed: prompt, root: project.projectRoot, failed: { appState.showError($0) }
            ) {
                project.spawnAgentForSurface(
                    agent: $0.agent, prompt: $0.prompt, workspaceId: workspaceId, surfaceId: surfaceId,
                    command: $0.command, role: role)
            }
        case .runSwarm, .createWorktree, .addProject:
            break
        case .openFilePane(let path):
            registry.openFile(workspaceId: workspaceId, surfaceId: surfaceId, path: path)
        case .openBrowserPane:
            registry.openBrowser(workspaceId: workspaceId, surfaceId: surfaceId)
        case .openSimulatorPane:
            registry.openSimulator(workspaceId: workspaceId, surfaceId: surfaceId)
        }
    }

    /// "Open" on a chat's diff card: the file in a new tab of this pane (macOS); iPad and iPhone
    /// have no editor beside the chat, so their cards show no "Open".
    private var openFile: ((String) -> Void)? {
        #if os(macOS)
        return { path in
            _ = registry.newTab(workspaceId: workspaceId, leafId: leafId, content: .file(path: path))
        }
        #else
        return nil
        #endif
    }
}

/// A pane of a project drawn from the last session's files (PERF-LAUNCH-1): waiting for the
/// daemon to confirm it, or not connected once that failed.
private struct AwaitingDaemonView: View {
    let failure: String?

    var body: some View {
        VStack(spacing: 8) {
            if let failure {
                Text("The project is not connected")
                    .foregroundStyle(.secondary)
                Text(failure)
                    .font(.caption)
                    .foregroundStyle(.tertiary)
                    .multilineTextAlignment(.center)
            } else {
                ProgressView().controlSize(.small)
                Text("Waiting for daemon…")
                    .foregroundStyle(.secondary)
            }
        }
        .padding()
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// An empty tab can be filled with an agent, files, a browser or a simulator from the command palette.
/// A tab whose agent is being spawned.
/// Past `OptimisticAgents.slowAfter` it says the daemon is still working on it, never that it
/// failed: only the request's own outcome ends a spawn.
private struct SpawningTabView: View {
    let title: String
    let isSlow: Bool

    var body: some View {
        VStack(spacing: 10) {
            ProgressView().controlSize(.small)
            Text(isSlow ? "Still starting \(title)\u{2026}" : "Starting \(title)\u{2026}")
                .foregroundStyle(.secondary)
            if isSlow {
                Text("Creating a worktree or running setup can take a while.")
                    .font(.caption)
                    .foregroundStyle(.tertiary)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .contentShape(Rectangle())
        .accessibilityElement(children: .combine)
    }
}

private struct EmptyTabView: View {
    let workspaceId: String
    let surfaceId: Int
    @Environment(SettingsState.self) private var settingsState
    @Environment(AppState.self) private var appState
    @Environment(WorkspaceRegistry.self) private var registry

    var body: some View {
        VStack(spacing: 12) {
            Image(systemName: "rectangle.dashed")
                .font(.system(size: 32))
                .foregroundStyle(.quaternary)
            Text("Empty Tab")
                .font(.title3)
                .foregroundStyle(.tertiary)
            Text("Spawn a new agent, or open files, a browser or a simulator")
                .font(.caption)
                .foregroundStyle(.quaternary)
            HStack(spacing: 8) {
                Button("Open in Tab\u{2026}") {
                    openCommandPalette()
                }
                Button("Open Browser") {
                    registry.openBrowser(workspaceId: workspaceId, surfaceId: surfaceId)
                }
                Button("Open Simulator") {
                    registry.openSimulator(workspaceId: workspaceId, surfaceId: surfaceId)
                }
            }
            .buttonStyle(.bordered)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .onAppear(perform: openPaletteIfPending)
        .onChange(of: registry.pendingPaletteSurfaceId) { _, _ in openPaletteIfPending() }
    }

    /// A split or ⌘T marks the tab it created; that tab opens the palette once it is on screen.
    private func openPaletteIfPending() {
        guard registry.pendingPaletteSurfaceId == surfaceId else { return }
        registry.pendingPaletteSurfaceId = nil
        // Defer so the view is laid out before the panel appears
        DispatchQueue.main.async {
            openCommandPalette()
        }
    }

    private func openCommandPalette() {
        let state = appState
        let reg = registry
        let wsId = workspaceId
        let sid = surfaceId
        let definitions = state.definitionsState
        let rootPath = state.fileRoot(forWorkspace: wsId, registry: reg)
        let host = state.host(forWorkspace: wsId, registry: reg)
        let window = NSApp.keyWindow
        CommandPalettePanel.requestOpen {
            await definitions.loadAll(projectRoots: state.paletteProjectRoots(forWorkspace: wsId))
            let files = await HostIO.value { rootPath.map { FileIndex.list(root: $0, host: host) } ?? [] }
            let items = CommandPaletteItem.buildItems(
                builtInVariants: AgentVariant.allVariants,
                agents: definitions.agents,
                swarms: [],
                includeFiles: state.projectState(forWorkspace: wsId, registry: reg)?.isMachineHome != true,
                files: files,
                preferredOrder: settingsState.commandPaletteOrder
            )
            showPalette(items: items, window: window, state: state, reg: reg, wsId: wsId, sid: sid)
        }
    }

    private func showPalette(
        items: [CommandPaletteItem], window: NSWindow?, state: AppState, reg: WorkspaceRegistry, wsId: String, sid: Int
    ) {
        let project = state.projectState(forWorkspace: wsId, registry: reg)
        let location = project.flatMap { state.spawnLocationChoice(for: $0, fillsTab: true) }
        let roles = project.flatMap { project -> ((SpawnLocationChoice?) -> RoleSource)? in
            project.isMachineHome ? nil : { state.roles(from: project, at: $0) }
        }
        CommandPalettePanel.show(relativeTo: window, items: items, location: location, roles: roles) { result in
            PaneCellView.fillSurface(
                result, workspaceId: wsId, surfaceId: sid, at: location, appState: state, registry: reg)
        }
    }
}
