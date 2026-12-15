import Foundation

// The sidebar outline's platform-free model, shared by the Mac `NSOutlineView` controller and
// its iPad `UICollectionView` twin: what the tree holds, which rows are open and what a row's
// selection means. Each platform only draws it. Menus live in `SidebarMenuModel.swift`.

// MARK: - Render state

/// Everything the rows show, compared before a rebuild so an unchanged refresh costs nothing.
/// Only what a row draws belongs here: anything else (the active workspace, the selection)
/// would turn a workspace switch into a sidebar rebuild.
struct SidebarRenderState: Equatable {
    let projects: [ProjectRenderState]
    let localName: String?
    let localHome: ProjectRenderState?
    let machines: [MachineRenderState]
    /// Project order by project ID, and the location filter: both reshape the tree.
    var order: [String] = []
    var filter: SidebarLocationFilter = .all
    /// This computer's daemon, which greys the Local checkouts when it is stopped.
    var localHealth: CheckoutLocation.Health = .online

    struct MachineRenderState: Equatable {
        let id: UUID
        let name: String
        let state: MachineConnectionState
        let statusText: String
        let actionError: String?
        let isStartingDaemon: Bool
        let hiddenRevision: Int
        let projects: [ProjectRenderState]
        let home: ProjectRenderState?
        let hasLoadedProjects: Bool
        let showsSnapshot: Bool
    }

    struct ProjectRenderState: Equatable {
        let name: String
        let channelUnread: Int
        let isUnavailable: Bool
        let layoutError: String?
        let migrationMessage: String?
        let projectRoot: String
        /// What the checkout reported of its git identity: which project it joins, and the
        /// branch its row is titled by.
        var identity: ProjectIdentity?
        let rootWorkspaces: [WorkspaceRenderState]
        let worktrees: [WorktreeRenderState]
        /// A project whose snapshot has not been read shows no worktrees yet, which is not a
        /// change to its rows — but it is a change to whether the tree may be pruned, so it
        /// has to reach the render state or the prune would be skipped.
        let hasLoadedWorktrees: Bool
        /// Drawn from the last session's files, awaiting the daemon (PERF-LAUNCH-1).
        var isProvisional = false
        var daemonWaitFailure: String?
    }

    struct WorktreeRenderState: Equatable {
        let id: String
        let branch: String
        let parentWorktreeId: String?
        let agentCount: Int
        let workspaces: [WorkspaceRenderState]
    }

    struct WorkspaceRenderState: Equatable {
        enum ProcessState: Equatable {
            /// `starting`: a spawn's placeholder, waiting for its agent; `stillStarting` once it
            /// has waited `OptimisticAgents.slowAfter`.
            case files, unresolved, starting, stillStarting, running, broken
        }

        let id: String
        let title: String
        let paneCount: Int
        let tabCount: Int
        let process: ProcessState
        let signal: AgentSignalPresentation?
        /// Its agents' status is the last session's, not yet the daemon's: drawn dimmed.
        var isProvisional = false
    }
}

@MainActor
extension SidebarRenderState {
    static func make(
        projects: [ProjectState], machines: [MachineState], workspacesByProject: [String: [Workspace]],
        localName: String? = nil, localHome: ProjectState? = nil, order: [String] = [],
        filter: SidebarLocationFilter = .all, localHealth: CheckoutLocation.Health = .online, now: Date = Date()
    ) -> SidebarRenderState {
        let render = { (project: ProjectState) in
            projectRenderState(project, workspaces: workspacesByProject[project.projectId] ?? [], now: now)
        }
        let machineStates = machines.map { machine in
            MachineRenderState(
                id: machine.machine.id, name: machine.machine.name, state: machine.state,
                statusText: machine.statusText, actionError: machine.actionError,
                isStartingDaemon: machine.isStartingDaemon, hiddenRevision: machine.hiddenCountRevision,
                projects: machine.projects.map(render), home: machine.homeWorkspace.map(render),
                hasLoadedProjects: machine.hasLoadedProjects, showsSnapshot: machine.showsSnapshot)
        }
        return SidebarRenderState(
            projects: projects.map(render),
            localName: localName, localHome: localHome.map(render), machines: machineStates,
            order: order, filter: filter, localHealth: localHealth)
    }

