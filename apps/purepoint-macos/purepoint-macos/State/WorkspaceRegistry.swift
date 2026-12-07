import Foundation
import Observation

/// A tab that has asked the daemon for an agent and is waiting for it to appear.
///
/// Reservations are what make spawning deterministic. The tab records its claim *before*
/// the daemon writes the manifest, so when the new agent shows up the reconciler places it
/// in that tab directly. It is never briefly adopted into a workspace of its own, which is
/// how a freshly split pane used to flash as a second sidebar row.
/// Thrown while a remote project's layout is still being read through its host.
private struct RemoteLayoutPending: Error {}

private struct SurfaceReservation {
    let workspaceId: String
    let surfaceId: Int
    let container: WorkspaceContainer
}

/// The single source of truth for pane grouping across every open project.
///
/// The sidebar, the detail view, and the menu commands all read workspaces from here and
/// nowhere else. There is no second list of agents to filter, hide, or subtract — the row
/// set *is* `workspaces(forProject:)`, so a pane and a loose sidebar item for the same agent
/// cannot coexist. `reconcile` is the only writer of that list.
///
/// Projects are keyed by their `ProjectKey.id` — the bare root for local projects (so the
/// `projectRoot` labels below are exactly the old strings), `machine:<uuid>:<root>` for remote.
@Observable
@MainActor
final class WorkspaceRegistry {

    /// Canonical workspaces per project key, in sidebar order.
    private(set) var workspacesByProject: [String: [Workspace]] = [:] {
        didSet { fileTabs.retain(only: Self.fileTabKeys(in: workspacesByProject)) }
    }

    /// The workspace whose grid is on screen. Persisted with its project's layout so
    /// `pu grid show` can say which workspace commands without `--workspace` will reach.
    var activeWorkspaceId: String? {
        didSet {
            guard activeWorkspaceId != oldValue else { return }
            for id in [oldValue, activeWorkspaceId].compactMap({ $0 }) {
                if let root = projectRoot(forWorkspace: id) { scheduleSave(projectRoot: root) }
            }
        }
    }

    /// Editor and navigator state of every open file tab, kept while the tab is off screen.
    @ObservationIgnored let fileTabs = FileTabStore()

    /// Set after a UI-initiated split or new tab so that empty tab opens the command palette.
    var pendingPaletteSurfaceId: Int?

    /// Invoked with (projectRoot, agentId) when a tab holding an agent is closed.
    @ObservationIgnored var onCloseAgent: ((String, String) -> Void)?
    /// Called with (project id, browser tab id) when the last pane tab showing a browser tab closes.
    @ObservationIgnored var onCloseBrowserTab: ((String, String) -> Void)?

    @ObservationIgnored private var reservationsByProject: [String: [SurfaceReservation]] = [:]
    /// The latest live-agent list each project's manifest produced, kept so a pane binding
    /// can reconcile immediately instead of waiting for the next manifest change.
    @ObservationIgnored private var liveByProject: [String: [LiveAgent]] = [:]
    @ObservationIgnored private var loadedProjects = Set<String>()
    @ObservationIgnored private var saveWorkItems: [String: DispatchWorkItem] = [:]
    /// Projects with a layout change not yet written: only these are flushed at quit, so a
    /// remote layout another Mac changed meanwhile is not rewritten from a stale copy.
    @ObservationIgnored private var pendingSaves = Set<String>()
    private(set) var layoutErrorsByProject: [String: String] = [:]
    @ObservationIgnored private let loadWorkspaces: (String) throws -> [Workspace]
    /// Remote projects persist through their machine's daemon rather than the local disk.
    @ObservationIgnored private var remoteSavers: [String: ([Workspace], String?) -> Void] = [:]
    /// Modification time of each loaded local project's layout document as this app last read
    /// or wrote it (nil: there was none). A Mac reaching this one over SSH writes the same
    /// file, so a different time on disk is a change to adopt, never to overwrite.
    @ObservationIgnored private var localLayoutStamps: [String: Int64?] = [:]
    /// Each project's layout document as this app last read or wrote it, in its decoded form:
    /// the base for merging a document another Mac wrote (`WorkspaceLayoutMerge`).
    @ObservationIgnored private var layoutBases: [String: [Workspace]] = [:]
    /// Agents a document adopted from another Mac places in tabs before this app's manifest
    /// lists them (that Mac saw the spawn first). They count as live until the next manifest,
    /// so their tabs — and the split holding them — are not dropped as dead in the meantime.
    @ObservationIgnored private var unconfirmedAgents: [String: [LiveAgent]] = [:]

    /// Projects drawn from disk before the daemon reported them (PERF-LAUNCH-1). Their
    /// layout is neither read here nor written until the daemon's status confirms them:
    /// a launch only reads, and a provisional reconcile could reflect stale agents.
    @ObservationIgnored private var provisionalProjects = Set<String>()
    /// Provisional projects whose layout changed meanwhile; saved once confirmed.
    @ObservationIgnored private var heldSaves = Set<String>()

    init(loadWorkspaces: @escaping (String) throws -> [Workspace] = { try WorkspacePersistence.loadForRegistry(projectRoot: $0) }) {
        self.loadWorkspaces = loadWorkspaces
    }

    /// A remote project's layout is read asynchronously through its host; until it arrives
    /// (see `registerRemoteProject`) nothing is published, so no layout is invented and saved.
    private func isAwaitingRemoteLayout(_ projectRoot: String) -> Bool {
        ProjectKey(id: projectRoot).isRemote && !loadedProjects.contains(projectRoot)
    }

