import Foundation

// The sidebar's menus and the confirmations their actions ask for, shared by the Mac outline
// and its iPad twin. Each platform only turns these entries into its own menu.

// MARK: - Menus

/// Everything a sidebar row's menus can do.
enum SidebarMenuAction: Equatable {
    case connectMachine
    case disconnectMachine
    case startDaemon
    case showHiddenProjects
    case dismissMachineError
    case showConnectionLog
    case removeMachine
    case renameWorkspace
    case killWorkspace
    case killWorktreeAgents
    case deleteWorktree(localOnly: Bool)
    case killAllProjectAgents
    case retryLayout
    case hideProject
    case removeProject
    case moveProjectUp
    case moveProjectDown
    /// Add a remote to a checkout that has none, and push it (MESH-PROJ.3).
    case publishProject
    /// Clone the project onto a computer that has no checkout of it (MESH-PROJ.4): nil is Local.
    case openAt(machineId: UUID?)
}

extension SidebarMenuAction {
    /// Whether the daemon carries the action out, so it waits for a live daemon.
    var needsLiveDaemon: Bool {
        switch self {
        // Renaming a workspace renames the agent it is named after, through the daemon.
        case .killWorkspace, .killWorktreeAgents, .deleteWorktree, .killAllProjectAgents, .removeProject,
            .startDaemon, .renameWorkspace, .publishProject:
            true
        // Project order is this client's, by project ID (D-H18).
        case .connectMachine, .disconnectMachine, .showHiddenProjects, .dismissMachineError, .showConnectionLog,
            .removeMachine, .retryLayout, .hideProject, .moveProjectUp, .moveProjectDown:
            false
        // It runs on the chosen computer's daemon, which is offered only while it answers.
        case .openAt:
            false
        }
    }
}

/// One line of a sidebar menu. `help` says why a disabled action is off (its tooltip).
enum SidebarMenuEntry: Equatable {
    case action(String, SidebarMenuAction, isEnabled: Bool = true, help: String? = nil)
    case separator
}

extension SidebarMenuAction {
    /// The mesh grant check an action needs on a mesh computer (C43), nil for one the daemon
    /// doesn't carry out there. Open at is checked on the computer it clones onto.
    var meshAction: MeshGrants.Action? {
        switch self {
        case .renameWorkspace: .renameAgent
        case .killWorkspace, .killWorktreeAgents, .killAllProjectAgents: .killAgent
        case .deleteWorktree(let localOnly): localOnly ? .deleteWorktreeLocal : .deleteWorktree
        case .removeProject: .removeProject
        case .publishProject: .publishProject
        case .openAt: .cloneProject
        case .connectMachine, .disconnectMachine, .startDaemon, .showHiddenProjects, .dismissMachineError,
            .showConnectionLog, .removeMachine, .retryLayout, .hideProject, .moveProjectUp, .moveProjectDown:
            nil
        }
    }
}

@MainActor
enum SidebarMenus {
    /// A row's context menu, top to bottom. Empty for rows without one.
    static func contextMenu(for node: SidebarNode) -> [SidebarMenuEntry] {
        let entries: [SidebarMenuEntry]
        switch node.kind {
        case .workspace(let workspace): entries = workspaceMenu(workspace)
        case .worktree(let worktree): entries = worktreeMenu(worktree)
        case .project(let project): entries = projectMenu(project)
        case .projectGroup(let group): return projectGroupMenu(group, shown: node.shownGroupIds)
        case .machine(let machine): return machineMenu(machine)
        case .sectionHeader, .localMachine, .addProjectPrompt: return []
        }
        if let location = node.location, let reason = location.unreachableReason {
            let unreachableEntries = unreachable(entries, reason: reason)
            // A computer the user disconnected is one click from back (MESH-TREE.1).
            guard location.health == .disconnected else { return unreachableEntries }
            return [.action("Connect \(location.name)", .connectMachine)] + unreachableEntries
        }
        let gated = meshGated(entries, project: node.owner)
        return node.owner?.isProvisional == true ? awaitingDaemon(gated) : gated
    }