    /// How a workspace presents itself as one row: named after its first pane's agent,
    /// with the pane count when it holds more than one.
    static func workspace(_ workspace: Workspace, in project: ProjectState, now: Date = Date()) -> WorkspaceRenderState {
        // A spawn's placeholder row (PERF-AG-1). Same ID as the row its agent fills, so the
        // agent arriving redraws this row in place.
        if let spawn = project.placeholder(for: workspace) {
            return WorkspaceRenderState(
                id: workspace.id, title: spawn.title, paneCount: workspace.paneCount, tabCount: workspace.tabCount,
                process: spawn.isSlow ? .stillStarting : .starting, signal: nil)
        }
        let agentIds = workspace.agentIds
        let agents = agentIds.map { project.agent(byId: $0) }
        let primary = agents.first ?? nil
        let firstFile = workspace.surfaces.lazy.compactMap { entry -> String? in
            guard case .file(let path) = entry.surface.content else { return nil }
            return path.map { ($0 as NSString).lastPathComponent } ?? "Files"
        }.first
        let title = primary?.displayName ?? agentIds.first ?? firstFile ?? workspace.id
        let signals = agents.map { $0?.signalPresentation(available: !project.isUnavailable, now: now) }
        let attention = ["Permission", "Question", "Error"].lazy.compactMap { label in
            signals.first { $0?.label == label } ?? nil
        }.first
        let process: WorkspaceRenderState.ProcessState
        if agentIds.isEmpty {
            process = .files
        } else if agents.contains(where: { $0?.status.isAlive == false }) {
            process = .broken
        } else if agents.contains(where: { $0 == nil }) {
            process = .unresolved
        } else {
            process = .running
        }
        let signal = attention ?? (process == .broken ? .unknown : signals.first ?? nil)
        return WorkspaceRenderState(
            id: workspace.id, title: title, paneCount: workspace.paneCount, tabCount: workspace.tabCount,
            process: process, signal: signal, isProvisional: project.isProvisional)
    }

    private static func projectRenderState(_ project: ProjectState, workspaces: [Workspace], now: Date) -> ProjectRenderState {
        let rootWorkspaces =
            workspaces
            .filter { $0.container == .projectRoot && !$0.isPointGuard }
            .map { workspace($0, in: project, now: now) }

        let worktrees = project.worktrees.map { worktree in
            WorktreeRenderState(
                id: worktree.id,
                branch: worktree.branch,
                parentWorktreeId: worktree.parentWorktreeId,
                agentCount: worktree.agents.count,
                workspaces:
                    workspaces
                    .filter { $0.container == .worktree(worktree.id) }
                    .map { workspace($0, in: project, now: now) }
            )
        }

        return ProjectRenderState(
            name: project.projectName,
            channelUnread: project.channel.unreadCount,
            isUnavailable: project.isUnavailable,
            layoutError: project.isRemote ? project.registry?.layoutErrorsByProject[project.projectId] : nil,
            migrationMessage: project.worktreeMigrationMessage,
            projectRoot: project.projectId,
            identity: project.identity,
            rootWorkspaces: rootWorkspaces,
            worktrees: worktrees,
            hasLoadedWorktrees: project.hasLoadedWorktrees,
            isProvisional: project.isProvisional,
            daemonWaitFailure: project.daemonWaitFailure
        )
    }
}

// MARK: - Tree

