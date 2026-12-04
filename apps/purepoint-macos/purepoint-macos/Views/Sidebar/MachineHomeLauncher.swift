#if os(macOS)
import AppKit
import SwiftUI

@MainActor
enum MachineHomeLauncher {
    static func show(machine: MachineState?, appState: AppState, settings: SettingsState) {
        let window = NSApp.keyWindow
        CommandPalettePanel.requestOpen {
            let home: ProjectState
            do {
                if let machine {
                    home = try await machine.discoverMachineHome()
                } else {
                    try await DaemonLifecycle.ensureDaemon()
                    home = try await appState.discoverLocalMachineHome()
                }
                guard let info = home.homeInfo else { return }
                let client = (machine?.endpoint ?? .local).makeClient()
                let response = try await client.send(.getConfig(projectRoot: info.scope))
                let name = machine?.machine.name ?? appState.localMachineName
                let variants = info.available ? launchVariants(response) : []
                let items = CommandPaletteItem.buildItems(
                    builtInVariants: variants, agents: [], swarms: [], preferredOrder: settings.commandPaletteOrder)
                CommandPalettePanel.show(
                    relativeTo: window, items: items + [.addProject], usePointGuardNames: settings.usePointGuardNames,
                    scopeLabel: info.available ? "\(name) / Home · \(info.cwd)" : "\(name) / Home unavailable"
                ) { result in
                    switch result {
                    case .addProject:
                        chooseProject(machine: machine, scope: info.scope, appState: appState, window: window)
                    default:
                        home.handlePaletteResult(result, selection: .environment(machine?.id), parentWorktreeId: nil, hub: appState.agentsHubState)
                    }
                }
            } catch is CancellationError {
                return
            } catch {
                appState.showError(error.localizedDescription)
            }
        }
    }

    private static func launchVariants(_ response: DaemonResponse) -> [AgentVariant] {
        guard case .configReport(_, let agents) = response else { return [.terminal] }
        let builtIns = [AgentVariant.claude, .codex, .opencode]
        return [.terminal] + agents.filter { $0.available == true }.map { agent in
            builtIns.first { $0.id == agent.agentType }
                ?? AgentVariant(
                    id: agent.agentType, displayName: agent.name, icon: "cpu", subtitle: "Agent",
                    promptPlaceholder: "Enter prompt…", kind: .agent)
        }
    }

    private static func chooseProject(machine: MachineState?, scope: String, appState: AppState, window: NSWindow?) {
        let add: (String) -> Void = { path in
            Task {
                do {
                    let endpoint = machine?.endpoint ?? .local
                    try await endpoint.makeClient().addGitProject(path, scope: scope)
                    if let machine {
                        machine.unhideProject(root: path)
                        await machine.refreshProjects()
                    }
                } catch {
                    appState.showError("Could not add the project. \(error.localizedDescription)")
                }
            }
        }
        if let machine {
            guard let window, machine.state.isDaemonRunning else {
                appState.showError("Connect \(machine.machine.name) to add a project.")
                return
            }
            let sheet = NSPanel(
                contentRect: NSRect(x: 0, y: 0, width: 460, height: 360),
                styleMask: [.titled], backing: .buffered, defer: false)
            sheet.title = "Add Project"
            sheet.contentViewController = NSHostingController(rootView: RemoteGitProjectPicker(
                machine: machine,
                onCancel: { [weak window, weak sheet] in
                    if let sheet { window?.endSheet(sheet) }
                },
                onAdd: { [weak window, weak sheet] path in
                    if let sheet { window?.endSheet(sheet) }
                    add(path)
                }))
            window.beginSheet(sheet)
        } else {
            let picker = NSOpenPanel()
            picker.canChooseDirectories = true
            picker.canChooseFiles = false
            picker.allowsMultipleSelection = false
            picker.prompt = "Add Project"
            picker.message = "Choose a folder. PurePoint initializes Git if needed."
            if let window {
                picker.beginSheetModal(for: window) { result in
                    if result == .OK, let url = picker.url { add(url.path) }
                }
            } else if picker.runModal() == .OK, let url = picker.url {
                add(url.path)
            }
        }
    }
}

extension AppState {
    /// Handle environment selection before resolving the most recent coding project.
    func showEnvironmentPaletteIfSelected(settings: SettingsState) -> Bool {
        let machine: MachineState?
        switch activeSidebarSelection {
        case .environment(let id):
            machine = id.flatMap { id in machines.first { $0.id == id } }
            if id != nil && machine == nil { return true }
        case .workspace(let id):
            guard let registry, let home = projectState(forWorkspace: id, registry: registry), home.isMachineHome else {
                return false
            }
            machine = self.machine(for: home)
            if home.isRemote && machine == nil { return true }
        case nil:
            guard registry?.activeWorkspace?.isPointGuard != true else { return false }
            machine = nil
        case .nav(.dashboard) where registry?.activeWorkspace?.isPointGuard != true && projects.isEmpty:
            machine = nil
        default:
            return false
        }
        MachineHomeLauncher.show(machine: machine, appState: self, settings: settings)
        return true
    }
}

private struct RemoteGitProjectPicker: View {
    let machine: MachineState
    let onCancel: () -> Void
    let onAdd: (String) -> Void
    @State private var browser = RemoteFolderBrowser.daemon()

    var body: some View {
        @Bindable var browser = browser
        VStack(alignment: .leading, spacing: 12) {
            Text("Add Project on \(machine.machine.name)").font(.headline)
            Text("Choose a folder. PurePoint initializes Git if needed.").foregroundStyle(.secondary)
            HStack {
                Button("Up", systemImage: "arrow.up") { Task { await browser.goUp() } }
                    .disabled(browser.path == nil || browser.path == "/")
                Text(browser.path ?? "Home").lineLimit(1).truncationMode(.middle)
                Spacer()
                if browser.isLoading { ProgressView().controlSize(.small) }
            }
            if let error = browser.error {
                Text(error).foregroundStyle(.red)
            }
            List(browser.folders, selection: $browser.selection) { folder in
                Label(folder.name, systemImage: "folder")
                    .tag(folder.path)
                    .onTapGesture(count: 2) { Task { await browser.enter(folder) } }
            }
            if browser.truncated { Text("Some folders are hidden by the listing limit.").foregroundStyle(.secondary) }
            HStack {
                Button("Cancel", action: onCancel).keyboardShortcut(.cancelAction)
                Spacer()
                Button("Add Project") {
                    if let path = browser.selection ?? browser.path { onAdd(path) }
                }
                .keyboardShortcut(.defaultAction)
                .disabled(browser.isLoading || browser.path == nil || !machine.state.isDaemonRunning)
            }
        }
        .padding(18)
        .frame(minWidth: 455, minHeight: 345)
        .task { await browser.choose(machineId: machine.id) }
    }
}
#endif