    /// Show a local project from disk until the daemon reports it (PERF-LAUNCH-1). `layout`
    /// is its layout as read off the main thread with `WorkspacePersistence.readOnlyLayout`
    /// and `modifiedMs` the file's time when read; nil leaves the layout to the normal load
    /// once the project is confirmed (it needs a migration, which writes).
    func showProvisionally(projectRoot: String, layout: [Workspace]?, modifiedMs: Int64?) {
        guard !ProjectKey(id: projectRoot).isRemote, !loadedProjects.contains(projectRoot) else { return }
        provisionalProjects.insert(projectRoot)
        guard let layout else { return }
        workspacesByProject[projectRoot] = layout
        loadedProjects.insert(projectRoot)
        // `updateValue` records a missing document as a nil stamp; `= nil` would drop the key.
        localLayoutStamps.updateValue(modifiedMs, forKey: projectRoot)
        layoutBases[projectRoot] = layout
        layoutErrorsByProject[projectRoot] = nil
    }

    /// The daemon reported the project: it is no longer provisional, and a layout change
    /// held meanwhile is saved.
    func confirmProject(_ projectRoot: String) {
        guard provisionalProjects.remove(projectRoot) != nil else { return }
        if heldSaves.remove(projectRoot) != nil { scheduleSave(projectRoot: projectRoot) }
    }

    func isProvisional(_ projectRoot: String) -> Bool { provisionalProjects.contains(projectRoot) }

    /// Adopt a remote project's restored layout and route its saves through `save`.
    func registerRemoteProject(
        _ projectId: String, restored: [Workspace], save: @escaping ([Workspace], String?) -> Void
    ) {
        remoteSavers[projectId] = save
        guard !loadedProjects.contains(projectId) else { return }
        loadedProjects.insert(projectId)
        layoutErrorsByProject[projectId] = nil
        workspacesByProject[projectId] = restored
        layoutBases[projectId] = restored
        if let live = liveByProject[projectId] {
            publish(projectRoot: projectId, stored: restored, live: live)
        }
    }

    /// The project's layout document changed under this app (a conditional save hit a
    /// conflict, or another Mac wrote this Mac's file): merge it with this app's layout instead
    /// of overwriting it, fold in the live agents, and write back whatever this app adds.
    func adoptExternalLayout(_ projectId: String, workspaces: [Workspace]) {
        guard loadedProjects.contains(projectId) else { return }
        saveWorkItems[projectId]?.cancel()
        saveWorkItems[projectId] = nil
        pendingSaves.remove(projectId)
        // Ours are measured against the base as the reconciler would show it now: the grouping it
        // derives from the manifest comes out the same on every Mac, so it is not an edit here.
        // `ours` was published with the unconfirmed agents, so the base is reconciled with them too.
        let base = layoutBases[projectId] ?? []
        let merged = WorkspaceLayoutMerge.merge(
            base: base, ours: decoded(workspacesByProject[projectId] ?? [], projectId: projectId), theirs: workspaces,
            oursBase: liveByProject[projectId].map {
                decoded(
                    WorkspaceReconciler.reconcile(stored: base, live: withUnconfirmed($0, projectRoot: projectId)),
                    projectId: projectId)
            })
        if let live = liveByProject[projectId] {
            let known = Set(live.map(\.id))
            unconfirmedAgents[projectId] = merged.flatMap { workspace in
                workspace.agentIds.filter { !known.contains($0) }.map {
                    LiveAgent(id: $0, container: workspace.container)
                }
            }
        }
        layoutBases[projectId] = workspaces
        workspacesByProject[projectId] = merged
        pruneActiveSelection()
        if let live = liveByProject[projectId] {
            publish(projectRoot: projectId, stored: merged, live: live)
        }
        if decoded(workspacesByProject[projectId] ?? [], projectId: projectId) != workspaces {
            scheduleSave(projectRoot: projectId)
        }
    }

    /// A save of `workspaces` through the project's machine succeeded: it is now the base.
    func layoutWritten(_ projectId: String, workspaces: [Workspace]) {
        guard loadedProjects.contains(projectId) else { return }
        layoutBases[projectId] = decoded(workspaces, projectId: projectId)
    }

    /// `workspaces` as a document read back would give them, so they compare with one.
    private func decoded(_ workspaces: [Workspace], projectId: String) -> [Workspace] {
        guard let data = WorkspacePersistence.documentData(workspaces, activeWorkspaceId: nil) else {
            return workspaces
        }
        return WorkspacePersistence.workspaces(from: data, projectId: projectId)
    }

    /// A remote layout read failed (anything but a missing file). Nothing is published or
    /// saved for the project until a retry succeeds and `registerRemoteProject` runs.
    func setRemoteLayoutError(_ projectId: String, _ message: String?) {
        guard !loadedProjects.contains(projectId) else { return }
        layoutErrorsByProject[projectId] = message.map { "Could not restore this project's layout: " + $0 }
    }

    /// Adopt a local project's layout document if something other than this app wrote it
    /// since this app last read or wrote it — a Mac that opened the project over SSH. Cheap
    /// when nothing changed: one `stat`.
    func adoptLocalLayoutIfChanged(projectRoot: String) {
        guard !ProjectKey(id: projectRoot).isRemote, loadedProjects.contains(projectRoot),
            let known = localLayoutStamps[projectRoot],
            WorkspacePersistence.localModifiedMs(projectRoot: projectRoot) != known,
            let read = try? LocalProjectHost.shared.read(
                path: WorkspacePersistence.filePath(projectRoot: projectRoot),
                maxBytes: WorkspacePersistence.maxRemoteLayoutBytes),
            !read.truncated, !WorkspacePersistence.isNewerThanSupported(data: read.data)
        else { return }
        localLayoutStamps[projectRoot] = read.modifiedMs
        adoptExternalLayout(
            projectRoot, workspaces: WorkspacePersistence.workspaces(from: read.data, projectId: projectRoot))
    }