    /// `entries` with each action the mesh computer's effective grants don't allow greyed, saying
    /// why (C43 "Before acting"): a hint, so nothing is greyed while the grants aren't known.
    static func meshGated(_ entries: [SidebarMenuEntry], project: ProjectState?) -> [SidebarMenuEntry] {
        guard let project, let machine = project.appState?.machine(for: project), machine.machine.isMesh else {
            return entries
        }
        return entries.map { entry in
            // Open at is checked on the computer it clones onto (`openAtEntries`).
            guard case .action(let title, let action, _, _) = entry, let mesh = action.meshAction,
                mesh != .cloneProject, let refusal = machine.meshGate(mesh, project: project)
            else { return entry }
            return .action(title, action, isEnabled: false, help: refusal.title + ". " + refusal.message)
        }
    }

    /// `entries` for a row whose computer cannot be reached: every action its daemon carries
    /// out is disabled, under a first line that says why.
    static func unreachable(_ entries: [SidebarMenuEntry], reason: String) -> [SidebarMenuEntry] {
        [.action(reason, .showConnectionLog, isEnabled: false), .separator] + awaitingDaemon(entries)
    }

    /// A project row's menu: Publish… for a project with no remote (MESH-PROJ.3), Open at
    /// <computer>… for each reachable computer without a checkout of it (MESH-PROJ.4), then
    /// moving the whole project among the others (by project ID). Moves step among the
    /// projects `shown` (the location filter may hide others).
    private static func projectGroupMenu(_ group: ProjectGroup, shown: [String]) -> [SidebarMenuEntry] {
        var entries: [SidebarMenuEntry] = []
        if let checkout = group.publishableCheckout {
            let publish = meshGated([publishEntry], project: checkout.project)
            if let reason = checkout.location.unreachableReason {
                entries = unreachable(publish, reason: reason)
            } else {
                entries = checkout.project.isProvisional ? awaitingDaemon(publish) : publish
            }
        }
        let openAt = openAtEntries(group)
        if !openAt.isEmpty {
            if !entries.isEmpty { entries.append(.separator) }
            entries += openAt
        }
        guard let groups = shown.isEmpty ? group.primary?.appState?.projectGroups.map(\.id) : shown,
            groups.count > 1, let index = groups.firstIndex(of: group.id),
            !group.checkouts.allSatisfy(\.project.isProvisional)
        else { return entries }
        if !entries.isEmpty { entries.append(.separator) }
        return entries + [
            .action("Move Up", .moveProjectUp, isEnabled: index > 0),
            .action("Move Down", .moveProjectDown, isEnabled: index < groups.count - 1),
        ]
    }

    private static let publishEntry = SidebarMenuEntry.action("Publish\u{2026}", .publishProject)

    /// "Open at <computer>…" for each computer the project can be cloned onto (MESH-PROJ.4).
    static func openAtEntries(_ group: ProjectGroup) -> [SidebarMenuEntry] {
        guard let appState = group.checkouts.lazy.compactMap(\.project.appState).first else { return [] }
        return group.openAtLocations(among: appState.openAtComputers).map { location in
            let title = "Open at \(location.name)\u{2026}"
            // Cloning needs `clone_project` on the computer it lands on (C43).
            guard let target = location.machineId.flatMap({ id in appState.machines.first { $0.machine.id == id } }),
                let refusal = target.meshGate(.cloneProject, project: nil)
            else { return .action(title, .openAt(machineId: location.machineId)) }
            return .action(
                title, .openAt(machineId: location.machineId), isEnabled: false,
                help: refusal.title + ". " + refusal.message)
        }
    }

    /// `entries` for a row drawn before the daemon confirmed its project (PERF-LAUNCH-1):
    /// every action the daemon carries out is shown, but disabled until it does.
    static func awaitingDaemon(_ entries: [SidebarMenuEntry]) -> [SidebarMenuEntry] {
        entries.map { entry in
            guard case .action(let title, let action, _, let help) = entry, action.needsLiveDaemon else { return entry }
            return .action(title, action, isEnabled: false, help: help)
        }
    }