@MainActor
enum SidebarTree {
    /// The project-first tree (D-H18, D-H19): one row per project, holding one row per
    /// checkout — each main checkout by its branch, each worktree by its branch, every one
    /// with its location badge — then the Computers section, which holds each computer's
    /// Home sessions. Machines are not a level of the project tree.
    static func build(
        projects: [ProjectState], machines: [MachineState], workspacesByProject: [String: [Workspace]],
        localName: String? = nil, localHome: ProjectState? = nil, order: [String] = [],
        filter: SidebarLocationFilter = .all, localHealth: CheckoutLocation.Health = .online, now: Date = Date()
    ) -> [SidebarNode] {
        var local = CheckoutLocation.local(name: localName ?? "This computer")
        local.health = localHealth
        let checkouts = projects.map { ProjectCheckout(project: $0, location: local) }
            + machines.flatMap { machine in
                let location = CheckoutLocation.machine(machine)
                return machine.projects.map { ProjectCheckout(project: $0, location: location) }
            }
        let allGroups = ProjectGrouping.groups(checkouts, order: order)
        let shown = ProjectGrouping.filtered(allGroups, by: filter.resolved(machineIds: machines.map(\.machine.id)))

        var nodes = shown.map { projectGroupNode($0, workspacesByProject: workspacesByProject, now: now) }
        let shownIds = shown.map(\.id)
        for node in nodes { node.shownGroupIds = shownIds }
        if allGroups.isEmpty {
            nodes.append(SidebarNode(kind: .addProjectPrompt, rowKey: SidebarNode.rowKey("prompt", "add-project")))
        }

        func homeSessions(_ home: ProjectState?, under key: String, location: CheckoutLocation) -> [SidebarNode] {
            guard let home else { return [] }
            return (workspacesByProject[home.projectId] ?? []).map { workspace in
                SidebarNode(
                    kind: .workspace(workspace), rowKey: SidebarNode.rowKey("workspace", workspace.id, under: key),
                    workspaceState: SidebarRenderState.workspace(workspace, in: home, now: now), location: location)
            }
        }

        guard localName != nil || !machines.isEmpty else { return nodes }
        nodes.append(SidebarNode.sectionHeaderNode("Computers"))
        if let localName {
            let key = SidebarNode.rowKey("machine", "local")
            nodes.append(SidebarNode(
                kind: .localMachine(name: localName, home: localHome), rowKey: key,
                children: homeSessions(localHome, under: key, location: local)))
        }
        // This computer first, then the others by name (D-H18).
        let others = machines.enumerated().sorted { a, b in
            let order = a.element.machine.name.localizedStandardCompare(b.element.machine.name)
            return order != .orderedSame ? order == .orderedAscending : a.offset < b.offset
        }.map(\.element)
        for machine in others {
            let key = SidebarNode.machineKey(machine.machine.id)
            nodes.append(SidebarNode(
                kind: .machine(machine), rowKey: key,
                children: homeSessions(machine.homeWorkspace, under: key, location: .machine(machine))))
        }
        return nodes
    }

    /// Project rows' keys, old to new, for project IDs that changed (`carryOver`).
    static func projectGroupRowKeys(renamed ids: [String: String]) -> [String: String] {
        Dictionary(
            ids.map { (SidebarNode.projectGroupRowKey($0.key), SidebarNode.projectGroupRowKey($0.value)) },
            uniquingKeysWith: { first, _ in first })
    }

    /// A project row: its main checkouts (Local first, then by computer name), then each
    /// checkout's worktrees in the same location order, so the same branch at two locations
    /// is two rows with Local first (D-H19).
    static func projectGroupNode(
        _ group: ProjectGroup, workspacesByProject: [String: [Workspace]], now: Date = Date()
    ) -> SidebarNode {
        var mains: [SidebarNode] = []
        var worktrees: [SidebarNode] = []
        let shared = CheckoutDivergence.sharedBranches(group.checkouts.map(\.project.identity))
        for checkout in group.checkouts {
            let rows = SidebarNode.checkoutNodes(
                checkout.project, workspaces: workspacesByProject[checkout.project.projectId] ?? [],
                location: checkout.location, now: now)
            rows.main.sharesBranch = checkout.project.identity?.currentBranch.map(shared.contains) ?? false
            mains.append(rows.main)
            worktrees += rows.worktrees
        }
        // The machine-first tree's project row for each checkout: closing it closed the project.
        let legacy = group.checkouts.map {
            SidebarNode.rowKey("project", $0.project.projectId, under: SidebarNode.legacyMachineKey($0.location))
        }
        return SidebarNode(
            kind: .projectGroup(group), rowKey: SidebarNode.projectGroupRowKey(group.id), children: mains + worktrees,
            legacyRowKeys: legacy)
    }

    /// Where a dragged project lands when dropped at `childIndex` among the top-level rows:
    /// the project ID it then sits before (nil for the end of the list), or nil when the drop
    /// is not among the projects or would leave it where it is. Projects move whole, by
    /// project ID; checkouts are ordered, not dragged.
    static func projectDrop(
        groupId: String, parent: SidebarNode?, childIndex: Int, roots: [SidebarNode]
    ) -> (groupId: String, before: String?)? {
        guard parent == nil else { return nil }
        let groups = roots.prefix { if case .projectGroup = $0.kind { true } else { false } }
            .compactMap { node -> ProjectGroup? in
                if case .projectGroup(let group) = node.kind { group } else { nil }
            }
        guard childIndex >= 0, childIndex <= groups.count,
            let from = groups.firstIndex(where: { $0.id == groupId }),
            // As Move Up/Down: a project awaiting the daemon is not reordered (PERF-LAUNCH-1).
            !groups[from].checkouts.allSatisfy(\.project.isProvisional),
            // `childIndex` counts the dragged row, which leaves its old place first.
            childIndex != from, childIndex != from + 1
        else { return nil }
        return (groupId, childIndex < groups.count ? groups[childIndex].id : nil)
    }