    /// Names of file tabs in this project's workspaces holding unsaved edits.
    func unsavedFileNames(inProject projectRoot: String) -> [String] {
        (workspacesByProject[projectRoot] ?? []).flatMap { workspace in
            workspace.surfaces.compactMap { _, surface -> String? in
                guard case .file = surface.content,
                    let session = fileTabs.existingSession(workspaceId: workspace.id, surfaceId: surface.id),
                    session.hasUnsavedChanges
                else { return nil }
                return session.editor.currentFile?.name ?? "a file"
            }
        }
    }

    private func loadProjectIfNeeded(_ projectRoot: String) throws -> Bool {
        guard !loadedProjects.contains(projectRoot) else { return false }
        guard !ProjectKey(id: projectRoot).isRemote else { throw RemoteLayoutPending() }
        do {
            // Stamped before the read: a write landing in between then shows as a change.
            let stamp = WorkspacePersistence.localModifiedMs(projectRoot: projectRoot)
            let restored = try loadWorkspaces(projectRoot)
            workspacesByProject[projectRoot] = restored
            loadedProjects.insert(projectRoot)
            // `updateValue` records a missing document as a nil stamp; `= nil` would drop the key.
            localLayoutStamps.updateValue(stamp, forKey: projectRoot)
            layoutBases[projectRoot] = restored
            layoutErrorsByProject[projectRoot] = nil
            return true
        } catch {
            layoutErrorsByProject[projectRoot] = "Could not restore this project's layout: " + error.localizedDescription
            throw error
        }
    }

    // MARK: - Queries

    func workspaces(forProject projectRoot: String) -> [Workspace] {
        workspacesByProject[projectRoot] ?? []
    }

    func workspace(id: String) -> Workspace? {
        for (_, list) in workspacesByProject {
            if let match = list.first(where: { $0.id == id }) { return match }
        }
        return nil
    }

    func projectRoot(forWorkspace id: String) -> String? {
        for (root, list) in workspacesByProject where list.contains(where: { $0.id == id }) {
            return root
        }
        return nil
    }

    /// The workspace holding an agent. Exactly one does, by construction.
    func workspaceId(forAgent agentId: String) -> String? {
        for (_, list) in workspacesByProject {
            if let match = list.first(where: { $0.contains(agentId: agentId) }) { return match.id }
        }
        return nil
    }

    var activeWorkspace: Workspace? {
        activeWorkspaceId.flatMap { workspace(id: $0) }
    }

    /// Uses the same registry and persistence as agent workspaces. The navigation item is
    /// this workspace's sidebar entry, so it does not also appear under the project.
    @discardableResult
    func ensurePointGuardWorkspace(projectRoot: String) throws -> String {
        let didLoad = try loadProjectIfNeeded(projectRoot)
        // Restore/retry must apply the retained manifest. Ordinary visits must not replay
        // a snapshot that can predate a spawn response already bound to one of these tabs.
        if didLoad, let live = liveByProject[projectRoot] {
            publish(projectRoot: projectRoot, stored: workspacesByProject[projectRoot] ?? [], live: live)
        }
        let id = Workspace.pointGuardId(projectRoot: projectRoot)
        if let workspace = workspacesByProject[projectRoot]?.first(where: { $0.id == id }) {
            if !workspace.surfaces.contains(where: { $0.surface.content == .pointGuard }) {
                mutate(workspace.id) { $0.newTab(leafId: $0.focusedLeafId, content: .pointGuard) }
            }
            return workspace.id
        }
        let workspace = Workspace.pointGuard(projectRoot: projectRoot)
        workspacesByProject[projectRoot, default: []].append(workspace)
        scheduleSave(projectRoot: projectRoot)
        return workspace.id
    }

    // MARK: - Reconcile

    /// Fold a project's manifest into the stored layout and publish the canonical result.
    ///
    /// Called on every manifest change and status push. Loading the layout from disk happens
    /// here on first sight of a project — the old code persisted a layout that nothing ever
    /// read back, so every restart silently dissolved the grouping.
    ///
    /// `pending` are agents a spawn reply named that the manifest does not list yet
    /// (`OptimisticAgents.pendingLive`): they count as live, so the tab bound to one is kept
    /// until the manifest catches up.
    func reconcile(
        projectRoot: String, rootAgents: [AgentModel], worktrees: [WorktreeModel], pending: [LiveAgent] = []
    ) {
        var live = WorkspaceReconciler.liveAgents(rootAgents: rootAgents, worktrees: worktrees)
        let listed = Set(live.map(\.id))
        live += pending.filter { !listed.contains($0.id) }
        live = live.map { $0.placementRekeyed(projectRoot: projectRoot) }
        // A failed restore must still retain the current manifest for a later Retry.
        liveByProject[projectRoot] = live
        if isAwaitingRemoteLayout(projectRoot) {
            // Show the agents now, in a default layout. Nothing is saved until the machine's
            // layout has been read (no saver is registered), and that layout then replaces it.
            publish(projectRoot: projectRoot, stored: workspacesByProject[projectRoot] ?? [], live: live)
            return
        }
        // A provisional project's layout is only what was read at launch; one that needs the
        // writing load waits until the daemon confirms the project.
        if provisionalProjects.contains(projectRoot), !loadedProjects.contains(projectRoot) { return }
        do { _ = try loadProjectIfNeeded(projectRoot) } catch { return }
        // A Mac working on this project over SSH may have just written the tab this new agent
        // was spawned for; take its layout first so the agent lands there.
        adoptLocalLayoutIfChanged(projectRoot: projectRoot)
        // This manifest is current: an agent a document names that it lacks has exited.
        unconfirmedAgents[projectRoot] = nil
        publish(projectRoot: projectRoot, stored: workspacesByProject[projectRoot] ?? [], live: live)
    }

