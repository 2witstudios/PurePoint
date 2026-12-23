import Foundation

// The sidebar's menus and the confirmations their actions ask for, shared by the Mac outline
// and its iPad twin. Each platform only turns these entries into its own menu.

// MARK: - Menus

/// Everything a sidebar row's menus can do.
enum SidebarMenuAction: Equatable {
    /// From an unreachable computer's rows: connect it again, or show why it can't be reached.
    case connectMachine
    case showConnectionLog
    /// A machine row's actions on its mesh member, which this Mac's own daemon carries out.
    case renameMachine(member: String)
    case removeMachine(member: String)
    case renameWorkspace
    case killWorkspace
    case killWorktreeAgents
    case deleteWorktree(localOnly: Bool)
    /// The project row's actions on one of its checkouts, by its `ProjectState.projectId`.
    case killAllProjectAgents(checkout: String)
    case retryLayout(checkout: String)
    case hideProject(checkout: String)
    case removeProject(checkout: String)
    /// Run the one-time worktree manifest migration of a checkout that needs it, on its computer.
    case convertProject(checkout: String)
    case moveProjectUp
    case moveProjectDown
    /// Add a remote to a checkout that has none, and push it (MESH-PROJ.3).
    case publishProject(checkout: String)
    /// Clone the project onto a computer that has no checkout of it (MESH-PROJ.4): nil is Local.
    case openAt(machineId: UUID?)
}

extension SidebarMenuAction {
    /// Whether the daemon carries the action out, so it waits for a live daemon.
    var needsLiveDaemon: Bool {
        switch self {
        // Renaming a workspace renames the agent it is named after, through the daemon.
        case .killWorkspace, .killWorktreeAgents, .deleteWorktree, .killAllProjectAgents, .removeProject,
            .renameWorkspace, .publishProject, .convertProject:
            true
        // Project order is this client's, by project ID (D-H18).
        case .connectMachine, .showConnectionLog, .retryLayout, .hideProject, .moveProjectUp, .moveProjectDown:
            false
        // The mesh changes even while the machine is off.
        case .renameMachine, .removeMachine:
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
        // The `projects` grant, as for adding (reopening) the project there.
        case .convertProject: .addProject
        case .publishProject: .publishProject
        case .openAt: .cloneProject
        case .connectMachine, .showConnectionLog, .retryLayout, .hideProject, .moveProjectUp, .moveProjectDown,
            .renameMachine, .removeMachine:
            nil
        }
    }
}

