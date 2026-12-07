import Foundation

/// Where a workspace lives: directly in the project root, or inside a git worktree.
/// Mirrors the manifest's only two containers (`Manifest.agents` vs `WorktreeEntry.agents`).
nonisolated enum WorkspaceContainer: Equatable, Hashable, Sendable {
    case projectRoot
    case worktree(String)

    var worktreeId: String? {
        if case .worktree(let id) = self { return id }
        return nil
    }
}

/// What a tab shows. Shells are agents too (the daemon spawns them under an `ag-` ID).
nonisolated enum SurfaceContent: Equatable, Sendable {
    /// A tab waiting for the palette: spawn an agent, open a file, or stay empty.
    case empty
    /// The shared Point Guard chat, retained by AppState while this tab is hidden.
    case pointGuard
    case agent(String)
    /// The file navigator/editor. `path` is the absolute file to show; `nil` opens the navigator alone.
    case file(path: String?)
    /// A tab of the project's browser, which runs on the project's machine. `tabId` is the
    /// daemon's tab (`nil` until opened); `url` is the last page shown, so a tab lost to a
    /// daemon or browser restart reopens where it was.
    case browser(tabId: String?, url: String?)

    var agentId: String? {
        if case .agent(let id) = self { return id }
        return nil
    }
}

/// One tab. The ID is stable for the tab's lifetime — moving it between panes keeps it —
/// so it is what reservations, drag and drop, and `pu tab` (as `t<id>`) address.
nonisolated struct Surface: Identifiable, Equatable, Sendable {
    let id: Int
    var content: SurfaceContent
    /// The agent that opened this tab with a workspace command; `nil` when the person did.
    var openedBy: String? = nil
    /// When a workspace command opened it, in milliseconds since the Unix epoch.
    var openedAtMs: Int64? = nil
}

/// The content of one leaf of the split tree: an ordered stack of tabs, one of them active.
/// A pane always holds at least one tab; an "empty pane" is a pane whose only tab is `.empty`.
nonisolated struct Pane: Equatable, Sendable {
    var tabs: [Surface]
    var activeTabId: Int

    var activeTab: Surface? { tabs.first { $0.id == activeTabId } ?? tabs.first }

    var activeIndex: Int? { tabs.firstIndex { $0.id == activeTabId } }

    func index(of surfaceId: Int) -> Int? { tabs.firstIndex { $0.id == surfaceId } }

    /// Remove a tab. When it was the active one, its left neighbour becomes active —
    /// or the new first tab when it was leftmost.
    @discardableResult
    mutating func remove(surfaceId: Int) -> Surface? {
        guard let index = index(of: surfaceId) else { return nil }
        let removed = tabs.remove(at: index)
        if activeTabId == surfaceId, !tabs.isEmpty {
            activeTabId = tabs[max(0, index - 1)].id
        }
        return removed
    }
}