    /// `live` plus the agents an adopted document placed before the manifest listed them.
    private func withUnconfirmed(_ live: [LiveAgent], projectRoot: String) -> [LiveAgent] {
        let known = Set(live.map(\.id))
        return live + (unconfirmedAgents[projectRoot] ?? []).filter { !known.contains($0.id) }
    }

    /// Reconcile `stored` against `live` and publish the result if it changed.
    private func publish(projectRoot: String, stored: [Workspace], live: [LiveAgent]) {
        let live = withUnconfirmed(live, projectRoot: projectRoot)
        let reconciled = WorkspaceReconciler.reconcile(
            stored: stored, live: deferringReservedAgents(projectRoot: projectRoot, stored: stored, live: live),
            reserved: reservedWorkspaceIds(projectRoot: projectRoot))
        guard reconciled != workspacesByProject[projectRoot] else { return }

        workspacesByProject[projectRoot] = reconciled
        pruneActiveSelection()
        scheduleSave(projectRoot: projectRoot)
    }

    /// Hold back agents that no tab has claimed while a tab in their container is waiting
    /// for its spawn response. Which of them belongs to the reservation is only known once the
    /// response binds an ID, so adopting any of them now could hand the pane to an unrelated
    /// agent or surface the real one as a workspace of its own.
    private func deferringReservedAgents(
        projectRoot: String, stored: [Workspace], live: [LiveAgent]
    ) -> [LiveAgent] {
        guard let reservations = reservationsByProject[projectRoot], !reservations.isEmpty else { return live }
        let reservedContainers = Set(reservations.map(\.container))
        // An agent whose recorded placement is a reserved tab is that reservation's agent: the
        // reconciler can put it there now, before the spawn reply arrives.
        let reservedTabs = Set(reservations.map { SpawnPlacement(workspace: $0.workspaceId, surface: $0.surfaceId) })
        let placed = Set(stored.flatMap(\.agentIds))
        return live.filter {
            placed.contains($0.id) || $0.placement.map(reservedTabs.contains) == true
                || !reservedContainers.contains($0.container)
        }
    }

    private func reservedWorkspaceIds(projectRoot: String) -> Set<String> {
        Set((reservationsByProject[projectRoot] ?? []).map(\.workspaceId))
    }

    /// Drop the active selection if its workspace no longer exists.
    private func pruneActiveSelection() {
        if let id = activeWorkspaceId, workspace(id: id) == nil {
            activeWorkspaceId = nil
        }
    }

    // MARK: - Reservations

    /// Add a workspace holding one empty tab, reserved for the agent a spawn request is about
    /// to create, and return that tab. It is the spawn's placeholder sidebar row: the agent
    /// fills this same workspace when it arrives, so the row is reconfigured, never replaced.
    /// Returns nil when the project's layout cannot be loaded.
    func addReservedWorkspace(projectRoot: String, container: WorkspaceContainer) -> SpawnPlacement? {
        if !isAwaitingRemoteLayout(projectRoot) {
            do { _ = try loadProjectIfNeeded(projectRoot) } catch { return nil }
        }
        var taken = Set(workspacesByProject.values.flatMap { $0.map(\.id) })
        var id: String
        repeat {
            id = "ws-new-" + UUID().uuidString.prefix(8).lowercased()
        } while !taken.insert(id).inserted
        let workspace = Workspace(
            id: id, container: container, root: .leaf(id: 0),
            panes: [0: Pane(tabs: [Surface(id: 0, content: .empty)], activeTabId: 0)],
            focusedLeafId: 0, nextLeafId: 1, nextSurfaceId: 1)
        reservationsByProject[projectRoot, default: []].append(
            SurfaceReservation(workspaceId: id, surfaceId: 0, container: container))
        workspacesByProject[projectRoot, default: []].append(workspace)
        if !isAwaitingRemoteLayout(projectRoot) { scheduleSave(projectRoot: projectRoot) }
        return SpawnPlacement(workspace: id, surface: 0)
    }

    /// Whether a tab is still waiting for its spawn.
    func isReserved(workspaceId: String, surfaceId: Int) -> Bool {
        reservationsByProject.values.contains { list in
            list.contains { $0.workspaceId == workspaceId && $0.surfaceId == surfaceId }
        }
    }

    /// Claim a tab for the agent a spawn request is about to create.
    func reserveSurface(projectRoot: String, workspaceId: String, surfaceId: Int) {
        guard let target = workspace(id: workspaceId) else { return }
        reservationsByProject[projectRoot, default: []].append(
            SurfaceReservation(workspaceId: workspaceId, surfaceId: surfaceId, container: target.container)
        )
    }