    /// The rows in the tree that were saved under other keys before projects had IDs.
    static func migrationRows(_ nodes: [SidebarNode]) -> [SidebarExpansionMigration.Row] {
        nodes.flatMap { node -> [SidebarExpansionMigration.Row] in
            let own = node.legacyRowKeys.isEmpty
                ? [] : [SidebarExpansionMigration.Row(rowKey: node.rowKey, legacyRowKeys: node.legacyRowKeys)]
            return own + migrationRows(node.children)
        }
    }

    /// Whether every row in the tree holds all the rows it will ever hold. `false` while a
    /// project has yet to read its snapshot and a machine has yet to answer its inventory,
    /// which is how the sidebar looks for the first moments after a relaunch or a machine
    /// connection.
    ///
    /// An empty row in that window is not evidence that nothing is under it, so nothing may
    /// be pruned on that basis. A remote project is registered with the registry before its
    /// snapshot has been read, which is why the registry cannot answer this on its own; and a
    /// machine whose daemon is not running cannot answer for its rows either.
    static func isSettled(_ nodes: [SidebarNode]) -> Bool {
        nodes.allSatisfy { node in
            switch node.kind {
            case .project(let project) where !project.hasLoadedWorktrees:
                return false
            case .machine(let machine) where !machine.reportsCompleteProjects:
                return false
            case .projectGroup, .project, .machine, .localMachine:
                return isSettled(node.children)
            case .worktree, .workspace, .sectionHeader, .addProjectPrompt:
                return true
            }
        }
    }

    /// Which rows to open and which are closed, given the rows the user closed.
    ///
    /// `open` lists the rows on screen that are not recorded closed, parents before children,
    /// in the order they are to be expanded. `closed` is every recorded-closed row still in the
    /// tree. A row inside a closed row has no row of its own, so it is not opened, but it is
    /// still closed — that is what lets it come back as it was when its parent opens again.
    static func expansion(
        _ nodes: [SidebarNode], closedRowKeys: Set<String>, parentOpen: Bool = true
    ) -> (open: [SidebarNode], closed: Set<String>) {
        var open: [SidebarNode] = []
        var closed: Set<String> = []
        for node in nodes where node.isExpandable {
            let isClosed = closedRowKeys.contains(node.rowKey)
            if isClosed {
                closed.insert(node.rowKey)
            } else if parentOpen {
                open.append(node)
            }
            let below = expansion(node.children, closedRowKeys: closedRowKeys, parentOpen: parentOpen && !isClosed)
            open += below.open
            closed.formUnion(below.closed)
        }
        return (open, closed)
    }

    /// The rows above a matching row, outermost first. Empty when the row is at the top level
    /// or is not in the tree.
    static func ancestors(where matches: (SidebarNode) -> Bool, in nodes: [SidebarNode]) -> [SidebarNode] {
        func find(in nodes: [SidebarNode], chain: [SidebarNode]) -> [SidebarNode]? {
            for node in nodes {
                if matches(node) {
                    return chain
                }
                if let found = find(in: node.children, chain: chain + [node]) {
                    return found
                }
            }
            return nil
        }
        // `nil` is no match at all, which a caller reads as "no ancestors".
        return find(in: nodes, chain: []) ?? []
    }

    /// Every checkout and Home in the tree, in sidebar order.
    static func allProjects(in nodes: [SidebarNode]) -> [ProjectState] {
        nodes.flatMap { node -> [ProjectState] in
            switch node.kind {
            case .projectGroup: return allProjects(in: node.children)
            case .project(let p): return [p]
            case .machine(let machine): return [machine.homeWorkspace].compactMap { $0 } + allProjects(in: node.children)
            case .localMachine(_, let home): return [home].compactMap { $0 } + allProjects(in: node.children)
            default: return []
            }
        }
    }

