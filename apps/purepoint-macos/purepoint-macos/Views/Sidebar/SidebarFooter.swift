import SwiftUI

struct SidebarFooter: View {
    @Environment(SettingsState.self) private var settingsState
    @Environment(AppState.self) private var appState
    let selection: SidebarSelection?
    @State private var showAddDevice = false
    #if os(iOS)
    /// Add computer opens on joining a mesh; the DEBUG Add Machine routes open it on SSH.
    @State private var addMethod: AddDeviceSheet.Method = .primary
    #endif

    var width: CGFloat = SidebarWidth.ideal
    private var iconOnly: Bool { width < 104 }

    var body: some View {
        Group {
            if width < 72 {
                VStack(spacing: 4) {
                    settingsButton
                    machineButton
                    openButton
                    newButton
                }
            } else if width < SidebarWidth.compactThreshold {
                VStack(spacing: 4) {
                    HStack(spacing: 4) {
                        settingsButton
                        machineButton
                    }
                    HStack(spacing: 4) {
                        openButton
                        newButton
                    }
                }
            } else {
                HStack(spacing: 4) {
                    settingsButton
                    machineButton
                    Spacer(minLength: 0)
                    openButton
                    newButton
                }
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.horizontal, 8)
        .padding(.vertical, 7)
        .frame(minHeight: PurePointTheme.footerHeight)
        .overlay(alignment: .top) {
            Rectangle()
                .fill(Color(nsColor: NSColor.separatorColor))
                .frame(height: 1)
                .allowsHitTesting(false)
        }
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("sidebar-footer")
        .sheet(isPresented: $showAddDevice) {
            #if os(iOS) && DEBUG
            AddDeviceSheet(method: addMethod, sshFlow: debugAddMachine.flow)
            #elseif os(iOS)
            AddDeviceSheet(method: addMethod)
            #else
            // On the Mac this adds a computer over SSH; phones and tablets join the mesh from
            // Settings › Devices (C47: no LANP pairing).
            AddMachineSheet()
            #endif
        }
        #if os(iOS) && DEBUG
        // `-PUDebugAddMachine` shows the sheet it is submitting (Debug launch arguments).
        .onChange(of: debugAddMachine.flow == nil, initial: true) { _, isNil in
            if !isNil { addMethod = .ssh; showAddDevice = true }
        }
        // `-PUDebugOpen add-machine` shows it empty, as this footer's button does.
        .onChange(of: debugAddMachine.showEmpty, initial: true) { _, show in
            if show {
                debugAddMachine.showEmpty = false
                addMethod = .ssh
                showAddDevice = true
            }
        }
        #endif
    }

    private var settingsButton: some View {
        Button { appState.showSettings = true } label: {
            Image(systemName: "gearshape")
                .frame(maxWidth: iconOnly ? .infinity : nil)
        }
        .buttonStyle(SidebarButtonStyle(navigation: false))
        .help("Settings")
        .accessibilityLabel("Settings")
    }

    private var machineButton: some View {
        #if os(iOS)
        Button { addMethod = .primary; showAddDevice = true } label: {
            Image(systemName: "laptopcomputer.and.iphone")
                .frame(maxWidth: iconOnly ? .infinity : nil)
        }
        .buttonStyle(SidebarButtonStyle(navigation: false))
        .help("Add device…")
        .accessibilityLabel("Add device")
        #else
        Button { showAddDevice = true } label: {
            Image(systemName: "laptopcomputer")
                .frame(maxWidth: iconOnly ? .infinity : nil)
        }
        .buttonStyle(SidebarButtonStyle(navigation: false))
        .help("Add computer…")
        .accessibilityLabel("Add computer")
        #endif
    }

    private var openButton: some View {
        Button(action: openProjectWithPicker) {
            actionLabel("Open", shortcut: "⌘O", icon: "folder")
        }
        .buttonStyle(SidebarButtonStyle(navigation: false))
        .help("Open (⌘O)")
        .accessibilityLabel("Open")
    }

    private var newButton: some View {
        Button(action: showCommandPalette) {
            actionLabel("New", shortcut: "⌘N", icon: "plus")
        }
        .buttonStyle(SidebarButtonStyle(filled: true, navigation: false))
        .disabled(pinnedReason != nil)
        .help(pinnedReason ?? "New (⌘N)")
        .accessibilityLabel("New")
    }

    private func actionLabel(_ title: String, shortcut: String, icon: String) -> some View {
        HStack(spacing: 5) {
            if iconOnly {
                Image(systemName: icon)
                    .frame(maxWidth: .infinity)
            } else {
                Text(title)
                if width >= 238 { Text(shortcut).font(.system(size: 11)) }
            }
        }
        .lineLimit(1)
    }

    #if os(iOS) && DEBUG
    private var debugAddMachine: DebugAddMachinePresenter { .shared }
    #endif

    /// Why New cannot act on a project row's pinned checkout, or nil.
    private var pinnedReason: String? {
        guard case .projectGroup(_, let checkout) = selection else { return nil }
        return appState.pinnedCheckoutUnavailableReason(checkout)
    }

    private var activeProject: ProjectState? {
        switch selection {
        case .workspace(let id):
            return appState.registry?.projectRoot(forWorkspace: id).flatMap { appState.projectState(forId: $0) }
        case .worktree(let id, let projectId):
            return appState.projectState(forWorktreeId: id, inProject: projectId)
        case .project(let projectId), .channel(let projectId):
            return appState.projectState(forId: projectId)
        case .projectGroup(_, let checkout):
            // The checkout pinned at selection, never the project's primary now (MESH-TREE.1).
            return appState.projectState(forId: checkout)
        default:
            return appState.projects.first
        }
    }

    private func openProjectWithPicker() {
        #if os(macOS)
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = false
        panel.message = "Choose a project directory"

        if panel.runModal() == .OK, let url = panel.url {
            appState.openProject(url.path)
        }
        #else
        // No local folders on iPad: the remote folder picker registers this hook (IPAD-7.1).
        AppLifecycleHooks.openProject?()
        #endif
    }

    private func showCommandPalette() {
        #if os(macOS)
        if appState.showEnvironmentPaletteIfSelected(settings: settingsState) { return }
        #endif
        if selection == .nav(.dashboard) || appState.registry?.activeWorkspace?.isPointGuard == true {
            appState.newPointGuardTab()
            return
        }
        guard pinnedReason == nil, let project = activeProject else { return }
        let sel = selection
        let destination = project.worktreePaletteDestination(selection: sel)
        let hub = appState.agentsHubState
        let window = NSApp.keyWindow
        CommandPalettePanel.requestOpen {
            await hub.loadAll(projectRoots: appState.libraryProjectRoots)
            let items = CommandPaletteItem.buildItems(
                builtInVariants: AgentVariant.variantsWithWorktree,
                agents: hub.agents,
                swarms: hub.swarms,
                preferredOrder: settingsState.commandPaletteOrder,
                worktreeSubtitle: destination.subtitle,
                childWorktreeSubtitle: destination.childSubtitle
            )

            let location = appState.spawnLocationChoice(for: project)
            CommandPalettePanel.show(
                relativeTo: window, items: items, usePointGuardNames: settingsState.usePointGuardNames,
                location: location
            ) { result in
                appState.handlePaletteResult(
                    result, from: project, at: location, selection: sel, parentWorktreeId: destination.parentId,
                    hub: hub)
            }
        }
    }
}

#Preview {
    SidebarFooter(selection: nil)
        .frame(width: 240)
        .environment(AppState())
}