    /// The spawn response arrived first — bind the agent to its tab immediately.
    func fulfillReservation(projectRoot: String, workspaceId: String, surfaceId: Int, agentId: String) {
        dropReservation(projectRoot: projectRoot, workspaceId: workspaceId, surfaceId: surfaceId)
        setAgent(agentId, workspaceId: workspaceId, surfaceId: surfaceId)
    }

    /// The spawn failed or completed — stop holding the tab, and let any agents that were
    /// held back behind the reservation surface.
    func releaseReservation(projectRoot: String, workspaceId: String, surfaceId: Int) {
        dropReservation(projectRoot: projectRoot, workspaceId: workspaceId, surfaceId: surfaceId)
        if let live = liveByProject[projectRoot] {
            publish(projectRoot: projectRoot, stored: workspacesByProject[projectRoot] ?? [], live: live)
            return
        }
        // No snapshot yet, so nothing to reconcile against: reconciling with an empty list
        // would prune the whole saved layout. Drop just this workspace, if it is a placeholder
        // that now holds nothing and waits for nothing.
        let isEmptyGhost = { (workspace: Workspace) in
            workspace.id == workspaceId
                && workspace.surfaces.allSatisfy { $0.surface.content == .empty }
                && !self.reservedWorkspaceIds(projectRoot: projectRoot).contains(workspaceId)
        }
        guard let stored = workspacesByProject[projectRoot], stored.contains(where: isEmptyGhost) else { return }
        workspacesByProject[projectRoot] = stored.filter { !isEmptyGhost($0) }
        pruneActiveSelection()
        if !isAwaitingRemoteLayout(projectRoot) { scheduleSave(projectRoot: projectRoot) }
    }

    private func dropReservation(projectRoot: String, workspaceId: String, surfaceId: Int) {
        guard var reservations = reservationsByProject[projectRoot] else { return }
        if let index = reservations.firstIndex(where: { $0.workspaceId == workspaceId && $0.surfaceId == surfaceId }) {
            reservations.remove(at: index)
        }
        reservationsByProject[projectRoot] = reservations.isEmpty ? nil : reservations
    }

    // MARK: - Pane Mutations

    func split(workspaceId: String, leafId: Int, axis: PaneSplitNode.Axis) {
        mutate(workspaceId) { $0.split(leafId: leafId, axis: axis) }
    }

    /// Close a pane and every tab in it, killing the agents they held.
    func closePane(workspaceId: String, leafId: Int) {
        guard let pane = workspace(id: workspaceId)?.panes[leafId] else { return }
        removeTabs(workspaceId: workspaceId, surfaceIds: pane.tabs.map(\.id)) { $0.closePane(leafId: leafId) }
    }

    /// Close a whole workspace (its sidebar row), killing every agent in it.
    func closeWorkspace(_ workspaceId: String) {
        guard let workspace = workspace(id: workspaceId) else { return }
        removeTabs(workspaceId: workspaceId, surfaceIds: workspace.surfaces.map(\.surface.id)) { workspace in
            let killed = workspace.agentIds
            _ = workspace.removeSurfaces { _ in true }
            return killed
        }
    }

    func setRatio(_ ratio: CGFloat, workspaceId: String, forSplitIdentifiedByFirstLeaf leafId: Int) {
        mutate(workspaceId) { $0.setRatio(ratio, forSplitIdentifiedByFirstLeaf: leafId) }
    }

    func setFocus(workspaceId: String, leafId: Int) {
        mutate(workspaceId) { workspace in
            guard workspace.root.allLeafIds.contains(leafId) else { return }
            workspace.focusedLeafId = leafId
        }
    }

    func moveFocus(workspaceId: String, direction: FocusDirection) {
        mutate(workspaceId) { $0.moveFocus(direction: direction) }
    }

    /// When the focused pane is not showing an agent, focus the first pane that is. Used when
    /// the user clicks a sidebar row: a single-pane workspace opens straight into its terminal
    /// with no second click. Which tab each pane shows is left alone.
    func activate(workspaceId: String) {
        // An unchanged write would still invalidate every observer of the active workspace.
        if activeWorkspaceId != workspaceId { activeWorkspaceId = workspaceId }
        guard let target = workspace(id: workspaceId), !target.isPointGuard, target.focusedAgentId == nil,
            let leafId = target.root.allLeafIds.first(where: { target.panes[$0]?.activeTab?.content.agentId != nil })
        else { return }
        setFocus(workspaceId: workspaceId, leafId: leafId)
    }

    // MARK: - Tab Mutations

    /// Open a tab after the pane's active one. Returns the new tab's ID.
    @discardableResult
    func newTab(workspaceId: String, leafId: Int, content: SurfaceContent = .empty) -> Int? {
        var surfaceId: Int?
        mutate(workspaceId) { surfaceId = $0.newTab(leafId: leafId, content: content) }
        return surfaceId
    }

    func selectTab(workspaceId: String, surfaceId: Int) {
        mutate(workspaceId) { $0.selectTab(surfaceId) }
    }

    /// Select by 0-based position in a pane.
    func selectTab(workspaceId: String, leafId: Int, index: Int) {
        mutate(workspaceId) { $0.selectTab(leafId: leafId, index: index) }
    }

    func selectLastTab(workspaceId: String, leafId: Int) {
        mutate(workspaceId) { $0.selectLastTab(leafId: leafId) }
    }

    func cycleTab(workspaceId: String, leafId: Int, by offset: Int) {
        mutate(workspaceId) { $0.cycleTab(leafId: leafId, by: offset) }
    }

