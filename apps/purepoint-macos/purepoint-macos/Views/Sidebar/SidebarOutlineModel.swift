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
    /// This computer's Home project, whose sessions the Home group shows.
    var localHome: ProjectRenderState? = nil
    let machines: [MachineRenderState]
    /// Project order by project ID, which reshapes the tree.
    var order: [String] = []
    /// This computer's daemon, which greys the Local checkouts when it is stopped.
    var localHealth: CheckoutLocation.Health = .online
    /// The Machines and Projects headings, which the rail does not show.
    var showsHeadings = false

    struct MachineRenderState: Equatable {
        let id: UUID
        let name: String
        let state: MachineConnectionState
        let projects: [ProjectRenderState]
        let home: ProjectRenderState?
        let hasLoadedProjects: Bool
        let showsSnapshot: Bool
    }

    struct ProjectRenderState: Equatable {
        let name: String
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
            /// has waited `OptimisticAgents.slowAfter`. `done`: every agent's process
            /// ended with exit code 0; `broken`: one ended with another code, or none.
            case files, unresolved, starting, stillStarting, running, done, broken
        }

        let id: String
        let title: String
        let paneCount: Int
        let tabCount: Int
        let process: ProcessState
        let signal: AgentSignalPresentation?
        /// Its agents' status is the last session's, not yet the daemon's: drawn dimmed.
        var isProvisional = false
        /// The exit code of the agent that failed with one, said beside `broken`.
        var failedExitCode: Int? = nil
    }
}

@MainActor
extension SidebarRenderState {
    static func make(
        projects: [ProjectState], machines: [MachineState], workspacesByProject: [String: [Workspace]],
        localName: String? = nil, localHome: ProjectState? = nil, order: [String] = [],
        localHealth: CheckoutLocation.Health = .online,
        showsHeadings: Bool = false, now: Date = Date()
    ) -> SidebarRenderState {
        let render = { (project: ProjectState) in
            projectRenderState(project, workspaces: workspacesByProject[project.projectId] ?? [], now: now)
        }
        let machineStates = machines.map { machine in
            MachineRenderState(
                id: machine.machine.id, name: machine.machine.name, state: machine.state,
                projects: machine.projects.map(render), home: machine.homeWorkspace.map(render),
                hasLoadedProjects: machine.hasLoadedProjects, showsSnapshot: machine.showsSnapshot)
        }
        return SidebarRenderState(
            projects: projects.map(render), localName: localName, localHome: localHome.map(render),
            machines: machineStates,
            order: order, localHealth: localHealth, showsHeadings: showsHeadings)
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
        let ended = agents.compactMap { $0 }.filter { !$0.status.isAlive }
        let failed = ended.first { !$0.isDone }
        if agentIds.isEmpty {
            process = .files
        } else if failed != nil {
            process = .broken
        } else if ended.count == agents.count {
            process = .done
        } else if agents.contains(where: { $0 == nil }) {
            process = .unresolved
        } else {
            process = .running
        }
        // A live agent's signal, not one that ended beside it.
        let live = agents.firstIndex { $0?.status.isAlive == true }.flatMap { signals[$0] } ?? (signals.first ?? nil)
        let signal = attention ?? ([.broken, .done].contains(process) ? .unknown : live)
        return WorkspaceRenderState(
            id: workspace.id, title: title, paneCount: workspace.paneCount, tabCount: workspace.tabCount,
            process: process, signal: signal, isProvisional: project.isProvisional,
            failedExitCode: failed?.exitCode)
    }

