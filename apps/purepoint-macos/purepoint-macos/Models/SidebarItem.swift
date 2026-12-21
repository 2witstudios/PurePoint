import SwiftUI

enum SidebarNavItem: String, CaseIterable, Identifiable {
    case dashboard
    case agents

    var id: String { rawValue }

    var title: String {
        rawValue.capitalized
    }

    var icon: String {
        switch self {
        case .dashboard: "bubble.left.and.bubble.right.fill"
        case .agents: "cpu"
        }
    }
}

/// What the sidebar can have selected.
///
/// Note there is no `.agent` case. Agents are not addressable from the sidebar — they live
/// in panes, and panes live in workspaces. Removing the case is what makes it impossible for
/// a pane to reappear as its own row: there is no representation for such a row.
enum SidebarSelection: Hashable {
    case nav(SidebarNavItem)
    case environment(UUID?)  // nil for the local machine
    case workspace(String)
    case worktree(String, projectId: String? = nil)
    /// A checkout's row: its main checkout, by `ProjectKey.id` (the root path for local ones).
    case project(String)
    /// A project's row, by project ID — or the legacy `ProjectKey.id` from an older daemon —
    /// with the checkout it acts on, pinned when it was selected (its `ProjectKey.id`). The
    /// footer, detail and spawn use that checkout and never re-resolve the project's primary,
    /// so a regroup or a computer going offline cannot move an action to another computer.
    case projectGroup(String, checkout: String)
}

/// The sidebar's section headings, in the order they appear.
enum SidebarSection: String {
    case machines, projects

    var title: String {
        switch self {
        case .machines: "Machines"
        case .projects: "Projects"
        }
    }
}

// MARK: - SidebarNode (NSOutlineView reference-type wrapper)

class SidebarNode {
    enum Kind {
        /// A computer, by its name, above the projects (MESH-FOUNDATION): the sessions running at
        /// its root, from its root workspace `home` (nil until its daemon reports one). Its +
        /// starts one there.
        case computer(home: ProjectState?, location: CheckoutLocation)
        /// A project: every checkout of one repository, wherever it is (RF-6). Its rows are the
        /// sessions in each main checkout and each checkout's worktrees, each naming its computer.
        case projectGroup(ProjectGroup)
        case worktree(WorktreeModel)
        case workspace(Workspace)
        /// The empty state: no projects yet, with Add Project.
        case addProjectPrompt
        /// A heading over a run of top-level rows: Machines above the machine rows, Projects
        /// above the projects. Not a row to act on: it cannot be selected, opened or added to.
        case section(SidebarSection)
    }

    /// Content, not identity: `adopt(_:)` refreshes it in place so the outline keeps the row.
    private(set) var kind: Kind
    let children: [SidebarNode]
    private(set) var workspaceState: SidebarRenderState.WorkspaceRenderState?
    private(set) var subtreeNeedsAttention: Bool
    private(set) var projectId: String?
    /// The project this row belongs to, read when its menu opens: rows drawn before the
    /// daemon confirmed the project offer no daemon actions (PERF-LAUNCH-1).
    private(set) weak var owner: ProjectState?

    /// Row identity. Checkout rows are keyed by their `ProjectKey`, not their project, so a
    /// checkout whose `origin` changes keeps its rows' state as it moves (D-H17). Worktree keys
    /// use the checkout scope at every depth so expanding a row survives a change to its parent.
    let rowKey: String
    /// The keys this row was saved under in the machine-first tree, for the one-time
    /// expansion migration.
    let legacyRowKeys: [String]
    /// Where a row under a project or a computer lives. Nil for project rows.
    private(set) var location: CheckoutLocation?
    /// For a project row: the project rows shown beside it, in order, so Move Up and Move
    /// Down step past the projects the location filter shows rather than hidden ones.
    var shownGroupIds: [String] = []
    /// Every row under a project names its computer (MESH-FOUNDATION): the badge. A computer's
    /// own sessions don't.
    var namesComputer = false

    init(
        kind: Kind, rowKey: String, children: [SidebarNode] = [],
        workspaceState: SidebarRenderState.WorkspaceRenderState? = nil, projectId: String? = nil,
        owner: ProjectState? = nil, location: CheckoutLocation? = nil, legacyRowKeys: [String] = []
    ) {
        self.owner = owner
        self.location = location
        self.legacyRowKeys = legacyRowKeys
        self.kind = kind
        self.rowKey = rowKey
        self.children = children
        self.workspaceState = workspaceState
        self.projectId = projectId
        subtreeNeedsAttention = workspaceState?.attentionNote != nil || children.contains { $0.subtreeNeedsAttention }
    }

    /// Takes a newer build's content for this row and every row under it, keeping these
    /// instances — which the outline knows the rows by, with their expansion and selection.
    /// Both trees must have the same shape (see `SidebarTree.change(from:to:)`).
    func adopt(_ newer: SidebarNode) {
        kind = newer.kind
        workspaceState = newer.workspaceState
        subtreeNeedsAttention = newer.subtreeNeedsAttention
        projectId = newer.projectId
        owner = newer.owner
        location = newer.location
        shownGroupIds = newer.shownGroupIds
        namesComputer = newer.namesComputer
        for (child, newerChild) in zip(children, newer.children) {
            child.adopt(newerChild)
        }
    }