    /// Close a tab, killing the agent it held. Its pane goes with its last tab, and the
    /// workspace goes with its last pane, so neither lingers as an empty shell.
    func closeTab(workspaceId: String, surfaceId: Int) {
        guard workspace(id: workspaceId)?.leafId(ofSurface: surfaceId) != nil else { return }
        removeTabs(workspaceId: workspaceId, surfaceIds: [surfaceId]) { $0.closeTab(surfaceId) }
    }

    /// Move a tab to a 0-based position in a pane (`nil` appends). The agent keeps running.
    func moveTab(workspaceId: String, surfaceId: Int, toLeaf leafId: Int, index: Int? = nil) {
        mutate(workspaceId) { $0.moveTab(surfaceId, toLeaf: leafId, index: index) }
    }

    /// Move a tab to just before another tab — a tab dropped onto a tab.
    func moveTab(workspaceId: String, surfaceId: Int, before targetSurfaceId: Int) {
        mutate(workspaceId) { $0.moveTab(surfaceId, before: targetSurfaceId) }
    }

    func breakTab(workspaceId: String, surfaceId: Int, axis: PaneSplitNode.Axis) {
        mutate(workspaceId) { $0.breakTab(surfaceId, axis: axis) }
    }

    /// Show a browser tab in a tab: an existing tab of the project's browser, or (with no
    /// `tabId`) a new one the pane opens, on `url` if given.
    func openBrowser(workspaceId: String, surfaceId: Int, tabId: String? = nil, url: String? = nil) {
        mutate(workspaceId) { $0.setContent(.browser(tabId: tabId, url: url), forSurface: surfaceId) }
    }

    /// Record which browser tab a pane shows and its page, so it reattaches after a relaunch.
    /// Leaves the tab alone if it shows something else by now.
    func updateBrowser(workspaceId: String, surfaceId: Int, tabId: String, url: String?) {
        guard let surface = workspace(id: workspaceId)?.surfaces.first(where: { $0.surface.id == surfaceId })?.surface,
            case .browser = surface.content
        else { return }
        mutate(workspaceId) { $0.setContent(.browser(tabId: tabId, url: url), forSurface: surfaceId) }
    }

    /// Show the file navigator in a tab (optionally opened on a file). No daemon involved.
    func openFile(workspaceId: String, surfaceId: Int, path: String?) {
        mutate(workspaceId) { $0.setContent(.file(path: path), forSurface: surfaceId) }
    }

    /// Bind an agent to a tab. The binding wins over any other tab still claiming the same
    /// agent, and the project is reconciled straight away so selection and persistence see
    /// one consistent result.
    func setAgent(_ agentId: String?, workspaceId: String, surfaceId: Int) {
        guard let agentId else {
            mutate(workspaceId) { $0.setContent(.empty, forSurface: surfaceId) }
            return
        }
        guard let projectRoot = projectRoot(forWorkspace: workspaceId),
            let list = workspacesByProject[projectRoot],
            let target = list.first(where: { $0.id == workspaceId }),
            target.leafId(ofSurface: surfaceId) != nil
        else { return }

        if target.isPointGuard,
            let liveAgent = liveByProject[projectRoot]?.first(where: { $0.id == agentId }),
            liveAgent.container != .projectRoot
        {
            return
        }

        var stored: [Workspace] = []
        for var workspace in list {
            if workspace.id == workspaceId {
                _ = workspace.removeSurfaces { $0.id != surfaceId && $0.content.agentId == agentId }
                workspace.setContent(.agent(agentId), forSurface: surfaceId)
            } else if workspace.contains(agentId: agentId) {
                guard workspace.removeSurfaces(where: { $0.content.agentId == agentId }) else { continue }
            }
            workspace.normalize()
            stored.append(workspace)
        }

        // The spawn response can beat the manifest; the agent is real even if the retained
        // list has not seen it yet, so it must not be pruned as dead.
        // Kept until the next manifest replaces it, so a publish in between (another tab's
        // reservation released) does not drop the tab either.
        var live = liveByProject[projectRoot] ?? []
        if !live.contains(where: { $0.id == agentId }) {
            live.append(LiveAgent(id: agentId, container: target.container))
            liveByProject[projectRoot] = live
        }
        publish(projectRoot: projectRoot, stored: stored, live: live)
    }

    /// Shared path for closing tabs, panes and workspaces: apply `body`, release reservations
    /// on the removed tabs, drop the workspace when nothing the user opened is left (the same
    /// rule the reconciler applies, applied now rather than at the next manifest change), and
    /// kill the removed agents.
    ///
    /// Nothing closes while the project is provisional (PERF-LAUNCH-1): its agents are the
    /// last session's, and closing kills them through a daemon that has not confirmed them.
    private func removeTabs(workspaceId: String, surfaceIds: [Int], _ body: (inout Workspace) -> [String]) {
        guard let projectRoot = projectRoot(forWorkspace: workspaceId),
            !provisionalProjects.contains(projectRoot),
            var list = workspacesByProject[projectRoot],
            let index = list.firstIndex(where: { $0.id == workspaceId })
        else { return }

        // Browser tabs closed with their pane tab, unless another pane tab still shows them.
        let closing = Set(surfaceIds)
        let browserTabs = list[index].surfaces.compactMap { entry -> String? in
            guard closing.contains(entry.surface.id), case .browser(let tabId?, _) = entry.surface.content
            else { return nil }
            return tabId
        }
        let killed = body(&list[index])
        for surfaceId in surfaceIds {
            dropReservation(projectRoot: projectRoot, workspaceId: workspaceId, surfaceId: surfaceId)
        }
        if list[index].isPointGuard && list[index].panes.isEmpty {
            list[index].resetToPointGuard()
        }
        if list[index].isGhost, !reservedWorkspaceIds(projectRoot: projectRoot).contains(workspaceId) {
            list.remove(at: index)
            if activeWorkspaceId == workspaceId { activeWorkspaceId = nil }
        } else {
            list[index].normalize()
        }

        workspacesByProject[projectRoot] = list
        scheduleSave(projectRoot: projectRoot)

        for agentId in killed {
            onCloseAgent?(projectRoot, agentId)
        }
        let stillShown = Set(
            list.flatMap { $0.surfaces }.compactMap { entry -> String? in
                if case .browser(let tabId?, _) = entry.surface.content { return tabId }
                return nil
            })
        for tabId in browserTabs where !stillShown.contains(tabId) {
            onCloseBrowserTab?(projectRoot, tabId)
        }
    }