/// A workspace is the single unit of the UI: **one sidebar row, one pane layout.**
///
/// This type is the reason panes can no longer decompose into loose sidebar items.
/// The sidebar renders workspaces and nothing else — there is no code path that turns
/// an agent into a row on its own — so a pane and a stray row for the same agent are
/// not two states that must be kept in sync, they are one state.
///
/// Layout and content are separate: `root` is pure geometry, and `panes` maps each of its
/// leaves to a tab stack of surfaces. Invariants, restored by `normalize()`:
/// 1. The keys of `panes` are exactly the tree's leaf IDs, and every pane has a tab.
/// 2. Surface IDs are unique within the workspace and below `nextSurfaceId`.
/// 3. Every live agent in the manifest occupies exactly one surface of exactly one workspace —
///    `WorkspaceReconciler.reconcile` is the only function that establishes that, and it is
///    total: any (stored layout, manifest) pair maps to one canonical answer.
nonisolated struct Workspace: Identifiable, Equatable, Sendable {
    let id: String
    var container: WorkspaceContainer
    var root: PaneSplitNode
    var panes: [Int: Pane]
    var focusedLeafId: Int
    var nextLeafId: Int
    var nextSurfaceId: Int

    /// Leaves missing from `panes` get a single empty tab, so a caller can describe just the
    /// geometry plus whichever panes it cares about.
    init(
        id: String, container: WorkspaceContainer, root: PaneSplitNode, panes: [Int: Pane] = [:],
        focusedLeafId: Int, nextLeafId: Int, nextSurfaceId: Int = 0
    ) {
        self.id = id
        self.container = container
        self.root = root
        self.panes = panes
        self.focusedLeafId = focusedLeafId
        self.nextLeafId = nextLeafId
        self.nextSurfaceId = nextSurfaceId
        normalize()
    }

    /// A brand-new single-pane workspace holding one agent.
    /// The ID is derived from the agent so it is stable across launches without any
    /// random or time-based input — restarting can never invent a different grouping.
    /// The reconciler passes an explicit ID from `adoptionId(forAgentId:takenIds:)` so an
    /// adopted workspace can never share an ID with a kept workspace.
    static func adopting(
        agentId: String, container: WorkspaceContainer, id: String? = nil
    ) -> Workspace {
        Workspace(
            id: id ?? "ws-\(agentId)",
            container: container,
            root: .leaf(id: 0),
            panes: [0: Pane(tabs: [Surface(id: 0, content: .agent(agentId))], activeTabId: 0)],
            focusedLeafId: 0,
            nextLeafId: 1,
            nextSurfaceId: 1
        )
    }

    /// The ID for a workspace adopting `agentId`: `ws-<agentId>`, or when a kept workspace
    /// already uses that ID (it once adopted the agent, which has since moved out of it), the
    /// first free one of `ws-<agentId>-2`, `-3`, ... Reusing `ws-<agentId>` publishes two
    /// workspaces with one ID (WIN-6.2 fix, caught by WIN-6.1's random layouts).
    /// Deterministic: the same taken IDs always give the same answer, and the adopted
    /// workspace keeps its ID on the next reconcile because it then holds the agent.
    static func adoptionId(forAgentId agentId: String, takenIds: Set<String>) -> String {
        let base = "ws-\(agentId)"
        guard takenIds.contains(base) else { return base }
        var suffix = 2
        while takenIds.contains("\(base)-\(suffix)") { suffix += 1 }
        return "\(base)-\(suffix)"
    }

    /// The Point Guard navigation item owns a root workspace for each open project.
    var isPointGuard: Bool { id.hasPrefix("ws-point-guard:") }

    static func pointGuardId(projectRoot: String) -> String {
        "ws-point-guard:" + projectRoot
    }

    static func pointGuard(projectRoot: String) -> Workspace {
        Workspace(
            id: pointGuardId(projectRoot: projectRoot), container: .projectRoot, root: .leaf(id: 0),
            panes: [0: Pane(tabs: [Surface(id: 0, content: .pointGuard)], activeTabId: 0)],
            focusedLeafId: 0, nextLeafId: 1, nextSurfaceId: 1)
    }

    /// Closing the final tab returns the built-in workspace to chat. Keep counters growing
    /// so an outstanding spawn can never bind to a newly created tab with a recycled ID.
    mutating func resetToPointGuard() {
        let leafId = nextLeafId
        nextLeafId += 1
        root = .leaf(id: leafId)
        let surface = makeSurface(.pointGuard)
        panes = [leafId: Pane(tabs: [surface], activeTabId: surface.id)]
        focusedLeafId = leafId
        container = .projectRoot
    }

    // MARK: - Queries

    var paneCount: Int { root.leafCount }

    var tabCount: Int { panes.values.reduce(0) { $0 + $1.tabs.count } }

    /// Every tab in layout order: panes in tree order, tabs in stack order.
    var surfaces: [(leafId: Int, surface: Surface)] {
        root.allLeafIds.flatMap { leafId in
            (panes[leafId]?.tabs ?? []).map { (leafId: leafId, surface: $0) }
        }
    }

    /// Agent IDs occupying tabs, in layout order.
    var agentIds: [String] { surfaces.compactMap(\.surface.content.agentId) }

    /// The agent that names this workspace in the sidebar — the first tab holding one.
    var primaryAgentId: String? { agentIds.first }

    var focusedPane: Pane? { panes[focusedLeafId] }

    var focusedSurface: Surface? { focusedPane?.activeTab }

    var focusedAgentId: String? { focusedSurface?.content.agentId }

    func contains(agentId: String) -> Bool { agentIds.contains(agentId) }

    /// Nothing the user opened is left: no agent tab and no file tab, only empty tabs (or
    /// none). Such a workspace is a ghost row and goes away — unless a spawn is pending into
    /// one of its empty tabs, which the caller knows and this type does not.
    var isGhost: Bool {
        if isPointGuard { return false }
        return !surfaces.contains { surface in
            switch surface.surface.content {
            case .agent, .file, .pointGuard, .browser: true
            case .empty: false
            }
        }
    }

    /// The pane holding a tab.
    func leafId(ofSurface surfaceId: Int) -> Int? {
        surfaces.first { $0.surface.id == surfaceId }?.leafId
    }

    func surface(id surfaceId: Int) -> Surface? {
        surfaces.first { $0.surface.id == surfaceId }?.surface
    }

    /// The tab holding an agent, and the pane it is in.
    func location(ofAgent agentId: String) -> (leafId: Int, surfaceId: Int)? {
        surfaces.first { $0.surface.content.agentId == agentId }.map { ($0.leafId, $0.surface.id) }
    }

    // MARK: - Pane Mutations

    /// Split a pane. The new pane starts with one tab showing `content` and takes focus.
    /// Returns the new pane's leaf ID, or `nil` when there is no room for another pane.
    @discardableResult
    mutating func split(leafId: Int, axis: PaneSplitNode.Axis, content: SurfaceContent = .empty) -> Int? {
        guard root.canSplit(axis: axis), panes[leafId] != nil else { return nil }
        root = root.splittingLeaf(id: leafId, axis: axis, nextId: &nextLeafId)
        let newLeafId = nextLeafId - 1
        let surface = makeSurface(content)
        panes[newLeafId] = Pane(tabs: [surface], activeTabId: surface.id)
        focusedLeafId = newLeafId
        return newLeafId
    }

    /// Remove a pane and every tab in it. Returns the agents those tabs held so the caller
    /// can kill them. Removing the last pane leaves the workspace with no panes at all —
    /// a state that cannot be shown, so the caller drops the workspace instead.
    @discardableResult
    mutating func closePane(leafId: Int) -> [String] {
        guard let pane = panes.removeValue(forKey: leafId) else { return [] }
        let sibling = root.siblingLeafId(of: leafId)
        if let newRoot = root.removingLeaf(id: leafId) {
            root = newRoot
            if focusedLeafId == leafId {
                focusedLeafId = sibling ?? root.firstLeafId
            }
        }
        return pane.tabs.compactMap(\.content.agentId)
    }

    mutating func setRatio(_ ratio: CGFloat, forSplitIdentifiedByFirstLeaf leafId: Int) {
        root = root.settingRatio(ratio, forSplitIdentifiedByFirstLeaf: leafId)
    }

    mutating func moveFocus(direction: FocusDirection) {
        let (axis, forward) = direction.axisAndDirection
        if let adjacent = root.findAdjacentLeaf(from: focusedLeafId, axis: axis, forward: forward) {
            focusedLeafId = adjacent
        }
    }

    // MARK: - Tab Mutations

    /// Open a tab right after the pane's active one. It becomes active and its pane takes focus.
    @discardableResult
    mutating func newTab(leafId: Int, content: SurfaceContent = .empty) -> Int? {
        guard var pane = panes[leafId] else { return nil }
        let surface = makeSurface(content)
        let insertAt = (pane.activeIndex ?? pane.tabs.count - 1) + 1
        pane.tabs.insert(surface, at: insertAt)
        pane.activeTabId = surface.id
        panes[leafId] = pane
        focusedLeafId = leafId
        return surface.id
    }

    /// Show a tab and focus its pane.
    mutating func selectTab(_ surfaceId: Int) {
        guard let leafId = leafId(ofSurface: surfaceId) else { return }
        panes[leafId]?.activeTabId = surfaceId
        focusedLeafId = leafId
    }

    /// Show the tab at a 0-based position in a pane. Out-of-range positions do nothing.
    mutating func selectTab(leafId: Int, index: Int) {
        guard let pane = panes[leafId], pane.tabs.indices.contains(index) else { return }
        selectTab(pane.tabs[index].id)
    }

    mutating func selectLastTab(leafId: Int) {
        guard let last = panes[leafId]?.tabs.last else { return }
        selectTab(last.id)
    }

    /// Step through a pane's tabs, wrapping at either end.
    mutating func cycleTab(leafId: Int, by offset: Int) {
        guard let pane = panes[leafId], !pane.tabs.isEmpty else { return }
        let current = pane.activeIndex ?? 0
        let count = pane.tabs.count
        selectTab(pane.tabs[((current + offset) % count + count) % count].id)
    }

    /// Close a tab. Returns the agent it held so the caller can kill it. A pane whose last
    /// tab closes is removed, exactly as if the pane itself had been closed.
    @discardableResult
    mutating func closeTab(_ surfaceId: Int) -> [String] {
        guard let leafId = leafId(ofSurface: surfaceId) else { return [] }
        if panes[leafId]?.tabs.count == 1 {
            return closePane(leafId: leafId)
        }
        let removed = panes[leafId]?.remove(surfaceId: surfaceId)
        return removed?.content.agentId.map { [$0] } ?? []
    }

    /// Move a tab to a 0-based position in another (or the same) pane. The tab keeps its ID
    /// and content — an agent in it keeps running — and becomes active where it lands.
    /// A source pane left with no tabs collapses.
    mutating func moveTab(_ surfaceId: Int, toLeaf targetLeafId: Int, index: Int? = nil) {
        guard let sourceLeafId = leafId(ofSurface: surfaceId), panes[targetLeafId] != nil,
            let surface = panes[sourceLeafId]?.remove(surfaceId: surfaceId)
        else { return }

        var target = panes[targetLeafId]!
        let insertAt = min(max(0, index ?? target.tabs.count), target.tabs.count)
        target.tabs.insert(surface, at: insertAt)
        target.activeTabId = surface.id
        panes[targetLeafId] = target

        if panes[sourceLeafId]?.tabs.isEmpty == true {
            panes[sourceLeafId] = nil
            root = root.removingLeaf(id: sourceLeafId) ?? root
        }
        focusedLeafId = targetLeafId
    }

    /// Move a tab to just before another tab, in that tab's pane — what dropping one tab onto
    /// another does. Accounts for the moved tab leaving an earlier slot in the same pane.
    mutating func moveTab(_ surfaceId: Int, before targetSurfaceId: Int) {
        guard surfaceId != targetSurfaceId, let targetLeafId = leafId(ofSurface: targetSurfaceId),
            var index = panes[targetLeafId]?.index(of: targetSurfaceId)
        else { return }
        if leafId(ofSurface: surfaceId) == targetLeafId,
            let from = panes[targetLeafId]?.index(of: surfaceId), from < index
        {
            index -= 1
        }
        moveTab(surfaceId, toLeaf: targetLeafId, index: index)
    }

    /// Move a tab out of its pane into a new pane split off beside it — tmux's break-pane,
    /// within the workspace. Does nothing for a pane's only tab (there is nothing to break
    /// away from) or when the grid is full. Returns the new pane's leaf ID. Moving a tab
    /// onto another pane's strip (`moveTab`) is the way back.
    @discardableResult
    mutating func breakTab(_ surfaceId: Int, axis: PaneSplitNode.Axis) -> Int? {
        guard let sourceLeafId = leafId(ofSurface: surfaceId),
            let source = panes[sourceLeafId], source.tabs.count > 1,
            root.canSplit(axis: axis)
        else { return nil }

        root = root.splittingLeaf(id: sourceLeafId, axis: axis, nextId: &nextLeafId)
        let newLeafId = nextLeafId - 1
        guard let surface = panes[sourceLeafId]?.remove(surfaceId: surfaceId) else { return nil }
        panes[newLeafId] = Pane(tabs: [surface], activeTabId: surface.id)
        focusedLeafId = newLeafId
        return newLeafId
    }

    /// Record who opened a tab with a workspace command, and when (ms since the epoch).
    mutating func markOpened(_ surfaceId: Int, by openedBy: String?, at openedAtMs: Int64) {
        guard let leafId = leafId(ofSurface: surfaceId),
            let index = panes[leafId]?.index(of: surfaceId)
        else { return }
        panes[leafId]?.tabs[index].openedBy = openedBy
        panes[leafId]?.tabs[index].openedAtMs = openedAtMs
    }

    /// Change what a tab shows — a reservation being fulfilled, or the palette's choice.
    mutating func setContent(_ content: SurfaceContent, forSurface surfaceId: Int) {
        guard let leafId = leafId(ofSurface: surfaceId),
            let index = panes[leafId]?.index(of: surfaceId)
        else { return }
        panes[leafId]?.tabs[index].content = content
    }

    /// Remove every tab matching `predicate`, collapsing panes left empty. Returns `false`
    /// when no pane survives, in which case the workspace must be dropped.
    mutating func removeSurfaces(where predicate: (Surface) -> Bool) -> Bool {
        var emptied = Set<Int>()
        for (leafId, var pane) in panes {
            let doomed = pane.tabs.filter(predicate).map(\.id)
            guard !doomed.isEmpty else { continue }
            for surfaceId in doomed { pane.remove(surfaceId: surfaceId) }
            if pane.tabs.isEmpty {
                emptied.insert(leafId)
            } else {
                panes[leafId] = pane
            }
        }
        guard !emptied.isEmpty else { return true }
        for leafId in emptied { panes[leafId] = nil }
        guard let pruned = root.removingLeaves(ids: emptied) else { return false }
        root = pruned
        return true
    }

    private mutating func makeSurface(_ content: SurfaceContent) -> Surface {
        defer { nextSurfaceId += 1 }
        return Surface(id: nextSurfaceId, content: content)
    }

    // MARK: - Normalize

    /// Re-establish internal consistency after any structural edit.
    mutating func normalize() {
        if isPointGuard { container = .projectRoot }
        let ids = root.allLeafIds
        let live = Set(ids)
        panes = panes.filter { live.contains($0.key) }

        // Surface IDs must be unique across the workspace; a duplicate (hand-edited or
        // corrupt file) gets a fresh ID rather than silently aliasing another tab.
        nextSurfaceId = max(nextSurfaceId, (panes.values.flatMap(\.tabs).map(\.id).max() ?? -1) + 1)
        var seen = Set<Int>()
        for leafId in ids {
            var pane = panes[leafId] ?? Pane(tabs: [], activeTabId: -1)
            for index in pane.tabs.indices where !seen.insert(pane.tabs[index].id).inserted {
                let wasActive = pane.activeTabId == pane.tabs[index].id
                let duplicate = pane.tabs[index]
                pane.tabs[index] = Surface(
                    id: nextSurfaceId, content: duplicate.content, openedBy: duplicate.openedBy,
                    openedAtMs: duplicate.openedAtMs)
                seen.insert(nextSurfaceId)
                if wasActive { pane.activeTabId = nextSurfaceId }
                nextSurfaceId += 1
            }
            if pane.tabs.isEmpty {
                pane.tabs = [Surface(id: nextSurfaceId, content: .empty)]
                seen.insert(nextSurfaceId)
                nextSurfaceId += 1
            }
            if pane.index(of: pane.activeTabId) == nil {
                pane.activeTabId = pane.tabs[0].id
            }
            panes[leafId] = pane
        }

        if !live.contains(focusedLeafId) {
            focusedLeafId = ids.first ?? 0
        }
        nextLeafId = max(nextLeafId, (ids.max() ?? -1) + 1)
    }
}