    /// The first worktree row with this id.
    static func worktreeNode(id: String, in nodes: [SidebarNode]) -> SidebarNode? {
        for node in nodes {
            if case .worktree(let worktree) = node.kind, worktree.id == id { return node }
            if let found = worktreeNode(id: id, in: node.children) { return found }
        }
        return nil
    }

    /// Section titles cannot be selected. A machine row can — so keyboard and VoiceOver users
    /// can reach its actions (Return toggles the connection; the context menu and accessibility
    /// actions hold the rest) — but it addresses nothing in the detail view.
    static func isSelectable(_ node: SidebarNode) -> Bool {
        switch node.kind {
        case .sectionHeader, .addProjectPrompt: return false
        case .projectGroup, .project, .worktree, .workspace, .machine, .localMachine: return true
        }
    }

    /// What selecting a row tells the rest of the app; `nil` for rows that report nothing.
    static func selection(for node: SidebarNode) -> SidebarSelection? {
        switch node.kind {
        case .projectGroup(let group):
            // Pinned now: the row acts on this checkout until it is selected again.
            guard let checkout = group.primary?.projectId else { return nil }
            return .projectGroup(group.id, checkout: checkout)
        case .project(let p): return .project(p.projectId)
        case .worktree(let w): return .worktree(w.id, projectId: node.projectId)
        case .workspace(let w): return .workspace(w.id)
        case .localMachine: return .environment(nil)
        case .machine(let machine): return .environment(machine.id)
        case .sectionHeader, .addProjectPrompt: return nil
        }
    }

    /// The row id a selection addresses; `nil` means no row should be selected.
    static func targetId(for selection: SidebarSelection?) -> String? {
        switch selection {
        case .workspace(let id), .worktree(let id, _), .channel(let id), .project(let id): return id
        case .environment(let id): return SidebarNode.machineID(id)
        case .projectGroup(let id, _): return SidebarNode.projectGroupID(id)
        case .nav, nil: return nil
        }
    }

    static func matches(_ node: SidebarNode, selection: SidebarSelection) -> Bool {
        guard targetId(for: selection) == node.id else { return false }
        if case .worktree(_, let projectId?) = selection {
            return node.projectId == projectId
        }
        return true
    }
}

// MARK: - Tree changes

/// Everything one row draws, captured when its tree is built. The nodes hold live
/// `ProjectState` and `MachineState` objects, so two builds can only be told apart by what
/// each drew at the time.
struct SidebarRowSnapshot: Equatable {
    let rowKey: String
    /// Rows above this one; with `rowKey`, the preorder list of snapshots is the tree's shape.
    let depth: Int
    let expanded: SidebarRowPresentation
    let collapsed: SidebarRowPresentation
    /// The titles of the rows above, which compact rows include in their tooltip.
    let path: [String]
    let hasDisclosure: Bool
    let canAdd: Bool
    let machineState: MachineConnectionState?
    let machineActions: [String]
}

/// How a rebuilt tree differs from the one on screen.
enum SidebarTreeChange: Equatable {
    case unchanged
    /// Same rows in the same places; these rows (in tree order) draw something new.
    case rows([String])
    /// Rows were added, removed or moved.
    case structure
}

@MainActor
extension SidebarTree {
    /// The tree in preorder, one snapshot per row.
    static func rowSnapshots(_ nodes: [SidebarNode]) -> [SidebarRowSnapshot] {
        var rows: [SidebarRowSnapshot] = []
        func visit(_ nodes: [SidebarNode], depth: Int, path: [String]) {
            for node in nodes {
                let expanded = node.presentation(isExpanded: true)
                var machineState: MachineConnectionState?
                var machineActions: [String] = []
                if case .machine(let machine) = node.kind {
                    machineState = machine.state
                    machineActions = SidebarMenus.machineAccessibilityActions(machine).map { $0.name }
                }
                rows.append(SidebarRowSnapshot(
                    rowKey: node.rowKey, depth: depth, expanded: expanded,
                    collapsed: node.isExpandable ? node.presentation(isExpanded: false) : expanded,
                    path: path, hasDisclosure: node.hasDisclosure, canAdd: node.canAdd,
                    machineState: machineState, machineActions: machineActions))
                visit(node.children, depth: depth + 1, path: path + [expanded.title])
            }
        }
        visit(nodes, depth: 0, path: [])
        return rows
    }