    private func mutate(_ workspaceId: String, _ body: (inout Workspace) -> Void) {
        guard let projectRoot = projectRoot(forWorkspace: workspaceId),
            var list = workspacesByProject[projectRoot],
            let index = list.firstIndex(where: { $0.id == workspaceId })
        else { return }

        let before = list[index]
        body(&list[index])
        list[index].normalize()
        // Writing observed state invalidates every view that reads it, so skip no-ops
        // (e.g. focusing the pane that is already focused).
        guard list[index] != before else { return }
        workspacesByProject[projectRoot] = list
        scheduleSave(projectRoot: projectRoot)
    }

    // MARK: - Remote Commands

    /// Grid commands from `pu grid ...` address panes and tabs. They apply to the workspace
    /// they name, else to whichever workspace is on screen for that project. Tab positions
    /// arrive 1-based (as `pu grid show` prints them); tab IDs are surface IDs.
    func handleRemoteCommand(_ command: GridCommandPayload, from sourceProjectRoot: String) {
        guard let workspaceId = command.workspaceId ?? activeWorkspaceId,
            projectRoot(forWorkspace: workspaceId) == sourceProjectRoot,
            let current = workspace(id: workspaceId)
        else { return }

        func pane(_ leafId: Int?) -> Int? {
            let target = leafId ?? current.focusedLeafId
            return current.panes[target] == nil ? nil : target
        }
        func axis(_ value: String) -> PaneSplitNode.Axis { value == "h" ? .horizontal : .vertical }

        switch command.action {
        case .split(let leafId, let axisStr):
            guard let target = pane(leafId) else { return }
            split(workspaceId: workspaceId, leafId: target, axis: axis(axisStr))
        case .close(let leafId):
            guard let target = pane(leafId) else { return }
            closePane(workspaceId: workspaceId, leafId: target)
        case .focus(let leafId, let directionStr):
            if let leafId {
                setFocus(workspaceId: workspaceId, leafId: leafId)
            } else if let directionStr {
                let direction: FocusDirection =
                    switch directionStr {
                    case "up": .up
                    case "down": .down
                    case "left": .left
                    default: .right
                    }
                moveFocus(workspaceId: workspaceId, direction: direction)
            }
        case .setAgent(let leafId, let agentId):
            guard let target = pane(leafId), let surfaceId = current.panes[target]?.activeTab?.id else { return }
            setAgent(agentId, workspaceId: workspaceId, surfaceId: surfaceId)
        case .newTab(let leafId, let agentId):
            guard let target = pane(leafId),
                let surfaceId = newTab(workspaceId: workspaceId, leafId: target)
            else { return }
            if let agentId { setAgent(agentId, workspaceId: workspaceId, surfaceId: surfaceId) }
        case .selectTab(let leafId, let index, let direction):
            guard let target = pane(leafId) else { return }
            if let index {
                selectTab(workspaceId: workspaceId, leafId: target, index: index - 1)
            } else if let direction {
                cycleTab(workspaceId: workspaceId, leafId: target, by: direction == "prev" ? -1 : 1)
            }
        case .closeTab(let leafId, let tabId):
            if let tabId {
                closeTab(workspaceId: workspaceId, surfaceId: tabId)
            } else if let target = pane(leafId), let surfaceId = current.panes[target]?.activeTab?.id {
                closeTab(workspaceId: workspaceId, surfaceId: surfaceId)
            }
        case .moveTab(let tabId, let toLeaf, let index):
            moveTab(workspaceId: workspaceId, surfaceId: tabId, toLeaf: toLeaf, index: index.map { $0 - 1 })
        case .breakTab(let tabId, let axisStr):
            guard let surfaceId = tabId ?? current.focusedSurface?.id else { return }
            breakTab(workspaceId: workspaceId, surfaceId: surfaceId, axis: axis(axisStr))
        case .openBrowser(let leafId, let browserTab):
            // Already on screen: just bring it forward.
            if let shown = current.surfaces.first(where: {
                if case .browser(let tabId, _) = $0.surface.content { return tabId == browserTab }
                return false
            }) {
                selectTab(workspaceId: workspaceId, surfaceId: shown.surface.id)
                return
            }
            guard let target = pane(leafId) else { return }
            newTab(workspaceId: workspaceId, leafId: target, content: .browser(tabId: browserTab, url: nil))
        case .getLayout:
            break  // daemon answers this from the file directly
        }
    }

    // MARK: - Persistence