@MainActor
enum SidebarMenus {
    /// A row's context menu, top to bottom. Empty for rows without one. `roster` is the mesh this
    /// device can change: the iPad has no daemon to do it with, so it passes none. `meshBusy` while
    /// an earlier change is still on its way.
    static func contextMenu(
        for node: SidebarNode, roster: MeshRoster = .none, meshBusy: Bool = false
    ) -> [SidebarMenuEntry] {
        let entries: [SidebarMenuEntry]
        switch node.kind {
        case .workspace(let workspace): entries = workspaceMenu(workspace)
        case .worktree(let worktree): entries = worktreeMenu(worktree)
        case .projectGroup(let group): return projectGroupMenu(group, shown: node.shownGroupIds)
        case .computer(_, let location): return machineMenu(location, roster: roster, busy: meshBusy)
        case .addProjectPrompt, .section: return []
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

    /// A machine row's menu. Renaming and removing are an admin's, and don't need the machine to
    /// answer; this one is left from Settings › Machines & devices, not removed.
    private static func machineMenu(_ location: CheckoutLocation, roster: MeshRoster, busy: Bool) -> [SidebarMenuEntry] {
        var entries: [SidebarMenuEntry] = []
        // A computer the user disconnected is one click from back (MESH-TREE.1).
        if location.health == .disconnected { entries.append(.action("Connect \(location.name)", .connectMachine)) }
        guard let member = roster.member(machineId: location.machineId) else { return entries }
        let isEnabled = roster.isAdmin && !busy
        let help = roster.isAdmin ? nil : MeshGrants.Text.notAdminMachine
        entries.append(.action(MeshGrants.Text.rename, .renameMachine(member: member), isEnabled: isEnabled, help: help))
        if !location.isLocal {
            entries.append(.separator)
            entries.append(.action(MeshGrants.Text.remove, .removeMachine(member: member), isEnabled: isEnabled, help: help))
        }
        return entries
    }

    /// `entries` with each action the mesh computer's effective grants don't allow greyed, saying
    /// why (C43 "Before acting"): a hint, so nothing is greyed while the grants aren't known.
    static func meshGated(_ entries: [SidebarMenuEntry], project: ProjectState?) -> [SidebarMenuEntry] {
        guard let project, let machine = project.appState?.machine(for: project) else {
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

    /// A project row's menu: each checkout's own actions (the project row is its main checkout),
    /// under its computer's name when there are several; Open at <computer>… for each reachable
    /// computer without a checkout of it (MESH-PROJ.4); then moving the whole project among the
    /// others (by project ID). Moves step among the projects `shown`.
    private static func projectGroupMenu(_ group: ProjectGroup, shown: [String]) -> [SidebarMenuEntry] {
        var entries: [SidebarMenuEntry] = []
        for checkout in group.checkouts {
            var own = checkoutMenu(checkout.project)
            if let reason = checkout.location.unreachableReason {
                own = unreachable(own, reason: reason)
            } else {
                let gated = meshGated(own, project: checkout.project)
                own = checkout.project.isProvisional ? awaitingDaemon(gated) : gated
            }
            // Which computer's checkout these act on: the reason it can't be reached names it too.
            if group.checkouts.count > 1, checkout.location.isReachable {
                own.insert(.action(checkout.location.name, .showConnectionLog, isEnabled: false), at: 0)
            }
            if !entries.isEmpty { entries.append(.separator) }
            entries += own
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

    /// One checkout's actions on its project's row.
    private static func checkoutMenu(_ project: ProjectState) -> [SidebarMenuEntry] {
        let id = project.projectId
        var entries: [SidebarMenuEntry] = []
        // Only while its manifest needs the one-time worktree migration.
        if project.worktreeMigrationMessage != nil {
            entries.append(.action("Convert\u{2026}", .convertProject(checkout: id)))
            entries.append(.separator)
        }
        // A checkout with no remote can be published (MESH-PROJ.3).
        if project.identity?.isUnpublished == true {
            entries.append(.action("Publish\u{2026}", .publishProject(checkout: id)))
            entries.append(.separator)
        }
        let aliveCount = project.allAgents.filter { $0.status.isAlive }.count
        if aliveCount > 0 {
            entries.append(.action("Kill All Agents (\(aliveCount))", .killAllProjectAgents(checkout: id)))
            entries.append(.separator)
        }
        if project.isRemote, project.registry?.layoutErrorsByProject[project.projectId] != nil {
            entries.append(.action("Retry Layout", .retryLayout(checkout: id)))
        }
        if project.isRemote {
            // Hiding is this device's choice; removing changes the machine for every device.
            entries.append(.action("Hide on This \(sidebarDevice)\u{2026}", .hideProject(checkout: id)))
            entries.append(.action("Remove from \(machineName(of: project))\u{2026}", .removeProject(checkout: id)))
        } else {
            entries.append(.action("Remove Project\u{2026}", .removeProject(checkout: id)))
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

/// A confirmation a sidebar action asks for before it runs. Without `cancels` it is a notice:
/// one button, which runs the action.
struct SidebarConfirmation: Equatable {
    let title: String
    let message: String
    var confirmTitle = "Kill All"
    var cancels = true
}

@MainActor
extension SidebarConfirmation {
    /// Convert…'s confirmation, from the migration's preview.
    static func convertProject(_ project: ProjectState, preview: WorktreeMigration.Report) -> SidebarConfirmation {
        let count = preview.worktrees.count
        let place = project.isRemote ? "on \(SidebarMenus.machineName(of: project))" : "on this machine"
        let what =
            count == 0
            ? "this project's manifest \(place)"
            : "\(count) worktree\(count == 1 ? "" : "s") \(place)"
        let backup = preview.backup.map { " The original manifest is kept as a backup at \($0)." } ?? ""
        return SidebarConfirmation(
            title: "Convert worktrees for \(project.projectName)?",
            message: "PurePoint will convert \(what) to the current format.\(backup)",
            confirmTitle: "Convert")
    }

    /// After Convert, only when the daemon skipped agents' startup recovery while the project
    /// needed migrating.
    static func convertedProject(_ project: ProjectState) -> SidebarConfirmation {
        let relaunch = project.isRemote ? "on \(SidebarMenus.machineName(of: project)) " : ""
        return SidebarConfirmation(
            title: "\(project.projectName) converted",
            message: "Some agents in this project were waiting to be recovered. "
                + "Relaunch PurePoint \(relaunch)once to recover them.",
            confirmTitle: "OK", cancels: false)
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