    /// The machine's menu actions, reachable from VoiceOver's actions rotor.
    static func machineAccessibilityActions(_ machine: MachineState) -> [(name: String, action: SidebarMenuAction)] {
        var actions: [(name: String, action: SidebarMenuAction)] = []
        if machine.isConnectedOrConnecting {
            actions.append(("Disconnect", .disconnectMachine))
        } else {
            actions.append(("Connect", .connectMachine))
        }
        if machine.state == .connected(.stopped), !machine.isStartingDaemon {
            actions.append(("Start Daemon", .startDaemon))
        }
        if machine.hiddenProjectCount > 0 {
            actions.append(("Show Hidden Projects", .showHiddenProjects))
        }
        if machine.actionError != nil {
            actions.append(("Dismiss Error", .dismissMachineError))
        }
        actions.append(("Connection Log", .showConnectionLog))
        // A mesh computer comes from the roster, not machines.json: there is nothing to remove.
        if !machine.machine.isMesh { actions.append(("Remove Machine", .removeMachine)) }
        return actions
    }

    private static func machineMenu(_ machine: MachineState) -> [SidebarMenuEntry] {
        var entries: [SidebarMenuEntry] = []
        if machine.isConnectedOrConnecting {
            entries.append(.action("Disconnect", .disconnectMachine))
        } else {
            entries.append(.action("Connect", .connectMachine))
        }
        if machine.state == .connected(.stopped) {
            let title = machine.isStartingDaemon ? "Starting Daemon\u{2026}" : "Start Daemon"
            entries.append(.action(title, .startDaemon, isEnabled: !machine.isStartingDaemon))
        }
        if machine.hiddenProjectCount > 0 {
            entries.append(.action("Show Hidden Projects (\(machine.hiddenProjectCount))", .showHiddenProjects))
        }
        if machine.actionError != nil {
            entries.append(.action("Dismiss Error", .dismissMachineError))
        }
        entries.append(.action("Connection Log\u{2026}", .showConnectionLog))
        // A mesh computer comes from the roster, not machines.json: there is nothing to remove.
        if !machine.machine.isMesh {
            entries.append(.separator)
            entries.append(.action("Remove Machine\u{2026}", .removeMachine))
        }
        return entries
    }

    private static func workspaceMenu(_ workspace: Workspace) -> [SidebarMenuEntry] {
        let agentCount = workspace.agentIds.count
        let title =
            switch agentCount {
            case 0: "Close Workspace"
            case 1 where workspace.tabCount == 1: "Kill Agent"
            case 1: "Close Workspace (1 agent)"
            default: "Close Workspace (\(agentCount) agents)"
            }
        return [.action("Rename\u{2026}", .renameWorkspace), .separator, .action(title, .killWorkspace)]
    }

    private static func worktreeMenu(_ worktree: WorktreeModel) -> [SidebarMenuEntry] {
        var entries: [SidebarMenuEntry] = []
        let aliveCount = worktree.agents.filter { $0.status.isAlive }.count
        if aliveCount > 0 {
            entries.append(.action("Kill All Agents (\(aliveCount))", .killWorktreeAgents))
            entries.append(.separator)
        }
        entries.append(.action("Remove Locally Only\u{2026}", .deleteWorktree(localOnly: true)))
        entries.append(.action("Remove Locally and From GitHub\u{2026}", .deleteWorktree(localOnly: false)))
        return entries
    }

    private static func projectMenu(_ project: ProjectState) -> [SidebarMenuEntry] {
        var entries: [SidebarMenuEntry] = []
        // A checkout with no remote can be published from its own row (MESH-PROJ.3).
        if project.identity?.isUnpublished == true {
            entries.append(publishEntry)
            entries.append(.separator)
        }
        let aliveCount = project.allAgents.filter { $0.status.isAlive }.count
        if aliveCount > 0 {
            entries.append(.action("Kill All Agents (\(aliveCount))", .killAllProjectAgents))
            entries.append(.separator)
        }
        if project.isRemote, project.registry?.layoutErrorsByProject[project.projectId] != nil {
            entries.append(.action("Retry Layout", .retryLayout))
        }
        if project.isRemote {
            // Hiding is this device's choice; removing changes the machine for every device.
            entries.append(.action("Hide on This \(sidebarDevice)\u{2026}", .hideProject))
            entries.append(.action("Remove from \(machineName(of: project))\u{2026}", .removeProject))
        } else {
            entries.append(.action("Remove Project\u{2026}", .removeProject))
        }
        return entries
    }

    static func machineName(of project: ProjectState) -> String {
        project.appState?.machine(for: project)?.machine.name ?? "Machine"
    }
}

/// The device a hidden project stays hidden on.
private var sidebarDevice: String {
    #if os(macOS)
    "Mac"
    #else
    "iPad"
    #endif
}