    /// Debounced write (1 second coalesce).
    private func scheduleSave(projectRoot: String) {
        if provisionalProjects.contains(projectRoot) {
            heldSaves.insert(projectRoot)
            return
        }
        saveWorkItems[projectRoot]?.cancel()
        let snapshot = workspacesByProject[projectRoot] ?? []
        let active = activeWorkspaceId(inProject: projectRoot)
        let remoteSave = remoteSavers[projectRoot]
        if remoteSave == nil, ProjectKey(id: projectRoot).isRemote { return }
        pendingSaves.insert(projectRoot)
        let item = DispatchWorkItem { [weak self] in
            MainActor.assumeIsolated { _ = self?.pendingSaves.remove(projectRoot) }
            if let remoteSave {
                remoteSave(snapshot, active)
            } else {
                MainActor.assumeIsolated {
                    self?.saveLocal(snapshot, projectRoot: projectRoot, activeWorkspaceId: active)
                }
            }
        }
        saveWorkItems[projectRoot] = item
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0, execute: item)
    }

    /// Whether a layout change of this project is waiting out the save debounce.
    func hasPendingSave(projectRoot: String) -> Bool { pendingSaves.contains(projectRoot) }

    /// Write a project's pending layout change now rather than after the debounce.
    func saveNow(projectRoot: String) {
        guard pendingSaves.contains(projectRoot), let item = saveWorkItems[projectRoot] else { return }
        saveWorkItems[projectRoot] = nil
        item.perform()
        item.cancel()
    }

    /// Flush pending writes — called on quit.
    func saveAll() {
        // A provisional project's layout was derived from the last session's files, not yet
        // confirmed by the daemon: writing it could persist a stale layout (review S2).
        for (projectRoot, workspaces) in workspacesByProject where !provisionalProjects.contains(projectRoot) {
            saveWorkItems[projectRoot]?.cancel()
            let active = activeWorkspaceId(inProject: projectRoot)
            let pending = pendingSaves.remove(projectRoot) != nil
            if let remoteSave = remoteSavers[projectRoot] {
                // Unchanged since the last write: rewriting could revert another Mac's edit.
                if pending { remoteSave(workspaces, active) }
            } else if !ProjectKey(id: projectRoot).isRemote {
                saveLocal(workspaces, projectRoot: projectRoot, activeWorkspaceId: active)
            }
        }
    }

    /// Write a local project's layout, unless another Mac changed the file since this app
    /// last read or wrote it — then adopt that layout instead of overwriting it.
    private func saveLocal(
        _ workspaces: [Workspace], projectRoot: String, activeWorkspaceId: String?, retryAfterConflict: Bool = true
    ) {
        guard let data = WorkspacePersistence.documentData(workspaces, activeWorkspaceId: activeWorkspaceId) else {
            return
        }
        let expected = localLayoutStamps[projectRoot] ?? WorkspacePersistence.localModifiedMs(projectRoot: projectRoot)
        switch WorkspacePersistence.saveLocal(data, projectRoot: projectRoot, expectedModifiedMs: expected) {
        case .written(let modified):
            localLayoutStamps[projectRoot] = modified
            layoutBases[projectRoot] = decoded(workspaces, projectId: projectRoot)
        case .conflict(let document, let modified):
            localLayoutStamps[projectRoot] = modified
            adoptExternalLayout(
                projectRoot, workspaces: WorkspacePersistence.workspaces(from: document, projectId: projectRoot))
            // Write the merge now rather than after the debounce: the caller may be a spawn
            // that needs its tab on disk, or quit.
            guard retryAfterConflict, pendingSaves.remove(projectRoot) != nil else { return }
            saveWorkItems[projectRoot]?.cancel()
            saveWorkItems[projectRoot] = nil
            saveLocal(
                workspacesByProject[projectRoot] ?? [], projectRoot: projectRoot,
                activeWorkspaceId: self.activeWorkspaceId(inProject: projectRoot), retryAfterConflict: false)
        case .skipped:
            break
        }
    }

    private func activeWorkspaceId(inProject projectRoot: String) -> String? {
        guard let id = activeWorkspaceId, workspacesByProject[projectRoot]?.contains(where: { $0.id == id }) == true
        else { return nil }
        return id
    }

    private static func fileTabKeys(in workspacesByProject: [String: [Workspace]]) -> Set<FileTabStore.Key> {
        var keys = Set<FileTabStore.Key>()
        for workspace in workspacesByProject.values.joined() {
            for (_, surface) in workspace.surfaces {
                if case .file = surface.content { keys.insert(.init(workspaceId: workspace.id, surfaceId: surface.id)) }
            }
        }
        return keys
    }

    func forgetProject(_ projectRoot: String) {
        if pendingSaves.contains(projectRoot), let pending = saveWorkItems[projectRoot], remoteSavers[projectRoot] != nil {
            // A remote layout change still waiting out the debounce is written now rather
            // than dropped; the caller flushes the saver before closing the forward.
            pending.perform()
        }
        saveWorkItems[projectRoot]?.cancel()
        saveWorkItems[projectRoot] = nil
        pendingSaves.remove(projectRoot)
        provisionalProjects.remove(projectRoot)
        heldSaves.remove(projectRoot)
        workspacesByProject[projectRoot] = nil
        reservationsByProject[projectRoot] = nil
        liveByProject[projectRoot] = nil
        layoutErrorsByProject[projectRoot] = nil
        loadedProjects.remove(projectRoot)
        remoteSavers[projectRoot] = nil
        localLayoutStamps[projectRoot] = nil
        layoutBases[projectRoot] = nil
        unconfirmedAgents[projectRoot] = nil
        pruneActiveSelection()
    }
}