/// Also the wire form of `focus_pane`'s `direction` (`left`, `right`, `up`, `down`).
nonisolated enum FocusDirection: String, Codable, Sendable {
    case up, down, left, right

    var axisAndDirection: (PaneSplitNode.Axis, Bool) {
        switch self {
        case .up: (.horizontal, false)
        case .down: (.horizontal, true)
        case .left: (.vertical, false)
        case .right: (.vertical, true)
        }
    }
}

// MARK: - Reconciler

/// The tab an agent was spawned for, as recorded on its manifest entry.
nonisolated struct SpawnPlacement: Codable, Hashable, Sendable {
    let workspace: String
    let surface: Int
}

/// One live agent as the manifest reports it.
nonisolated struct LiveAgent: Equatable, Sendable {
    let id: String
    let container: WorkspaceContainer
    var placement: SpawnPlacement? = nil

    /// A Point Guard workspace's ID embeds the project key of the app that made it, and every
    /// app re-keys it to its own on load (see `WorkspacePersistence`). A placement another Mac
    /// recorded names that Mac's ID, so it is re-keyed the same way.
    func placementRekeyed(projectRoot: String) -> LiveAgent {
        guard let placement, placement.workspace.hasPrefix("ws-point-guard:") else { return self }
        var agent = self
        agent.placement = SpawnPlacement(
            workspace: Workspace.pointGuardId(projectRoot: projectRoot), surface: placement.surface)
        return agent
    }
}

