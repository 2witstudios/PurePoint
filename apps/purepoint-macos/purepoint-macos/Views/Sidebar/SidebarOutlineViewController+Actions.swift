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
        case .addProjectPrompt, .homeGroup:
            // The launcher at this computer's Home, which starts a Home session; its Add
            // Project… registers a folder here.
            #if os(macOS)
            onShowMachinePalette?(nil)
            #endif
        case .projectGroup:
            break
        }
    }

    /// Runs a menu action chosen on a row.
    func perform(_ action: SidebarMenuAction, on node: SidebarNode) {
        switch (action, node.kind) {
        case (.connectMachine, _), (.showConnectionLog, _):
            // From an unreachable computer's checkout, agent or terminal row.
            guard let id = node.location?.machineId,
                let machine = node.owner?.appState?.machines.first(where: { $0.machine.id == id })
            else { return }
            if action == .connectMachine { machine.connect() } else { showConnectionLog(machine) }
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
        case (.convertProject, .project(let project)):
            convert(project)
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

    /// Convert…: preview the project's worktree migration, confirm what it changes, apply it.
    /// The project reopens once it is converted; a notice follows only when its computer's
    /// daemon must relaunch to recover agents.
    func convert(_ project: ProjectState) {
        let failed = { [weak project] (error: Error) in
            guard let project else { return }
            project.appState?.showError("Could not convert \(project.projectName): \(error.localizedDescription)")
        }
        Task { @MainActor in
            let preview: WorktreeMigration
            do { preview = try await project.migrateWorktrees(apply: false) } catch { return failed(error) }
            guard !preview.report.alreadyMigrated else { return }
            showConfirmation(.convertProject(project, preview: preview.report)) {
                Task { @MainActor in
                    do {
                        let result = try await project.migrateWorktrees(apply: true)
                        if result.recoveryNeeded { self.showConfirmation(.convertedProject(project)) {} }
                    } catch {
                        failed(error)
                    }
                }
            }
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
