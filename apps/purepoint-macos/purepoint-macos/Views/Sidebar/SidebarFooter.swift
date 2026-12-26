import SwiftUI

struct SidebarFooter: View {
    @Environment(SettingsState.self) private var settingsState
    @Environment(AppState.self) private var appState
    let selection: SidebarSelection?

    var width: CGFloat = SidebarWidth.ideal
    private var iconOnly: Bool { width < 104 }

    var body: some View {
        Group {
            if width < 72 {
                VStack(spacing: 4) {
                    settingsButton
                    libraryButton
                    #if os(iOS)
                    machineButton
                    #endif
                    openButton
                    newButton
                }
            } else if width < SidebarWidth.compactThreshold {
                VStack(spacing: 4) {
                    HStack(spacing: 4) {
                        settingsButton
                        libraryButton
                        #if os(iOS)
                        machineButton
                        #endif
                    }
                    HStack(spacing: 4) {
                        openButton
                        newButton
                    }
                }
            } else {
                HStack(spacing: 4) {
                    settingsButton
                    libraryButton
                    #if os(iOS)
                    machineButton
                    #endif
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
    }

    private var settingsButton: some View {
        Button { appState.openSettings() } label: {
            Image(systemName: "gearshape")
                .frame(maxWidth: iconOnly ? .infinity : nil)
        }
        .buttonStyle(SidebarButtonStyle(navigation: false))
        .help("Settings")
        .accessibilityLabel("Settings")
    }

    /// Opens the Agents & skills page, and closes it again.
    private var libraryButton: some View {
        let open = appState.showLibrary
        return Button { appState.toggleLibrary() } label: {
            Image(systemName: "book")
                .foregroundStyle(Color(nsColor: open ? Theme.brandAccent : Theme.sidebarSecondaryText))
                .frame(maxWidth: iconOnly ? .infinity : nil)
        }
        .buttonStyle(SidebarButtonStyle(selected: open, navigation: false, destination: true))
        .help(LibraryPageView.title)
        .accessibilityLabel(LibraryPageView.title)
        .accessibilityAddTraits(open ? .isSelected : [])
        .accessibilityIdentifier("sidebar-library")
    }

    #if os(iOS)
    private var machineButton: some View {
        Button { appState.openSettings(.devices) } label: {
            Image(systemName: "laptopcomputer.and.iphone")
                .frame(maxWidth: iconOnly ? .infinity : nil)
        }
        .buttonStyle(SidebarButtonStyle(navigation: false))
        .help("Machines & devices")
        .accessibilityLabel("Machines & devices")
    }
    #endif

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
        case .project(let projectId):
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
        guard pinnedReason == nil, let project = activeProject else { return }
        let sel = selection
        let destination = project.worktreePaletteDestination(selection: sel)
        let definitions = appState.definitionsState
        let window = NSApp.keyWindow
        CommandPalettePanel.requestOpen {
            await definitions.loadAll(projectRoots: appState.libraryProjectRoots)
            let items = CommandPaletteItem.buildItems(
                builtInVariants: AgentVariant.variantsWithWorktree,
                agents: definitions.agents,
                swarms: definitions.swarms,
                preferredOrder: settingsState.commandPaletteOrder,
                worktreeSubtitle: destination.subtitle,
                childWorktreeSubtitle: destination.childSubtitle
            )

            let location = appState.spawnLocationChoice(for: project)
            CommandPalettePanel.show(
                relativeTo: window, items: items, location: location,
                roles: { appState.roles(from: project, at: $0) }
            ) { result in
                appState.handlePaletteResult(
                    result, from: project, at: location, selection: sel, parentWorktreeId: destination.parentId,
                    definitions: definitions)
            }
        }
    }
}

#Preview {
    SidebarFooter(selection: nil)
        .frame(width: 240)
        .environment(AppState())
}