/// Folds a layout document another Mac wrote into this app's layout, one workspace at a time.
///
/// Two apps write the same `.pu/workspaces.json` and every save is conditional, so a save that
/// finds the document changed has to take the other Mac's edits without dropping its own.
/// `base` is the document as this app last read or wrote it; their changes are measured against
/// it. Ours are measured against `oursBase` (by default the same), which a caller can set to the
/// base as its own reconciler shows it, so grouping derived from the manifest is not an edit.
/// A workspace this app changed or added keeps this app's version — also when the other Mac
/// changed it too, so a tab just split here for a spawn survives — and everything else takes
/// theirs. The other Mac then adopts the result: its copy of each workspace is unchanged from
/// its base, so it takes ours and no further write follows.
nonisolated enum WorkspaceLayoutMerge {
    static func merge(
        base: [Workspace], ours: [Workspace], theirs: [Workspace], oursBase: [Workspace]? = nil
    ) -> [Workspace] {
        let baseById = Dictionary(base.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let oursBaseById = Dictionary((oursBase ?? base).map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let oursById = Dictionary(ours.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let theirIds = Set(theirs.map(\.id))
        var result: [Workspace] = []
        for their in theirs {
            if let mine = oursById[their.id] {
                result.append(mine != oursBaseById[their.id] ? mine : their)
            } else if their != baseById[their.id] {
                result.append(their)  // removed here, changed there: keep it
            }
        }
        // Added here, or changed here and removed there.
        result.append(contentsOf: ours.filter { !theirIds.contains($0.id) && $0 != oursBaseById[$0.id] })
        return result
    }
}

/// The single function that turns (stored layout, manifest) into the canonical workspace list.
///
/// It is pure, total, and order-stable: the same inputs always yield the same output, so a
/// restart reproduces exactly the grouping the user last saw. Nothing else in the app is
/// allowed to construct or filter the sidebar's row set.
nonisolated enum WorkspaceReconciler {

    /// Guarantees on the returned list:
    /// 1. Every live agent occupies exactly one tab of exactly one workspace.
    /// 2. No tab references an agent that is no longer in the manifest.
    /// 3. Every workspace holds a live agent or a file tab, or is waiting on a spawn
    ///    (`reserved`) — no ghost rows.
    /// 4. Each workspace's container matches where its agents actually live.
    /// 5. An agent no tab holds yet goes into the empty tab it was spawned for, when that tab
    ///    is still there — so every app showing the project places it the same way.
    static func reconcile(stored: [Workspace], live: [LiveAgent], reserved: Set<String> = []) -> [Workspace] {
        let containerByAgent = Dictionary(live.map { ($0.id, $0.container) }, uniquingKeysWith: { first, _ in first })
        let storedAgentIds = Set(stored.flatMap(\.agentIds))
        var agentByPlacement: [SpawnPlacement: LiveAgent] = [:]
        for agent in live where !storedAgentIds.contains(agent.id) {
            guard let placement = agent.placement, agentByPlacement[placement] == nil else { continue }
            agentByPlacement[placement] = agent
        }
        let placementWorkspaceIds = Set(agentByPlacement.keys.map(\.workspace))

        var claimed = Set<String>()
        var result: [Workspace] = []
        var seenWorkspaceIds = Set<String>()

        for var workspace in stored {
            // A duplicated workspace ID would make selection ambiguous; the first wins.
            guard seenWorkspaceIds.insert(workspace.id).inserted else { continue }

            // Drop tabs whose agent died, and tabs claiming an agent another tab already
            // holds. Empty and file tabs are deliberate and stay.
            var staleSurfaceIds = Set<Int>()
            for (_, surface) in workspace.surfaces {
                guard let agentId = surface.content.agentId else { continue }
                if containerByAgent[agentId] == nil
                    || (workspace.isPointGuard && containerByAgent[agentId] != .projectRoot)
                    || !claimed.insert(agentId).inserted
                {
                    staleSurfaceIds.insert(surface.id)
                }
            }

            if !staleSurfaceIds.isEmpty {
                if !workspace.removeSurfaces(where: { staleSurfaceIds.contains($0.id) }) {
                    if workspace.isPointGuard {
                        workspace.resetToPointGuard()
                    } else {
                        continue  // every pane went away — the workspace goes with it
                    }
                }
            }

            if placementWorkspaceIds.contains(workspace.id) {
                for (_, surface) in workspace.surfaces where surface.content == .empty {
                    let placement = SpawnPlacement(workspace: workspace.id, surface: surface.id)
                    guard let agent = agentByPlacement[placement], !claimed.contains(agent.id),
                        workspace.agentIds.isEmpty || workspace.container == agent.container,
                        !workspace.isPointGuard || agent.container == .projectRoot
                    else { continue }
                    workspace.setContent(.agent(agent.id), forSurface: surface.id)
                    claimed.insert(agent.id)
                }
            }

            // A workspace exists to hold what the user opened. One left with only empty tabs
            // is a ghost row — unless one of those tabs is waiting for its agent.
            guard !workspace.isGhost || reserved.contains(workspace.id) else { continue }

            if let primary = workspace.agentIds.first {
                workspace.container = containerByAgent[primary] ?? workspace.container
            }
            workspace.normalize()
            result.append(workspace)
        }

        // Any live agent no tab claimed becomes its own single-pane workspace.
        // This is the step that makes a loose sidebar item impossible: an agent the layout
        // forgot still surfaces as a workspace, never as a bare agent row.
        var takenIds = Set(result.map(\.id))
        for agent in live where !claimed.contains(agent.id) {
            claimed.insert(agent.id)
            let id = Workspace.adoptionId(forAgentId: agent.id, takenIds: takenIds)
            takenIds.insert(id)
            result.append(.adopting(agentId: agent.id, container: agent.container, id: id))
        }

        return result
    }

    /// Flatten a project's manifest into the ordered agent list the reconciler expects.
    /// Root agents first, then each worktree's agents — manifest order throughout.
    static func liveAgents(rootAgents: [AgentModel], worktrees: [WorktreeModel]) -> [LiveAgent] {
        var live = rootAgents.map { LiveAgent(id: $0.id, container: .projectRoot, placement: $0.placement) }
        for worktree in worktrees {
            live.append(
                contentsOf: worktree.agents.map {
                    LiveAgent(id: $0.id, container: .worktree(worktree.id), placement: $0.placement)
                })
        }
        return live
    }
}
