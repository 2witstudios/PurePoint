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
    }

    struct ProjectRenderState: Equatable {
        let name: String
        let channelUnread: Int
        let isUnavailable: Bool
        let layoutError: String?
        let migrationMessage: String?
        let projectRoot: String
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
        localName: String? = nil, localHome: ProjectState? = nil, now: Date = Date()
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
                hasLoadedProjects: machine.hasLoadedProjects)
        }
        return SidebarRenderState(
            projects: projects.map(render),
            localName: localName, localHome: localHome.map(render), machines: machineStates)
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
    static func build(
        projects: [ProjectState], machines: [MachineState], workspacesByProject: [String: [Workspace]],
        localName: String? = nil, localHome: ProjectState? = nil, now: Date = Date()
    ) -> [SidebarNode] {
        func children(projects: [ProjectState], home: ProjectState?, parentKey: String?) -> [SidebarNode] {
            let rootSessions = home.map { project in
                (workspacesByProject[project.projectId] ?? []).map { workspace in
                    SidebarNode(
                        kind: .workspace(workspace), rowKey: SidebarNode.rowKey("workspace", workspace.id, under: parentKey),
                        workspaceState: SidebarRenderState.workspace(workspace, in: project, now: now))
                }
            } ?? []
            return rootSessions + projects.map {
                SidebarNode.projectNode($0, workspaces: workspacesByProject[$0.projectId] ?? [], parentKey: parentKey, now: now)
            }
        }

        var nodes: [SidebarNode] = []
        if localName != nil || !machines.isEmpty { nodes.append(SidebarNode.sectionHeaderNode("Environments")) }
        if let localName {
            let key = SidebarNode.rowKey("machine", "local")
            nodes.append(SidebarNode(
                kind: .localMachine(name: localName, home: localHome), rowKey: key,
                children: children(projects: projects, home: localHome, parentKey: key)))
        } else {
            nodes.insert(contentsOf: children(projects: projects, home: nil, parentKey: nil), at: 0)
        }
        for machine in machines {
            let key = SidebarNode.machineKey(machine.machine.id)
            nodes.append(SidebarNode(
                kind: .machine(machine), rowKey: key,
                children: children(projects: machine.projects, home: machine.homeWorkspace, parentKey: key)))
        }
        return nodes
    }

    /// Where a dragged project lands when dropped at `childIndex` under `parent` (nil for the
    /// top level): the project and its index among its siblings once it's moved, or nil when
    /// the drop is outside its own section or would leave it where it is. A project only
    /// moves among its own section: the local projects, or one machine's.
    static func projectDrop(
        projectId: String, parent: SidebarNode?, childIndex: Int, roots: [SidebarNode]
    ) -> (project: ProjectState, index: Int)? {
        let siblings: [SidebarNode]
        if let parent {
            switch parent.kind {
            case .machine, .localMachine: siblings = parent.children
            default: return nil
            }
        } else {
            // Local projects lead the top level, ahead of the Machines section.
            siblings = Array(roots.prefix { if case .project = $0.kind { true } else { false } })
        }
        let projects = siblings.compactMap { node -> ProjectState? in
            if case .project(let project) = node.kind { project } else { nil }
        }
        let homeRows = siblings.count - projects.count
        let destination = childIndex - homeRows
        guard destination >= 0, destination <= projects.count,
            let from = projects.firstIndex(where: { $0.projectId == projectId }),
            // As Move Up/Down: a project awaiting the daemon is not reordered (PERF-LAUNCH-1).
            !projects[from].isProvisional
        else { return nil }
        // `childIndex` counts the dragged row, which leaves its old place first.
        let to = destination > from ? destination - 1 : destination
        return to == from ? nil : (projects[from], to)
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
            case .project, .machine, .localMachine:
                return isSettled(node.children)
            case .worktree, .workspace, .sectionHeader:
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

    /// Local projects and every machine's projects, in sidebar order.
    static func allProjects(in nodes: [SidebarNode]) -> [ProjectState] {
        nodes.flatMap { node -> [ProjectState] in
            switch node.kind {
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
        case .sectionHeader: return false
        case .project, .worktree, .workspace, .machine, .localMachine: return true
        }
    }

    /// What selecting a row tells the rest of the app; `nil` for rows that report nothing.
    static func selection(for node: SidebarNode) -> SidebarSelection? {
        switch node.kind {
        case .project(let p): return .project(p.projectId)
        case .worktree(let w): return .worktree(w.id, projectId: node.projectId)
        case .workspace(let w): return .workspace(w.id)
        case .localMachine: return .environment(nil)
        case .machine(let machine): return .environment(machine.id)
        case .sectionHeader: return nil
        }
    }

    /// The row id a selection addresses; `nil` means no row should be selected.
    static func targetId(for selection: SidebarSelection?) -> String? {
        switch selection {
        case .workspace(let id), .worktree(let id, _), .channel(let id), .project(let id): return id
        case .environment(let id): return SidebarNode.machineID(id)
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

    var title: String
    var glyph: SidebarGlyph?
    var nameTone: SidebarTone = .primary
    var nameSize: CGFloat = 12.5
    var nameIsMedium = false
    var notes: [Note] = []
    var counts: [Count] = []
    var unreadCount = 0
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
        case .project(let project):
            let unread = project.channel.unreadCount
            let prominent = SidebarRowPresentation.projectIsProminent(hasChildren: !children.isEmpty, unread: unread)
            row = SidebarRowPresentation(
                title: project.projectName, glyph: .project,
                nameSize: 13, nameIsMedium: prominent, unreadCount: unread, accessibilityLabel: project.projectName)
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
            if unread > 0 { row.accessibilityLabel += ", \(unread) unread channel messages" }
        case .worktree(let worktree):
            row = SidebarRowPresentation(
                title: SidebarRowPresentation.displayBranch(worktree.branch), glyph: .worktree,
                tooltip: worktree.branch, accessibilityLabel: worktree.branch)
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
            return row
        case .machine(let machine):
            var details = "\(machine.machine.name) (\(machine.machine.sshHost)): \(machine.statusText)"
            if let reason = machine.state.offlineDescription { details += " — " + reason }
            if let error = machine.actionError { details += "\n" + error }
            row = SidebarRowPresentation(
                title: machine.machine.name, glyph: .machine, nameSize: 13, nameIsMedium: true,
                notes: [.init(text: machine.statusText, tone: .quiet)],
                warning: machine.actionError.map { _ in "Error" }, tooltip: details, accessibilityLabel: details)
        case .localMachine(let name, _):
            row = SidebarRowPresentation(
                title: name, glyph: .machine, nameSize: 13, nameIsMedium: true,
                notes: [.init(text: "(this machine)", tone: .quiet)],
                accessibilityLabel: "\(name) (this machine)")
        case .sectionHeader(let title):
            return SidebarRowPresentation(
                title: title, nameTone: .quiet, nameSize: 11, nameIsMedium: true, accessibilityLabel: title)
        }
        if !isExpanded, subtreeNeedsAttention {
            row.notes.append(.needsYou)
            row.accessibilityLabel += ", Needs you"
        }
        return row
    }
}