    /// What has to be redrawn to go from `old` to `new`: nothing, a few rows in place, or —
    /// when rows were added, removed or moved — the whole outline.
    static func change(from old: [SidebarRowSnapshot], to new: [SidebarRowSnapshot]) -> SidebarTreeChange {
        guard old.count == new.count,
            zip(old, new).allSatisfy({ $0.rowKey == $1.rowKey && $0.depth == $1.depth })
        else { return .structure }
        let changed = zip(old, new).filter { $0 != $1 }.map { $0.1.rowKey }
        return changed.isEmpty ? .unchanged : .rows(changed)
    }
}

// MARK: - Row presentation

enum SidebarTone {
    case primary, quiet, icon, project, accent, error, success
}

enum SidebarGlyph: Equatable {
    case project, worktree, machine, working, attention, error, finished, idle, suspended, stopped, running, unresolved, document

    var symbol: String? {
        switch self {
        case .project: "folder"
        case .worktree: "arrow.triangle.branch"
        case .machine: "desktopcomputer"
        case .working: nil
        case .attention, .running: "circle.fill"
        case .error: "xmark"
        case .finished: "checkmark"
        case .idle: "circle"
        case .suspended: "pause.fill"
        case .stopped: "square"
        case .unresolved: "ellipsis"
        case .document: "doc"
        }
    }

    var tone: SidebarTone {
        switch self {
        case .project: .project
        case .working, .attention: .accent
        case .error: .error
        case .running, .finished: .success
        default: .icon
        }
    }

    var pointSize: CGFloat {
        switch self {
        case .running: 5
        case .attention: 7
        case .idle, .stopped: 8
        case .suspended, .finished, .error, .unresolved: 9
        default: 12
        }
    }
}

struct SidebarRowPresentation: Equatable {
    struct Note: Equatable {
        let text: String
        let tone: SidebarTone

        static let needsYou = Note(text: "Needs you", tone: .accent)
    }

    struct Count: Equatable {
        let symbol: String
        let label: String
        let value: Int
    }

    /// A checkout's trailing location badge: `Local`, or the computer's name (D-H12).
    struct Badge: Equatable {
        let symbol: String
        let text: String

        init(_ location: CheckoutLocation) {
            // Every computer is a desktop or server today; providers (Sprite) bring a cloud icon.
            symbol = "desktopcomputer"
            text = location.badge
        }
    }

    var title: String
    var glyph: SidebarGlyph?
    var nameTone: SidebarTone = .primary
    var nameSize: CGFloat = 12.5
    var nameIsMedium = false
    var notes: [Note] = []
    var counts: [Count] = []
    var unreadCount = 0
    var badge: Badge?
    /// The row's computer cannot be reached: drawn greyed with its last-known state.
    var isDimmed = false
    var warning: String?
    var tooltip: String?
    var accessibilityLabel: String
    /// The glyph shows a status that may be stale (a project awaiting the daemon).
    var glyphIsDimmed = false

    mutating func includePath(_ path: [String]) {
        var path = path
        if let tooltip, tooltip != title { path.append(tooltip) }
        tooltip = path.joined(separator: " › ")
    }

    static func projectIsProminent(hasChildren: Bool, unread: Int) -> Bool {
        hasChildren || unread > 0
    }

    /// Greys a row whose computer cannot be reached and says why; it is never hidden.
    mutating func applyHealth(_ location: CheckoutLocation?) {
        guard let reason = location?.unreachableReason else { return }
        isDimmed = true
        tooltip = (tooltip.map { $0 + "\n" } ?? "") + reason + ". Shown as last known."
        accessibilityLabel += ", " + reason
    }

    static func displayBranch(_ branch: String) -> String {
        branch.hasPrefix("pu/") ? String(branch.dropFirst(3)) : branch
    }
}

extension SidebarRenderState.WorkspaceRenderState {
    var glyph: SidebarGlyph {
        guard process != .files else { return .document }
        switch signal?.label {
        case "Permission", "Question": return .attention
        case "Error": return .error
        case _ where process == .broken: return .error
        case "Working": return .working
        case "Finished": return .finished
        case "Idle": return .idle
        case "Suspended": return .suspended
        case "Stopped": return .stopped
        default: return [.unresolved, .starting, .stillStarting].contains(process) ? .unresolved : .running
        }
    }