// MARK: - Confirmations

/// A confirmation a sidebar action asks for before it runs.
struct SidebarConfirmation: Equatable {
    let title: String
    let message: String
    var confirmTitle = "Kill All"
}

@MainActor
extension SidebarConfirmation {
    static func removeMachine(_ machine: MachineState) -> SidebarConfirmation {
        SidebarConfirmation(
            title: "Remove \(machine.machine.name)?",
            message:
                "PurePoint will close its connection and forget it. The daemon, projects and agents on "
                + "\(machine.machine.name) keep running and are not changed."
                + unsavedWarning(machine.unsavedFileNames),
            confirmTitle: "Remove")
    }

    static func closeWorkspace(agentCount: Int) -> SidebarConfirmation {
        SidebarConfirmation(
            title: "Close this workspace?",
            message: "This will kill \(agentCount) agents across its panes.",
            confirmTitle: "Close")
    }

    static func killWorktreeAgents(_ worktree: WorktreeModel) -> SidebarConfirmation {
        let aliveCount = worktree.agents.filter { $0.status.isAlive }.count
        return SidebarConfirmation(
            title: "Kill All Agents in \(worktree.branch)?",
            message: "This will kill \(aliveCount) running agent\(aliveCount == 1 ? "" : "s") in this worktree.")
    }

    static func deleteWorktree(_ worktree: WorktreeModel, localOnly: Bool) -> SidebarConfirmation {
        let aliveCount = worktree.agents.filter { $0.status.isAlive }.count
        let agentNote = aliveCount > 0 ? "This will stop \(aliveCount) running agent\(aliveCount == 1 ? "" : "s"). " : ""
        let remoteNote = localOnly ? "The GitHub branch will be kept." : "The GitHub branch will also be deleted if it exists."
        return SidebarConfirmation(
            title: "Remove \(worktree.branch) \(localOnly ? "locally only" : "locally and from GitHub")?",
            message: "\(agentNote)The worktree directory and local branch will be deleted. Unsaved changes and local-only commits may be lost. \(remoteNote)",
            confirmTitle: localOnly ? "Remove Locally Only" : "Remove Locally and From GitHub")
    }

    static func killAllProjectAgents(_ project: ProjectState) -> SidebarConfirmation {
        let aliveCount = project.allAgents.filter { $0.status.isAlive }.count
        return SidebarConfirmation(
            title: "Kill All Agents in \(project.projectName)?",
            message: "This will kill \(aliveCount) running agent\(aliveCount == 1 ? "" : "s") in this project.")
    }

    static func hideProject(_ project: ProjectState) -> SidebarConfirmation {
        SidebarConfirmation(
            title: "Hide \(project.projectName)?",
            message: "This hides the project in PurePoint on this \(sidebarDevice). Nothing on the remote machine is changed."
                + unsavedWarning(unsavedFileNames(in: project)),
            confirmTitle: "Hide")
    }

    static func removeProject(_ project: ProjectState) -> SidebarConfirmation {
        let machine = project.isRemote ? SidebarMenus.machineName(of: project) : nil
        let aliveCount = project.allAgents.filter { $0.status.isAlive && !$0.suspended }.count
        let agents =
            aliveCount == 0
            ? ""
            : " Its \(aliveCount) running agent"
                + (aliveCount == 1 ? " is suspended" : "s are suspended")
                + " and can be resumed once the project is added again."
        return SidebarConfirmation(
            title: machine.map { "Remove \(project.projectName) from \($0)?" } ?? "Remove \(project.projectName)?",
            message: "It disappears from PurePoint on \(machine ?? "this Mac") and every device connected to it."
                + agents + " Sessions that cannot be resumed are stopped. The checkout, Git data and .pu/ are kept."
                + unsavedWarning(unsavedFileNames(in: project)),
            confirmTitle: "Remove")
    }

    private static func unsavedFileNames(in project: ProjectState) -> [String] {
        guard project.isRemote else { return [] }
        return project.appState?.machine(for: project)?.unsavedFileNames(in: project) ?? []
    }

    /// Closing a remote project drops its file tabs, edits included.
    private static func unsavedWarning(_ names: [String]) -> String {
        names.isEmpty ? "" : " Unsaved changes to \(names.joined(separator: ", ")) will be lost."
    }
}