    /// What a selection addresses: the project key, worktree id or workspace id the rest of
    /// the app knows the row by.
    var id: String {
        switch kind {
        case .computer(_, let location): return Self.computerID(location.machineId)
        case .projectGroup(let group): return Self.projectGroupID(group.id)
        case .worktree(let w): return w.id
        case .workspace(let w): return w.id
        case .addProjectPrompt: return "add-project"
        case .section(let section): return "section:" + section.rawValue
        }
    }

    var isExpandable: Bool {
        switch kind {
        case .computer, .projectGroup, .worktree: return true
        case .workspace, .addProjectPrompt, .section: return false
        }
    }

    /// Whether this row's checkout can be reached: false under a computer that is offline,
    /// whose rows stay, greyed, with their last-known state.
    var isReachable: Bool { location?.isReachable ?? true }

    var canAdd: Bool {
        switch kind {
        case .worktree: return isReachable
        // The project row is its main checkout: + opens the palette there.
        case .projectGroup(let group): return group.checkouts.contains { $0.location.isReachable }
        case .workspace(let workspace): return !workspace.agentIds.isEmpty && isReachable
        #if os(macOS)
        // The launcher at that computer's root (its Home), while it can be reached.
        case .computer: return isReachable
        case .addProjectPrompt: return true
        #else
        case .addProjectPrompt, .computer: return false
        #endif
        case .section: return false
        }
    }

    var isSection: Bool {
        if case .section = kind { true } else { false }
    }
}

// MARK: - Tree building

extension SidebarNode {
    /// A checkout's rows (MESH-FOUNDATION): the sessions in its main checkout, then its top-level
    /// worktrees, each holding its workspaces and nested worktrees. The main checkout has no row
    /// of its own: the project row is it. Every row carries the checkout's location, for its
    /// health, and names it. Nothing here assumes where a worktree lives on disk (WTLOC).
    static func checkoutNodes(
        _ project: ProjectState, workspaces: [Workspace], location: CheckoutLocation? = nil, now: Date = Date()
    ) -> (sessions: [SidebarNode], worktrees: [SidebarNode]) {
        let checkoutKey = checkoutRowKey(project)
        let legacyProjectKey = rowKey("project", project.projectId, under: legacyMachineKey(location))
        let workspacesByContainer = Dictionary(grouping: workspaces, by: \.container)
        let worktreesByParent = Dictionary(grouping: project.worktrees, by: \.parentWorktreeId)

        func workspaceNode(_ workspace: Workspace, under key: String) -> SidebarNode {
            SidebarNode(
                kind: .workspace(workspace), rowKey: rowKey("workspace", workspace.id, under: key),
                workspaceState: SidebarRenderState.workspace(workspace, in: project, now: now),
                projectId: project.projectId, owner: project, location: location)
        }

        func worktreeNode(_ worktree: WorktreeModel) -> SidebarNode {
            let worktreeKey = rowKey("worktree", worktree.id, under: checkoutKey)
            let worktreeWorkspaces = (workspacesByContainer[.worktree(worktree.id)] ?? [])
                .map { workspaceNode($0, under: worktreeKey) }
            let childWorktrees = (worktreesByParent[worktree.id] ?? []).map(worktreeNode)
            let node = SidebarNode(
                kind: .worktree(worktree), rowKey: worktreeKey, children: worktreeWorkspaces + childWorktrees,
                projectId: project.projectId, owner: project, location: location,
                legacyRowKeys: [rowKey("worktree", worktree.id, under: legacyProjectKey)])
            node.namesComputer = worktree.parentWorktreeId == nil
            return node
        }

        let sessions = (workspacesByContainer[.projectRoot] ?? [])
            .filter { !$0.isPointGuard }
            .map { workspaceNode($0, under: checkoutKey) }
        for session in sessions { session.namesComputer = true }
        return (sessions, (worktreesByParent[nil] ?? []).map(worktreeNode))
    }

    /// The key the rows of a main checkout sit under: its `ProjectKey`, whichever project it
    /// belongs to.
    static func checkoutRowKey(_ project: ProjectState) -> String {
        rowKey("checkout", project.projectId)
    }

    /// A project row's key, by project ID.
    static func projectGroupRowKey(_ groupId: String) -> String {
        rowKey("project", groupId)
    }

    static func projectGroupID(_ groupId: String) -> String {
        "project-group:" + groupId
    }

    /// A computer row's ID: its machine ID, or `local` for this computer.
    static func computerID(_ machineId: UUID?) -> String {
        "computer:" + (machineId?.uuidString.lowercased() ?? "local")
    }

    /// The machine row a checkout's project sat under in the machine-first tree.
    static func legacyMachineKey(_ location: CheckoutLocation?) -> String {
        location?.machineId.map(machineKey) ?? rowKey("machine", "local")
    }

    /// The machine-first tree's machine row key, which its project rows were saved under.
    static func machineKey(_ machineId: UUID) -> String {
        rowKey("machine", machineId.uuidString.lowercased())
    }


    static func rowKey(_ kind: String, _ id: String, under parent: String? = nil) -> String {
        let component = "\(kind):\(Self.escape(id))"
        guard let parent else { return component }
        return "\(parent)/\(component)"
    }

    /// Reserved by the key grammar: the tier separator `:`, the parent separator `/`, and the
    /// escape itself. A project root is an arbitrary path, so these must not pass through raw
    /// — a root ending in `/worktree:wt-abc12345` would otherwise build the same key as that
    /// worktree row under a different project, and closing one would close both.
    private static func escape(_ id: String) -> String {
        id.replacingOccurrences(of: "%", with: "%25")
            .replacingOccurrences(of: ":", with: "%3A")
            .replacingOccurrences(of: "/", with: "%2F")
    }
}
