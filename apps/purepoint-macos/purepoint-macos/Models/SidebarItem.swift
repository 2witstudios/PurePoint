import SwiftUI

enum SidebarNavItem: String, CaseIterable, Identifiable {
    case dashboard
    case agents
    case schedule

    var id: String { rawValue }

    var title: String {
        rawValue.capitalized
    }

    var icon: String {
        switch self {
        case .dashboard: "bubble.left.and.bubble.right.fill"
        case .agents: "cpu"
        case .schedule: "calendar"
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
    case channel(String)  // ProjectKey.id
    case project(String)  // ProjectKey.id — the root path for local projects
}

// MARK: - SidebarNode (NSOutlineView reference-type wrapper)

class SidebarNode {
    enum Kind {
        case project(ProjectState)
        case worktree(WorktreeModel)
        case workspace(Workspace)
        /// The Environments section title.
        case sectionHeader(String)
        case machine(MachineState)
        case localMachine(name: String, home: ProjectState?)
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

    /// Row identity scoped to its machine and project. Worktree keys use the project scope
    /// at every depth so expanding a row survives a change to its parent.
    let rowKey: String

    init(
        kind: Kind, rowKey: String, children: [SidebarNode] = [],
        workspaceState: SidebarRenderState.WorkspaceRenderState? = nil, projectId: String? = nil,
        owner: ProjectState? = nil
    ) {
        self.owner = owner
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
        for (child, newerChild) in zip(children, newer.children) {
            child.adopt(newerChild)
        }
    }

    /// What a selection addresses: the project key, worktree id or workspace id the rest of
    /// the app knows the row by.
    var id: String {
        switch kind {
        case .project(let p): return p.projectId
        case .worktree(let w): return w.id
        case .workspace(let w): return w.id
        case .sectionHeader(let title): return "section:" + title.uppercased()
        case .machine(let m): return Self.machineID(m.machine.id)
        case .localMachine: return Self.machineID(nil)
        }
    }

    var isExpandable: Bool {
        switch kind {
        case .project, .worktree, .machine, .localMachine: return true
        case .workspace, .sectionHeader: return false
        }
    }

    var canAdd: Bool {
        switch kind {
        case .project, .worktree: return true
        case .workspace(let workspace): return !workspace.agentIds.isEmpty
        #if os(macOS)
        case .localMachine: return true
        case .machine(let machine): return machine.state.isDaemonRunning
        #else
        case .localMachine, .machine: return false
        #endif
        case .sectionHeader: return false
        }
    }
}

// MARK: - Tree building

extension SidebarNode {
    /// A project row with its root workspaces and recursive worktree rows.
    static func projectNode(
        _ project: ProjectState, workspaces: [Workspace], parentKey: String? = nil, now: Date = Date()
    ) -> SidebarNode {
        let projectKey = rowKey("project", project.projectId, under: parentKey)
        let workspacesByContainer = Dictionary(grouping: workspaces, by: \.container)
        let worktreesByParent = Dictionary(grouping: project.worktrees, by: \.parentWorktreeId)

        func workspaceNode(_ workspace: Workspace, under key: String) -> SidebarNode {
            SidebarNode(
                kind: .workspace(workspace), rowKey: rowKey("workspace", workspace.id, under: key),
                workspaceState: SidebarRenderState.workspace(workspace, in: project, now: now),
                projectId: project.projectId, owner: project)
        }

        func worktreeNode(_ worktree: WorktreeModel) -> SidebarNode {
            let worktreeKey = rowKey("worktree", worktree.id, under: projectKey)
            let worktreeWorkspaces = (workspacesByContainer[.worktree(worktree.id)] ?? [])
                .map { workspaceNode($0, under: worktreeKey) }
            let childWorktrees = (worktreesByParent[worktree.id] ?? []).map(worktreeNode)
            return SidebarNode(
                kind: .worktree(worktree), rowKey: worktreeKey, children: worktreeWorkspaces + childWorktrees,
                projectId: project.projectId, owner: project)
        }

        let rootWorkspaces = (workspacesByContainer[.projectRoot] ?? [])
            .filter { !$0.isPointGuard }
            .map { workspaceNode($0, under: projectKey) }
        let topLevelWorktrees = (worktreesByParent[nil] ?? []).map(worktreeNode)
        return SidebarNode(
            kind: .project(project), rowKey: projectKey, children: rootWorkspaces + topLevelWorktrees,
            projectId: project.projectId, owner: project)
    }

    /// A machine row's key. Projects on it are keyed under this, so the same root on two
    /// machines is two different rows.
    static func machineKey(_ machineId: UUID) -> String {
        rowKey("machine", machineId.uuidString.lowercased())
    }

    static func machineID(_ machineId: UUID?) -> String {
        "machine-node:" + (machineId?.uuidString.lowercased() ?? "local")
    }

    /// The Environments section title.
    static func sectionHeaderNode(_ title: String) -> SidebarNode {
        SidebarNode(kind: .sectionHeader(title), rowKey: rowKey("section", title.uppercased()))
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