    var attentionNote: SidebarRowPresentation.Note? {
        switch signal?.label {
        case "Permission", "Question":
            return signal.map { .init(text: $0.label, tone: .accent) }
        case "Error": return .init(text: "Error", tone: .error)
        default: return nil
        }
    }

    var counts: [SidebarRowPresentation.Count] {
        var counts: [SidebarRowPresentation.Count] = []
        if paneCount > 1 { counts.append(.init(symbol: "rectangle.split.2x2", label: "panes", value: paneCount)) }
        if tabCount > paneCount { counts.append(.init(symbol: "square.stack", label: "tabs", value: tabCount)) }
        return counts
    }

    var description: String {
        let word: String
        switch glyph {
        case .document: word = "Files"
        case .running: word = "Running"
        case .unresolved:
            switch process {
            case .starting: word = "Starting"
            case .stillStarting: word = "Still starting"
            default: word = "Status unavailable"
            }
        case .error where attentionNote == nil: word = "Broken"
        default: word = signal?.label ?? "Running"
        }
        let detail = signal?.detail ?? ""
        return ([title, word] + (detail.isEmpty ? [] : [detail]) + counts.map { "\($0.value) \($0.label)" })
            .joined(separator: ", ")
    }
}

@MainActor
extension SidebarNode {
    var hasDisclosure: Bool { isExpandable && !children.isEmpty }

