import Foundation

// What the sidebar's menu actions do, shared by the Mac controller and its iPad twin. Each
// platform supplies `showConfirmation(_:action:)`, `showConnectionLog(_:)` and
// `beginRename(_:)`; everything else here is the same on both.

@MainActor
extension SidebarOutlineViewController {
    func showCommandPalette(for node: SidebarNode) {
        switch node.kind {
        case .project(let project):
            onShowCommandPalette?(project, nil, true)
        case .worktree, .workspace:
            guard let project = owningProject(for: node) else { return }
            onShowCommandPalette?(project, SidebarTree.selection(for: node), false)
        case .localMachine, .addProjectPrompt:
            // The launcher at this computer's Home, whose Add Project… registers a folder here.
            #if os(macOS)
            onShowMachinePalette?(nil)
            #endif
        case .machine(let machine):
            #if os(macOS)
            if machine.state.isDaemonRunning { onShowMachinePalette?(machine) }
            #endif
        case .sectionHeader, .projectGroup:
            break
        }
    }

    /// Runs a menu action chosen on a row.
    func perform(_ action: SidebarMenuAction, on node: SidebarNode) {
        switch (action, node.kind) {
        case (.connectMachine, .machine(let machine)):
            machine.connect()
        case (.connectMachine, _):
            // From a disconnected computer's checkout, agent or terminal row.
            guard let id = node.location?.machineId,
                let machine = node.owner?.appState?.machines.first(where: { $0.machine.id == id })
            else { return }
            machine.connect()
        case (.disconnectMachine, .machine(let machine)):
            confirmDisconnect(machine)
        case (.startDaemon, .machine(let machine)):
            machine.startDaemon()
        case (.showHiddenProjects, .machine(let machine)):
            machine.showHiddenProjects()
        case (.dismissMachineError, .machine(let machine)):
            machine.actionError = nil
        case (.showConnectionLog, .machine(let machine)):
            showConnectionLog(machine)
        case (.removeMachine, .machine(let machine)):
            confirmRemove(machine)
        case (.renameWorkspace, .workspace):
            beginRename(node)
        case (.killWorkspace, .workspace(let workspace)):
            killWorkspace(workspace)
        case (.killWorktreeAgents, .worktree(let worktree)):
            guard let project = owningProject(for: node) else { return }
            showConfirmation(.killWorktreeAgents(worktree)) {
                self.onKillWorktreeAgents?(project, worktree.id)
            }
        case (.deleteWorktree(let localOnly), .worktree(let worktree)):
            guard let project = owningProject(for: node) else { return }
            showConfirmation(.deleteWorktree(worktree, localOnly: localOnly)) {
                self.onDeleteWorktree?(project, worktree.id, localOnly)
            }
        case (.killAllProjectAgents, .project(let project)):
            showConfirmation(.killAllProjectAgents(project)) {
                self.onKillAllProjectAgents?(project)
            }
        case (.retryLayout, .project(let project)):
            project.retryRemoteLayout()
        case (.hideProject, .project(let project)):
            showConfirmation(.hideProject(project)) {
                self.onHideProject?(project)
            }
        case (.removeProject, .project(let project)):
            showConfirmation(.removeProject(project)) {
                self.onRemoveProject?(project)
            }
        case (.publishProject, .project(let project)):
            project.appState?.beginPublish(project)
        case (.publishProject, .projectGroup(let group)):
            guard let project = group.publishableCheckout?.project else { return }
            project.appState?.beginPublish(project)
        case (.openAt(let machineId), .projectGroup(let group)):
            group.checkouts.lazy.compactMap(\.project.appState).first?.beginOpenAt(group, machineId: machineId)
        case (.moveProjectUp, .projectGroup(let group)), (.moveProjectDown, .projectGroup(let group)):
            // Projects move whole, by project ID; this client keeps the order (D-H18).
            guard let appState = group.primary?.appState else { return }
            let shown = node.shownGroupIds.isEmpty ? appState.projectGroups.map(\.id) : node.shownGroupIds
            appState.moveProjectGroup(group.id, step: action == .moveProjectUp ? -1 : 1, among: shown)
        default:
            break
        }
    }

    /// Return on a machine row connects or disconnects it.
    func toggleConnection(of machine: MachineState) {
        if machine.isConnectedOrConnecting { confirmDisconnect(machine) } else { machine.connect() }
    }

    /// Nothing is discarded any more (checkouts and their tabs stay, greyed), so a disconnect
    /// needs no confirmation.
    func confirmDisconnect(_ machine: MachineState) {
        machine.disconnect(remember: true)
    }

    func confirmRemove(_ machine: MachineState) {
        showConfirmation(.removeMachine(machine)) {
            self.onRemoveMachine?(machine)
        }
    }

    private func killWorkspace(_ workspace: Workspace) {
        guard let project = findProject(forWorkspaceId: workspace.id) else { return }

        let agentCount = workspace.agentIds.count
        guard agentCount > 1 else {
            onKillWorkspace?(project, workspace.id)
            return
        }
        showConfirmation(.closeWorkspace(agentCount: agentCount)) {
            self.onKillWorkspace?(project, workspace.id)
        }
    }

    // MARK: - Project Lookup

    /// Local projects and every machine's projects, in sidebar order.
    var allProjects: [ProjectState] { SidebarTree.allProjects(in: projectNodes) }

    func findProject(byRoot projectId: String) -> ProjectState? {
        allProjects.first { $0.projectId == projectId }
    }

    func owningProject(for node: SidebarNode) -> ProjectState? {
        node.projectId.flatMap { findProject(byRoot: $0) }
    }

    func findProject(forWorkspaceId workspaceId: String) -> ProjectState? {
        allProjects.first { workspacesByProject[$0.projectId]?.contains(where: { $0.id == workspaceId }) == true }
    }

    func findWorkspace(id workspaceId: String) -> Workspace? {
        for (_, list) in workspacesByProject {
            if let match = list.first(where: { $0.id == workspaceId }) { return match }
        }
        return nil
    }
}