    private static func projectRenderState(_ project: ProjectState, workspaces: [Workspace], now: Date) -> ProjectRenderState {
        let rootWorkspaces =
            workspaces
            .filter { $0.container == .projectRoot }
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
    /// The tree (MESH-FOUNDATION): under a Machines heading, each computer by its name, this one
    /// first, holding the sessions running at its root; then under a Projects heading, one row
    /// per project, holding the sessions in each of its main
    /// checkouts and each checkout's worktrees, every one naming its computer. The headings are
    /// the full sidebar's (`showsHeadings`); the rail shows none.
    static func build(
        projects: [ProjectState], machines: [MachineState], workspacesByProject: [String: [Workspace]],
        localName: String? = nil, localHome: ProjectState? = nil, order: [String] = [],
        localHealth: CheckoutLocation.Health = .online,
        showsHeadings: Bool = false, now: Date = Date()
    ) -> [SidebarNode] {
        let hues = CheckoutLocation.hues(names: [localName].compactMap { $0 } + machines.map(\.machine.name))
        func colored(_ location: CheckoutLocation) -> CheckoutLocation {
            var location = location
            location.hue = hues[location.name.lowercased()] ?? 0
            return location
        }
        var local = colored(.local(name: localName ?? "This machine"))
        local.health = localHealth
        let checkouts = projects.map { ProjectCheckout(project: $0, location: local) }
            + machines.flatMap { machine in
                let location = colored(.machine(machine))
                return machine.projects.map { ProjectCheckout(project: $0, location: location) }
            }
        let groups = ProjectGrouping.groups(checkouts, order: order)

        // This computer by its name, then the others; a client with no daemon of its own (the
        // iPad) names none here.
        let here = localName.map { _ in
            computerNode(home: localHome, location: local, workspacesByProject: workspacesByProject, now: now)
        }
        let computers = ([here].compactMap { $0 }
            + machines.sorted { CheckoutLocation.precedes(.machine($0), .machine($1)) }.map { machine in
                computerNode(
                    home: machine.homeWorkspace, location: colored(.machine(machine)), workspacesByProject: workspacesByProject,
                    now: now)
            })
        var nodes = groups.map { projectGroupNode($0, workspacesByProject: workspacesByProject, now: now) }
        let shownIds = groups.map(\.id)
        for node in nodes { node.shownGroupIds = shownIds }
        if groups.isEmpty {
            nodes.append(SidebarNode(kind: .addProjectPrompt, rowKey: SidebarNode.rowKey("prompt", "add-project")))
        }
        func heading(_ section: SidebarSection) -> [SidebarNode] {
            !showsHeadings ? [] : [SidebarNode(kind: .section(section), rowKey: SidebarNode.rowKey("section", section.rawValue))]
        }
        return (computers.isEmpty ? [] : heading(.machines) + computers) + heading(.projects) + nodes
    }

    /// A computer's row (MESH-FOUNDATION): its name, holding the sessions running at its root
    /// (`home`, its root workspace; nil until its daemon reports one).
    static func computerNode(
        home: ProjectState?, location: CheckoutLocation, workspacesByProject: [String: [Workspace]],
        now: Date = Date()
    ) -> SidebarNode {
        let key = SidebarNode.rowKey("computer", location.machineId?.uuidString.lowercased() ?? "local")
        let sessions = home.map { home in
            (workspacesByProject[home.projectId] ?? []).map { workspace in
                SidebarNode(
                    kind: .workspace(workspace), rowKey: SidebarNode.rowKey("workspace", workspace.id, under: key),
                    workspaceState: SidebarRenderState.workspace(workspace, in: home, now: now),
                    projectId: home.projectId, owner: home, location: location)
            }
        } ?? []
        return SidebarNode(
            kind: .computer(home: home, location: location), rowKey: key, children: sessions, owner: home,
            location: location)
    }

    /// Project rows' keys, old to new, for project IDs that changed (`carryOver`).
    static func projectGroupRowKeys(renamed ids: [String: String]) -> [String: String] {
        Dictionary(
            ids.map { (SidebarNode.projectGroupRowKey($0.key), SidebarNode.projectGroupRowKey($0.value)) },
            uniquingKeysWith: { first, _ in first })
    }

    /// A project row (MESH-FOUNDATION): the sessions in its main checkouts, then each checkout's
    /// worktrees, both in location order (Local first, then by computer name), each naming its
    /// computer. The project row is the main checkout: there is no row for it.
    static func projectGroupNode(
        _ group: ProjectGroup, workspacesByProject: [String: [Workspace]], now: Date = Date()
    ) -> SidebarNode {
        var sessions: [SidebarNode] = []
        var worktrees: [SidebarNode] = []
        for checkout in group.checkouts {
            let rows = SidebarNode.checkoutNodes(
                checkout.project, workspaces: workspacesByProject[checkout.project.projectId] ?? [],
                location: checkout.location, now: now)
            sessions += rows.sessions
            worktrees += rows.worktrees
        }
        // The machine-first tree's project row for each checkout: closing it closed the project.
        let legacy = group.checkouts.map {
            SidebarNode.rowKey("project", $0.project.projectId, under: SidebarNode.legacyMachineKey($0.location))
        }
        return SidebarNode(
            kind: .projectGroup(group), rowKey: SidebarNode.projectGroupRowKey(group.id),
            children: sessions + worktrees, legacyRowKeys: legacy)
    }

    /// Where a dragged project lands when dropped at `childIndex` among the top-level rows:
    /// the project ID it then sits before (nil for the end of the list), or nil when the drop
    /// is not among the projects or would leave it where it is. Projects move whole, by
    /// project ID; checkouts are ordered, not dragged.
    static func projectDrop(
        groupId: String, parent: SidebarNode?, childIndex: Int, roots: [SidebarNode]
    ) -> (groupId: String, before: String?)? {
        guard parent == nil else { return nil }
        // The headings and computer rows sit above the projects.
        let computers = roots.prefix {
            switch $0.kind {
            case .computer, .section: true
            default: false
            }
        }.count
        let childIndex = childIndex - computers
        let groups = roots.dropFirst(computers)
            .prefix { if case .projectGroup = $0.kind { true } else { false } }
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
    /// project has yet to read its snapshot, which is how the sidebar looks for the first
    /// moments after a relaunch. (A computer yet to answer its inventory has no rows at all:
    /// its controller checks `MachineState.reportsCompleteProjects` too.)
    ///
    /// An empty row in that window is not evidence that nothing is under it, so nothing may
    /// be pruned on that basis. A remote project is registered with the registry before its
    /// snapshot has been read, which is why the registry cannot answer this on its own.
    static func isSettled(_ nodes: [SidebarNode]) -> Bool {
        nodes.allSatisfy { node in
            switch node.kind {
            case .projectGroup(let group):
                return group.checkouts.allSatisfy(\.project.hasLoadedWorktrees) && isSettled(node.children)
            case .computer, .worktree, .workspace, .addProjectPrompt, .section:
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

    /// Every checkout in the tree, in sidebar order.
    static func allProjects(in nodes: [SidebarNode]) -> [ProjectState] {
        nodes.flatMap { node -> [ProjectState] in
            switch node.kind {
            case .projectGroup(let group): return group.checkouts.map(\.project)
            case .computer(let home, _): return home.map { [$0] } ?? []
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

    /// The empty-state prompt and the headings cannot be selected; every other row can.
    static func isSelectable(_ node: SidebarNode) -> Bool {
        switch node.kind {
        case .addProjectPrompt, .section: return false
        case .computer, .projectGroup, .worktree, .workspace: return true
        }
    }

    /// What selecting a row tells the rest of the app; `nil` for rows that report nothing.
    static func selection(for node: SidebarNode) -> SidebarSelection? {
        switch node.kind {
        case .projectGroup(let group):
            // Pinned now: the row acts on this checkout until it is selected again.
            guard let checkout = group.primary?.projectId else { return nil }
            return .projectGroup(group.id, checkout: checkout)
        case .computer(_, let location): return .environment(location.machineId)
        case .worktree(let w): return .worktree(w.id, projectId: node.projectId)
        case .workspace(let w): return .workspace(w.id)
        case .addProjectPrompt, .section: return nil
        }
    }

    /// The row id a selection addresses; `nil` means no row should be selected.
    static func targetId(for selection: SidebarSelection?) -> String? {
        switch selection {
        // A checkout (`.project`) is its project's row: `matches` finds it.
        case .workspace(let id), .worktree(let id, _), .project(let id): return id
        case .projectGroup(let id, _): return SidebarNode.projectGroupID(id)
        case .environment(let machineId): return SidebarNode.computerID(machineId)
        case nil: return nil
        }
    }

    static func matches(_ node: SidebarNode, selection: SidebarSelection) -> Bool {
        switch (selection, node.kind) {
        case (.project(let checkout), .projectGroup(let group)):
            return group.checkouts.contains { $0.project.projectId == checkout }
        default:
            break
        }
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
                rows.append(SidebarRowSnapshot(
                    rowKey: node.rowKey, depth: depth, expanded: expanded,
                    collapsed: node.isExpandable ? node.presentation(isExpanded: false) : expanded,
                    path: path, hasDisclosure: node.hasDisclosure, canAdd: node.canAdd))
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

enum SidebarTone: Equatable {
    case primary, quiet, icon, project, accent, error, success
    /// A section heading's faint text.
    case faint
    /// A computer's own color (`CheckoutLocation.hue`).
    case computer(Int)
}

enum SidebarGlyph: Equatable {
    case computer(hue: Int)
    case project, worktree, working, attention, error, finished, idle, suspended, stopped, running,
        unresolved, document

    var symbol: String? {
        switch self {
        case .computer: "desktopcomputer"
        case .project: "folder"
        case .worktree: "arrow.triangle.branch"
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
        case .computer(let hue): .computer(hue)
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

    /// The trailing computer icon, on a worktree or session row running on another computer: the
    /// icon alone, with the computer's name in its tooltip. Rows on this computer carry none.
    struct Badge: Equatable {
        let symbol: String
        let name: String
        let tone: SidebarTone

        init(_ location: CheckoutLocation) {
            // Every computer is a desktop or server today; providers (Sprite) bring a cloud icon.
            symbol = "desktopcomputer"
            name = location.name
            tone = .computer(location.hue)
        }
    }

    var title: String
    var glyph: SidebarGlyph?
    var nameTone: SidebarTone = .primary
    var nameSize: CGFloat = 12.5
    var nameIsMedium = false
    var notes: [Note] = []
    var counts: [Count] = []
    var badge: Badge?
    /// The row's computer cannot be reached: drawn greyed with its last-known state.
    var isDimmed = false
    var warning: String?
    var tooltip: String?
    var accessibilityLabel: String
    /// The glyph shows a status that may be stale (a project awaiting the daemon).
    var glyphIsDimmed = false
    /// A section heading: small uppercase faint text, not a row to act on.
    var isHeading = false

    mutating func includePath(_ path: [String]) {
        var path = path
        if let tooltip, tooltip != title { path.append(tooltip) }
        tooltip = path.joined(separator: " › ")
    }

    /// Marks a row running on another computer: its icon, and its name in the tooltip and the
    /// accessibility label. A row on this computer is left as it is.
    mutating func nameComputer(_ location: CheckoutLocation) {
        guard !location.isLocal else { return }
        badge = .init(location)
        tooltip = (tooltip.map { $0 + "\n" } ?? "") + "On " + location.name
        accessibilityLabel += ", on " + location.name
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
        case _ where process == .done: return .finished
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
        case .error where attentionNote == nil: word = failedExitCode.map { "Failed (exit \($0))" } ?? "Broken"
        case .finished where process == .done: word = "Done"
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

    /// What a checkout's state adds to its project's row: a quiet note, or a warning.
    enum CheckoutIssue: Equatable {
        case note(String, tooltip: String)
        case warning(String, tooltip: String)
    }

    /// Why `project` (a checkout) needs saying on its project's row; nil when nothing does.
    static func checkoutIssue(_ project: ProjectState) -> CheckoutIssue? {
        if project.isUnavailable {
            return .note(
                "Unavailable",
                tooltip: "The machine's daemon is unreachable. Unsaved file tabs are kept until it is back.")
        }
        if project.isProvisional {
            if let failure = project.daemonWaitFailure {
                return .warning("Not connected", tooltip: failure + " Shown as the last session left it.")
            }
            return .note(
                "Waiting for daemon\u{2026}",
                tooltip: "Shown as the last session left it until the daemon confirms it. "
                    + "Actions that need the daemon are unavailable until then.")
        }
        if let message = project.worktreeMigrationMessage {
            return .warning(
                "Worktree migration required",
                tooltip: message + " Choose Convert\u{2026} from this project's menu to migrate it.")
        }
        if project.isRemote, let error = project.registry?.layoutErrorsByProject[project.projectId] {
            return .warning("Layout error", tooltip: error + " Retrying; choose Retry Layout to try now.")
        }
        if let error = project.identity?.gitIdentityError {
            return .note("Git identity unavailable", tooltip: project.projectRoot + "\n" + error)
        }
        return nil
    }

    func presentation(isExpanded: Bool) -> SidebarRowPresentation {
        var row: SidebarRowPresentation
        switch kind {
        case .computer(let home, let location):
            row = SidebarRowPresentation(
                title: location.name, glyph: .computer(hue: location.hue), nameSize: 13,
                nameIsMedium: !children.isEmpty,
                tooltip: home?.projectRoot, accessibilityLabel: location.name + ", machine")
            row.applyHealth(location)
        case .projectGroup(let group):
            // "No remote" only when a daemon reported the identity; an older one reports none.
            let hasNoRemote = group.hasNoRemote
            row = SidebarRowPresentation(
                title: group.name, glyph: .project, nameSize: 13, nameIsMedium: !children.isEmpty,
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
            // What a checkout's own row used to say, now that the project row is its main checkout.
            let reachable = group.checkouts.contains(where: \.location.isReachable)
            for checkout in group.checkouts {
                // An unreachable computer's checkout: its computer's row and its own greyed rows
                // show it; the project row says why on hover. When none can be reached the row
                // is greyed with the reason already.
                if let reason = checkout.location.unreachableReason {
                    guard reachable else { continue }
                    row.tooltip = [row.tooltip, reason].compactMap { $0 }.joined(separator: "\n")
                    row.accessibilityLabel += ", " + reason
                    continue
                }
                guard let issue = Self.checkoutIssue(checkout.project) else { continue }
                let on = group.checkouts.count > 1 ? " on " + checkout.location.name : ""
                switch issue {
                case .note(let text, let tooltip):
                    row.notes.append(.init(text: text + on, tone: .quiet))
                    row.tooltip = [row.tooltip, tooltip].compactMap { $0 }.joined(separator: "\n")
                    row.accessibilityLabel += ", " + text.lowercased() + on
                case .warning(let text, let tooltip):
                    row.warning = row.warning ?? text + on
                    row.tooltip = [row.tooltip, tooltip].compactMap { $0 }.joined(separator: "\n")
                    row.accessibilityLabel += ", " + text + on
                }
            }
            let count = group.checkouts.count
            if count > 1 { row.accessibilityLabel += ", on \(count) machines" }
        case .worktree(let worktree):
            row = SidebarRowPresentation(
                title: SidebarRowPresentation.displayBranch(worktree.branch), glyph: .worktree,
                tooltip: worktree.branch, accessibilityLabel: worktree.branch)
            if namesComputer, let location { row.nameComputer(location) }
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
            if namesComputer, let location { row.nameComputer(location) }
            row.applyHealth(location)
            return row
        case .section(let section):
            var heading = SidebarRowPresentation(
                title: section.title.uppercased(), nameTone: .faint, nameSize: 10, nameIsMedium: true,
                accessibilityLabel: section.title)
            heading.isHeading = true
            return heading
        case .addProjectPrompt:
            return SidebarRowPresentation(
                title: "No projects yet", nameTone: .quiet,
                tooltip: "Add Project\u{2026} registers a folder on this machine.",
                accessibilityLabel: "No projects yet. Add Project")
        }
        if !isExpanded, subtreeNeedsAttention {
            row.notes.append(.needsYou)
            row.accessibilityLabel += ", Needs you"
        }
        row.applyHealth(location)
        return row
    }
}