    func presentation(isExpanded: Bool) -> SidebarRowPresentation {
        var row: SidebarRowPresentation
        switch kind {
        case .projectGroup(let group):
            let unread = group.checkouts.reduce(0) { $0 + $1.project.channel.unreadCount }
            // Every project holds its main checkouts; it is prominent once anything else is in it.
            let hasContent = children.contains { node in
                if case .project = node.kind { !node.children.isEmpty } else { true }
            }
            let prominent = SidebarRowPresentation.projectIsProminent(hasChildren: hasContent, unread: unread)
            // "No remote" only when a daemon reported the identity; an older one reports none.
            let hasNoRemote = group.hasNoRemote
            row = SidebarRowPresentation(
                title: group.name, glyph: .project, nameSize: 13, nameIsMedium: prominent,
                // Open, each checkout row shows its own count; collapsed, the project row sums them.
                unreadCount: isExpanded ? 0 : unread,
                tooltip: group.remoteKey ?? (hasNoRemote ? "No remote" : nil),
                accessibilityLabel: group.name + ", project")
            if !group.checkouts.contains(where: \.location.isReachable),
                let reason = group.checkouts.first?.location.unreachableReason
            {
                // No checkout can be reached: the project is greyed like its rows, and says why.
                row.isDimmed = true
                row.tooltip = [row.tooltip, reason].compactMap { $0 }.joined(separator: "\n")
                row.accessibilityLabel += ", " + reason
            }
            if hasNoRemote {
                // A repository with no identifying remote (D-H16); its menu offers Publish…
                // (MESH-PROJ.3).
                row.notes.append(.init(text: "No remote", tone: .quiet))
                row.accessibilityLabel += ", no remote"
            }
            let count = group.checkouts.count
            if count > 1 { row.accessibilityLabel += ", \(count) checkouts" }
            if unread > 0 { row.accessibilityLabel += ", \(unread) unread channel messages" }
        case .project(let project):
            let unread = project.channel.unreadCount
            let branch = project.identity?.branchTitle ?? project.projectName
            row = SidebarRowPresentation(
                title: branch, glyph: .worktree, unreadCount: unread, tooltip: project.projectRoot,
                accessibilityLabel: branch)
            if let location { row.badge = .init(location) }
            if let error = project.identity?.gitIdentityError {
                row.tooltip = project.projectRoot + "\n" + "Git identity unavailable: " + error
            }
            if project.isUnavailable {
                row.notes.append(.init(text: "Unavailable", tone: .quiet))
                row.tooltip = "The machine's daemon is unreachable. Unsaved file tabs are kept until it is back."
                row.accessibilityLabel += ", unavailable"
            } else if project.isProvisional {
                if let failure = project.daemonWaitFailure {
                    row.warning = "Not connected"
                    row.tooltip = failure + " Shown as the last session left it."
                    row.accessibilityLabel += ", not connected"
                } else {
                    row.notes.append(.init(text: "Waiting for daemon…", tone: .quiet))
                    row.tooltip = "Shown as the last session left it until the daemon confirms it. "
                        + "Actions that need the daemon are unavailable until then."
                    row.accessibilityLabel += ", waiting for daemon"
                }
            } else if let message = project.worktreeMigrationMessage {
                let warning = "Worktree migration required"
                row.warning = warning
                row.tooltip = message + " Select this project for upgrade instructions."
                row.accessibilityLabel += ", \(warning)"
            } else if project.isRemote, let error = project.registry?.layoutErrorsByProject[project.projectId] {
                row.warning = "Layout error"
                row.tooltip = error + " Retrying; choose Retry Layout to try now."
                row.accessibilityLabel += ", " + error
            }
            // Ahead/behind its upstream (C16): shown when either is non-zero, and always when the
            // same branch is checked out at another location of the project.
            if let upstream = project.identity?.upstream,
                let note = CheckoutDivergence.note(upstream, showsUpToDate: sharesBranch)
            {
                let summary = CheckoutDivergence.summary(upstream)
                row.notes.append(.init(text: note, tone: .quiet))
                row.tooltip = (row.tooltip.map { $0 + "\n" } ?? "") + summary
                row.accessibilityLabel += ", " + summary
            }
            if unread > 0 { row.accessibilityLabel += ", \(unread) unread channel messages" }
        case .worktree(let worktree):
            row = SidebarRowPresentation(
                title: SidebarRowPresentation.displayBranch(worktree.branch), glyph: .worktree,
                tooltip: worktree.branch, accessibilityLabel: worktree.branch)
            if let location { row.badge = .init(location) }
            if !isExpanded, !worktree.agents.isEmpty {
                row.notes.append(.init(text: String(worktree.agents.count), tone: .quiet))
                row.accessibilityLabel += ", \(worktree.agents.count) agents"
            }
        case .workspace(let workspace):
            guard let state = workspaceState else {
                return SidebarRowPresentation(title: workspace.id, glyph: .document, accessibilityLabel: workspace.id)
            }
            var row = SidebarRowPresentation(
                title: state.title, glyph: state.glyph, notes: state.attentionNote.map { [$0] } ?? [],
                counts: state.counts, tooltip: state.description, accessibilityLabel: state.description)
            if state.isProvisional {
                row.glyphIsDimmed = true
                row.tooltip = state.description + " (last session's status; waiting for the daemon)"
                row.accessibilityLabel += ", waiting for daemon"
            }
            row.applyHealth(location)
            return row
        case .machine(let machine):
            var details = Self.machineTooltip(
                name: machine.machine.name, sshHost: machine.machine.isMesh ? nil : machine.machine.sshHost,
                status: machine.statusText)
            if let reason = machine.state.offlineDescription { details += " — " + reason }
            if let error = machine.actionError { details += "\n" + error }
            row = SidebarRowPresentation(
                title: machine.machine.name, glyph: .machine, nameSize: 13, nameIsMedium: true,
                notes: [.init(text: machine.statusText, tone: .quiet)],
                warning: machine.actionError.map { _ in "Error" }, tooltip: details, accessibilityLabel: details)
        case .localMachine(let name, _):
            row = SidebarRowPresentation(
                title: name, glyph: .machine, nameSize: 13, nameIsMedium: true,
                notes: [.init(text: "(this computer)", tone: .quiet)],
                accessibilityLabel: "\(name) (this computer)")
        case .addProjectPrompt:
            return SidebarRowPresentation(
                title: "No projects yet", nameTone: .quiet,
                tooltip: "Add Project\u{2026} registers a folder on this computer.",
                accessibilityLabel: "No projects yet. Add Project")
        case .sectionHeader(let title):
            return SidebarRowPresentation(
                title: title, nameTone: .quiet, nameSize: 11, nameIsMedium: true, accessibilityLabel: title)
        }
        if !isExpanded, subtreeNeedsAttention {
            row.notes.append(.needsYou)
            row.accessibilityLabel += ", Needs you"
        }
        if let badge = row.badge { row.accessibilityLabel += ", " + badge.text }
        row.applyHealth(location)
        return row
    }

    /// A machine row's tooltip head: its name, its SSH host when it has one (a mesh computer has
    /// none, so no empty parentheses), and its status.
    nonisolated static func machineTooltip(name: String, sshHost: String?, status: String) -> String {
        guard let sshHost, !sshHost.isEmpty else { return "\(name): \(status)" }
        return "\(name) (\(sshHost)): \(status)"
    }
}
