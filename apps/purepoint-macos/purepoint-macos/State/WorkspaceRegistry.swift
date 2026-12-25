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

/// A simulator in view, as far as an agent's request to show something needs to know it.
@MainActor protocol SimOnScreen: AnyObject {
    /// Its stream is over, and stays so until `tryAgain`.
    var hasEnded: Bool { get }
    /// The person drives it from this tab.
    var holdsControl: Bool { get }
    func tryAgain()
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

    /// The workspace whose grid is on screen. Workspace commands from an agent with no
    /// workspace of its own act on it.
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
    /// The sidebar name of a workspace, given (workspace, project id); answers to agents use it.
    @ObservationIgnored var workspaceName: ((Workspace, String) -> String)?
    /// An agent's display name, given (project id, agent id).
    @ObservationIgnored var agentName: ((String, String) -> String?)?
    /// The clock stamped on tabs workspace commands open; tests replace it.
    @ObservationIgnored var now: () -> Date = Date.init
    /// The simulators in view, by the tab showing each.
    @ObservationIgnored private var simulators: [SimTab: any SimOnScreen] = [:]
    /// Each workspace's on-screen size in points, reported by its pane grid view.
    @ObservationIgnored private var containerSizes: [String: CGSize] = [:]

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
    /// or wrote it (nil: there was none). A Mac reaching this one over the mesh writes the same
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

    // MARK: - Workspace IDs
    //
    // A saved layout's workspace IDs are unique only within its own checkout: two checkouts of a
    // project (on two machines, or two clones) can hold the same one, as when `.pu/workspaces.json`
    // was copied or committed. Everything here finds a workspace by its ID alone, so a second
    // checkout's workspace gets an ID of its own in the app. `workspacesByProject` and what is read
    // from it use the app's IDs; layout documents, daemons and `pu` commands use the saved ones.

    /// The ID `projectRoot`'s layout and daemon know workspace `id` by.
    func storedId(_ id: String, inProject projectRoot: String) -> String {
        let suffix = "@" + projectRoot
        return id.hasSuffix(suffix) ? String(id.dropLast(suffix.count)) : id
    }

    /// `placement`, a tab of `projectRoot`, as its daemon knows it.
    func storedPlacement(_ placement: SpawnPlacement, inProject projectRoot: String) -> SpawnPlacement {
        SpawnPlacement(workspace: storedId(placement.workspace, inProject: projectRoot), surface: placement.surface)
    }

    /// `list` with the IDs `projectRoot`'s layout knows its workspaces by.
    private func stored(_ list: [Workspace], inProject projectRoot: String) -> [Workspace] {
        list.map { $0.withId(storedId($0.id, inProject: projectRoot)) }
    }

    /// Saved workspaces of `projectRoot` with the app's IDs: no other project's has the same.
    private func distinct(_ saved: [Workspace], inProject projectRoot: String) -> [Workspace] {
        let own = Set((workspacesByProject[projectRoot] ?? []).map(\.id))
        let held = Set(workspacesByProject.lazy.filter { $0.key != projectRoot }.flatMap { $0.value.map(\.id) })
        return saved.map { workspace in
            let id = workspace.id + "@" + projectRoot
            return own.contains(id) || held.contains(workspace.id) ? workspace.withId(id) : workspace
        }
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
        workspacesByProject[projectRoot] = distinct(layout, inProject: projectRoot)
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
        workspacesByProject[projectId] = distinct(restored, inProject: projectId)
        layoutBases[projectId] = restored
        if let live = liveByProject[projectId] {
            publish(projectRoot: projectId, stored: workspaces(forProject: projectId), live: live)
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
            base: base, ours: decoded(stored(self.workspaces(forProject: projectId), inProject: projectId)),
            theirs: workspaces,
            oursBase: liveByProject[projectId].map {
                decoded(WorkspaceReconciler.reconcile(stored: base, live: withUnconfirmed($0, projectRoot: projectId)))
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
        workspacesByProject[projectId] = distinct(merged, inProject: projectId)
        pruneActiveSelection()
        if let live = liveByProject[projectId] {
            publish(projectRoot: projectId, stored: self.workspaces(forProject: projectId), live: live)
        }
        if decoded(stored(self.workspaces(forProject: projectId), inProject: projectId)) != workspaces {
            scheduleSave(projectRoot: projectId)
        }
    }

    /// A save of `workspaces` through the project's machine succeeded: it is now the base.
    func layoutWritten(_ projectId: String, workspaces: [Workspace]) {
        guard loadedProjects.contains(projectId) else { return }
        layoutBases[projectId] = decoded(workspaces)
    }

    /// `workspaces` as a document read back would give them, so they compare with one.
    private func decoded(_ workspaces: [Workspace]) -> [Workspace] {
        guard let data = WorkspacePersistence.documentData(workspaces, activeWorkspaceId: nil) else {
            return workspaces
        }
        return WorkspacePersistence.workspaces(from: data)
    }

    /// A remote layout read failed (anything but a missing file). Nothing is published or
    /// saved for the project until a retry succeeds and `registerRemoteProject` runs.
    func setRemoteLayoutError(_ projectId: String, _ message: String?) {
        guard !loadedProjects.contains(projectId) else { return }
        layoutErrorsByProject[projectId] = message.map { "Could not restore this project's layout: " + $0 }
    }

    /// Adopt a local project's layout document if something other than this app wrote it
    /// since this app last read or wrote it — a Mac that opened the project over the mesh. Cheap
    /// when nothing changed: one `stat`. Returns whether it adopted one.
    @discardableResult
    func adoptLocalLayoutIfChanged(projectRoot: String) -> Bool {
        guard !ProjectKey(id: projectRoot).isRemote, loadedProjects.contains(projectRoot),
            let known = localLayoutStamps[projectRoot],
            WorkspacePersistence.localModifiedMs(projectRoot: projectRoot) != known,
            let read = try? LocalProjectHost.shared.read(
                path: WorkspacePersistence.filePath(projectRoot: projectRoot),
                maxBytes: WorkspacePersistence.maxRemoteLayoutBytes),
            !read.truncated, !WorkspacePersistence.isNewerThanSupported(data: read.data)
        else { return false }
        localLayoutStamps[projectRoot] = read.modifiedMs
        adoptExternalLayout(
            projectRoot, workspaces: WorkspacePersistence.workspaces(from: read.data))
        return true
    }

    /// Names of file tabs in this project's workspaces holding unsaved edits.
    func unsavedFileNames(inProject projectRoot: String) -> [String] {
        (workspacesByProject[projectRoot] ?? []).flatMap(unsavedFileNames(in:))
    }

    private func unsavedFileNames(in workspace: Workspace) -> [String] {
        workspace.surfaces.compactMap { _, surface -> String? in
            guard case .file = surface.content,
                let session = fileTabs.existingSession(workspaceId: workspace.id, surfaceId: surface.id),
                session.hasUnsavedChanges
            else { return nil }
            return session.editor.currentFile?.name ?? "a file"
        }
    }

    private func loadProjectIfNeeded(_ projectRoot: String) throws -> Bool {
        guard !loadedProjects.contains(projectRoot) else { return false }
        guard !ProjectKey(id: projectRoot).isRemote else { throw RemoteLayoutPending() }
        do {
            // Stamped before the read: a write landing in between then shows as a change.
            let stamp = WorkspacePersistence.localModifiedMs(projectRoot: projectRoot)
            let restored = try loadWorkspaces(projectRoot)
            workspacesByProject[projectRoot] = distinct(restored, inProject: projectRoot)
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
    /// With `machineId`, only one of that machine's.
    func workspaceId(forAgent agentId: String, onMachine machineId: UUID? = nil) -> String? {
        for (projectId, list) in workspacesByProject {
            if let machineId, ProjectKey(id: projectId).machineId != machineId { continue }
            if let match = list.first(where: { $0.contains(agentId: agentId) }) { return match.id }
        }
        return nil
    }

    var activeWorkspace: Workspace? {
        activeWorkspaceId.flatMap { workspace(id: $0) }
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
    ///
    /// `worktreesConfirmed` says the owning machine reported `worktrees` just now
    /// (`ProjectState.reportsLiveInventory`). Only then does a worktree missing from them count as
    /// removed, and what was left open in it leave the saved layout for good. A snapshot, or any
    /// other pass over the layout, drops nothing.
    func reconcile(
        projectRoot: String, rootAgents: [AgentModel], worktrees: [WorktreeModel], pending: [LiveAgent] = [],
        worktreesConfirmed: Bool = false
    ) {
        var live = WorkspaceReconciler.liveAgents(rootAgents: rootAgents, worktrees: worktrees)
        let listed = Set(live.map(\.id))
        live += pending.filter { !listed.contains($0.id) }.map { agent in
            var agent = agent
            agent.placement = agent.placement.map { storedPlacement($0, inProject: projectRoot) }
            return agent
        }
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
        // A Mac working on this project over the mesh may have just written the tab this new agent
        // was spawned for; take its layout first so the agent lands there.
        let adopted = adoptLocalLayoutIfChanged(projectRoot: projectRoot)
        // This manifest is current: an agent a document names that it lacks has exited.
        unconfirmedAgents[projectRoot] = nil
        // A layout another Mac just wrote may name a worktree newer than this manifest.
        publish(
            projectRoot: projectRoot, stored: workspacesByProject[projectRoot] ?? [], live: live,
            worktrees: worktreesConfirmed && !adopted ? Set(worktrees.map(\.id)) : nil)
    }

    /// `live` plus the agents an adopted document placed before the manifest listed them.
    private func withUnconfirmed(_ live: [LiveAgent], projectRoot: String) -> [LiveAgent] {
        let known = Set(live.map(\.id))
        return live + (unconfirmedAgents[projectRoot] ?? []).filter { !known.contains($0.id) }
    }

    /// Reconcile `stored` against `live` and publish the result if it changed. `worktrees` are
    /// the project's, when its machine has just reported them.
    private func publish(
        projectRoot: String, stored: [Workspace], live: [LiveAgent], worktrees: Set<String>? = nil
    ) {
        let live = withUnconfirmed(live, projectRoot: projectRoot)
        let kept = reservedWorkspaceIds(projectRoot: projectRoot).union(unsavedWorkspaceIds(stored))
        // On the saved IDs: the reconciler picks an adopted agent's workspace ID among those, and
        // the daemon records placements with them.
        let reconciled = distinct(
            WorkspaceReconciler.reconcile(
                stored: self.stored(stored, inProject: projectRoot),
                live: deferringReservedAgents(projectRoot: projectRoot, stored: stored, live: live),
                reserved: Set(kept.map { storedId($0, inProject: projectRoot) }),
                worktrees: worktrees),
            inProject: projectRoot)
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
        let reservedTabs = Set(reservations.map {
            storedPlacement(SpawnPlacement(workspace: $0.workspaceId, surface: $0.surfaceId), inProject: projectRoot)
        })
        let placed = Set(stored.flatMap(\.agentIds))
        return live.filter {
            placed.contains($0.id) || $0.placement.map(reservedTabs.contains) == true
                || !reservedContainers.contains($0.container)
        }
    }

    private func reservedWorkspaceIds(projectRoot: String) -> Set<String> {
        Set((reservationsByProject[projectRoot] ?? []).map(\.workspaceId))
    }

    /// Workspaces with a file tab holding unsaved edits, which must not go with their worktree.
    private func unsavedWorkspaceIds(_ workspaces: [Workspace]) -> Set<String> {
        Set(workspaces.filter { !unsavedFileNames(in: $0).isEmpty }.map(\.id))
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
        guard let target = workspace(id: workspaceId), target.focusedAgentId == nil,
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

    /// Close a tab whose agent opened on another computer instead (MESH-ISSUE.115), unless it was
    /// filled since or is the only tab in its pane.
    func closeLeftoverTab(workspaceId: String, surfaceId: Int) {
        guard let workspace = workspace(id: workspaceId), let leafId = workspace.leafId(ofSurface: surfaceId),
            workspace.surface(id: surfaceId)?.content == .empty,
            !isReserved(workspaceId: workspaceId, surfaceId: surfaceId),
            let pane = workspace.panes[leafId], pane.tabs.count > 1
        else { return }
        closeTab(workspaceId: workspaceId, surfaceId: surfaceId)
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

    /// Show a browser tab in a tab: one of the project's existing tabs, or (with no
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

    /// Show a simulator in a tab, or (with no `simId`) the machine's simulators to choose from.
    func openSimulator(workspaceId: String, surfaceId: Int, simId: String? = nil, name: String? = nil) {
        mutate(workspaceId) { $0.setContent(.simulator(simId: simId, name: name), forSurface: surfaceId) }
    }

    /// Record which simulator a pane shows, so it comes back after a relaunch. Leaves the tab
    /// alone if it shows something else by now.
    func updateSimulator(workspaceId: String, surfaceId: Int, simId: String, name: String) {
        guard case .simulator = workspace(id: workspaceId)?.surface(id: surfaceId)?.content else { return }
        openSimulator(workspaceId: workspaceId, surfaceId: surfaceId, simId: simId, name: name)
    }

    func simulatorAppeared(_ shown: any SimOnScreen, workspaceId: String, surfaceId: Int) {
        simulators[SimTab(workspaceId: workspaceId, surfaceId: surfaceId)] = shown
    }

    /// A tab moved to another pane appears there before it disappears here.
    func simulatorDisappeared(_ shown: any SimOnScreen, workspaceId: String, surfaceId: Int) {
        let tab = SimTab(workspaceId: workspaceId, surfaceId: surfaceId)
        if simulators[tab] === shown { simulators[tab] = nil }
    }

    private struct SimTab: Hashable {
        var workspaceId: String
        var surfaceId: Int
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

    // MARK: - Workspace Commands

    /// Answer a workspace command from an agent (`pu workspace`, `pu pane`, `pu tab`,
    /// `pu browser show`). It acts on the workspace it names, else the caller's, else the one on
    /// screen. Pane ids are leaf ids and tab ids are surface ids of that workspace. Only
    /// `focus_pane` moves the person's keyboard focus; nothing here changes which workspace
    /// is on screen. Commands name a workspace by its saved ID, and the answer gives saved IDs.
    func answer(_ event: WorkspaceEvent, projectId: String) -> WorkspaceAnswer {
        let list = workspaces(forProject: projectId)
        let workspaceId: String
        if let named = event.workspace {
            guard let match = list.first(where: { storedId($0.id, inProject: projectId) == named }) else {
                return WorkspaceAnswer(outcome: .notFound, message: "No workspace \(named).")
            }
            workspaceId = match.id
        } else if let caller = event.caller, let own = list.first(where: { $0.contains(agentId: caller) }) {
            workspaceId = own.id
        } else if let active = activeWorkspaceId, list.contains(where: { $0.id == active }) {
            workspaceId = active
        } else {
            return WorkspaceAnswer(
                outcome: .notFound,
                message: "No workspace of this project is on screen; name one with its id.")
        }
        let (outcome, message) = apply(event.command, workspaceId: workspaceId, caller: event.caller)
        var all = false
        if case .snapshot(let everything) = event.command { all = everything }
        return WorkspaceAnswer(
            outcome: outcome, message: message,
            snapshot: workspace(id: workspaceId).map { snapshot($0, projectId: projectId) },
            others: all
                ? workspaces(forProject: projectId).filter { $0.id != workspaceId }.map { summary($0, projectId: projectId) }
                : [])
    }

    /// The workspace container's size in points, from the pane grid view; the split guard
    /// needs it. Not observed: nothing redraws when it changes.
    func setContainerSize(_ size: CGSize, workspaceId: String) {
        containerSizes[workspaceId] = size
    }

    private func name(of workspace: Workspace, projectId: String) -> String {
        workspaceName?(workspace, projectId) ?? workspace.primaryAgentId ?? workspace.id
    }

    private func snapshot(_ workspace: Workspace, projectId: String) -> WorkspaceLayoutSnapshot {
        let onScreen = activeWorkspaceId == workspace.id
        var personIn: String?
        if !onScreen, let active = activeWorkspace, let activeProject = projectRoot(forWorkspace: active.id) {
            personIn = name(of: active, projectId: activeProject)
        }
        return WorkspaceCommandSupport.snapshot(
            workspace.withId(storedId(workspace.id, inProject: projectId)),
            name: name(of: workspace, projectId: projectId), onScreen: onScreen, personIn: personIn,
            agentName: { [agentName] in agentName?(projectId, $0) })
    }

    private func summary(_ workspace: Workspace, projectId: String) -> WorkspaceSummary {
        WorkspaceSummary(
            id: storedId(workspace.id, inProject: projectId), name: name(of: workspace, projectId: projectId),
            onScreen: activeWorkspaceId == workspace.id, panes: workspace.paneCount, tabs: workspace.tabCount)
    }

    private func apply(
        _ command: WorkspaceCommand, workspaceId: String, caller: String?
    ) -> (WorkspaceOutcome, String) {
        guard let current = workspace(id: workspaceId), let projectId = projectRoot(forWorkspace: workspaceId) else {
            return (.notFound, "No workspace \(workspaceId).")
        }
        let currentName = name(of: current, projectId: projectId)
        func noPane(_ id: Int) -> (WorkspaceOutcome, String) { (.notFound, "No pane p\(id) in \(currentName).") }
        func noTab(_ id: Int) -> (WorkspaceOutcome, String) { (.notFound, "No tab t\(id) in \(currentName).") }
        /// The pane holding the caller's chat, else the focused pane.
        let callerLeaf = caller.flatMap { current.location(ofAgent: $0)?.leafId } ?? current.focusedLeafId
        let size = containerSizes[workspaceId]
        let openedAt = Int64((now().timeIntervalSince1970 * 1000).rounded())
        func agentTitle(_ agentId: String) -> String { agentName?(projectId, agentId) ?? agentId }

        switch command {
        case .snapshot:
            return (.unchanged, "")

        case .splitPane(let pane, let side):
            let target = pane ?? callerLeaf
            guard current.panes[target] != nil else { return noPane(target) }
            if let refusal = WorkspaceCommandSupport.splitRefusal(
                current, leafId: target, side: side, containerSize: size)
            {
                return (.refused, refusal)
            }
            guard let newLeaf = splitKeepingFocus(
                workspaceId: workspaceId, leafId: target, side: side, content: .empty, openedBy: caller, at: openedAt)
            else { return (.refused, WorkspaceCommandSupport.noRoom(target)) }
            return (.applied, "Split p\(target); new empty pane p\(newLeaf) is \(side.phrase).")

        case .closePane(let pane):
            guard let target = current.panes[pane] else { return noPane(pane) }
            if current.paneCount == 1 { return (.refused, "p\(pane) is the only pane; close its tabs instead.") }
            if let agentTab = target.tabs.first(where: { $0.content.agentId != nil }),
                let agentId = agentTab.content.agentId
            {
                return (
                    .refused,
                    "p\(pane) holds \(agentTitle(agentId)) (t\(agentTab.id)); closing it would stop that agent. "
                        + "Move that tab to another pane first."
                )
            }
            closePane(workspaceId: workspaceId, leafId: pane)
            return (.applied, "Closed p\(pane) and its \(WorkspaceCommandSupport.tabs(target.tabs.count)).")

        case .focusPane(let pane, let direction):
            let target: Int
            if let pane {
                guard current.panes[pane] != nil else { return noPane(pane) }
                target = pane
            } else if let direction {
                let (axis, forward) = direction.axisAndDirection
                guard let adjacent = current.root.findAdjacentLeaf(
                    from: current.focusedLeafId, axis: axis, forward: forward)
                else { return (.notFound, "No pane \(direction.rawValue) of p\(current.focusedLeafId).") }
                target = adjacent
            } else {
                target = callerLeaf
            }
            if current.focusedLeafId == target { return (.unchanged, "p\(target) already has focus.") }
            setFocus(workspaceId: workspaceId, leafId: target)
            return (.applied, "Focused p\(target).")

        case .openTab(let pane, let newPane, let agentId):
            let target = pane ?? callerLeaf
            guard current.panes[target] != nil else { return noPane(target) }
            if let agentId, !(liveByProject[projectId] ?? []).contains(where: { $0.id == agentId }) {
                return (.notFound, "No agent \(agentId).")
            }
            let title = agentId.map(agentTitle) ?? "an empty tab"
            var leafId = target
            var surfaceId = 0
            if let side = newPane {
                if let refusal = WorkspaceCommandSupport.splitRefusal(
                    current, leafId: target, side: side, containerSize: size)
                {
                    return (.refused, refusal)
                }
                guard let newLeaf = splitKeepingFocus(
                    workspaceId: workspaceId, leafId: target, side: side, content: .empty, openedBy: caller,
                    at: openedAt),
                    let surface = workspace(id: workspaceId)?.panes[newLeaf]?.tabs.first
                else { return (.refused, WorkspaceCommandSupport.noRoom(target)) }
                leafId = newLeaf
                surfaceId = surface.id
            } else {
                guard let surface = newTabKeepingFocus(
                    workspaceId: workspaceId, leafId: target, content: .empty, select: true, openedBy: caller,
                    at: openedAt)
                else { return noPane(target) }
                surfaceId = surface
            }
            if let agentId { setAgent(agentId, workspaceId: workspaceId, surfaceId: surfaceId) }
            if let side = newPane {
                return (.applied, "Opened \(title) as t\(surfaceId) in a new pane p\(leafId) \(side.phrase).")
            }
            return (.applied, "Opened \(title) as t\(surfaceId) in p\(leafId).")

        case .selectTab(let tab):
            guard let leafId = current.leafId(ofSurface: tab) else { return noTab(tab) }
            if current.panes[leafId]?.activeTabId == tab { return (.unchanged, "t\(tab) is already shown in p\(leafId).") }
            mutate(workspaceId) { $0.panes[leafId]?.activeTabId = tab }
            return (.applied, "Showing t\(tab) in p\(leafId).")

        case .moveTab(let tab, let toPane, let index, let newPane):
            guard let sourceLeaf = current.leafId(ofSurface: tab) else { return noTab(tab) }
            if let side = newPane {
                if current.panes[sourceLeaf]?.tabs.count == 1 {
                    return (.unchanged, "t\(tab) is the only tab in p\(sourceLeaf); it already has a pane of its own.")
                }
                if let refusal = WorkspaceCommandSupport.splitRefusal(
                    current, leafId: sourceLeaf, side: side, containerSize: size)
                {
                    return (.refused, refusal)
                }
                var broken: Int?
                keepingFocus(workspaceId) { broken = $0.breakTab(tab, axis: side.axis) }
                guard let newLeaf = broken else { return (.refused, WorkspaceCommandSupport.noRoom(sourceLeaf)) }
                return (.applied, "Moved t\(tab) to a new pane p\(newLeaf) \(side.phrase).")
            }
            guard let toPane else { return (.refused, "Name a pane to move t\(tab) to, or a new pane.") }
            guard current.panes[toPane] != nil else { return noPane(toPane) }
            keepingFocus(workspaceId) { $0.moveTab(tab, toLeaf: toPane, index: index.map { $0 - 1 }) }
            return (.applied, "Moved t\(tab) to p\(toPane).")

        case .closeTab(let tab):
            guard let surface = current.surface(id: tab) else { return noTab(tab) }
            if let agentId = surface.content.agentId {
                return (.refused, "t\(tab) shows \(agentTitle(agentId)); closing it would stop that agent.")
            }
            closeTab(workspaceId: workspaceId, surfaceId: tab)
            return (.applied, "Closed t\(tab).")

        case .showPage(let browserTab):
            return showBeside(
                .browser(tabId: browserTab, url: nil), called: "the page",
                isShowing: { if case .browser(let tabId?, _) = $0 { tabId == browserTab } else { false } },
                in: current, named: currentName, caller: caller, callerLeaf: callerLeaf,
                containerSize: size, openedAt: openedAt)

        case .showSim(let simId):
            return showBeside(
                .simulator(simId: simId, name: nil), called: "the simulator",
                isShowing: { if case .simulator(let shown?, _) = $0 { shown == simId } else { false } },
                in: current, named: currentName, caller: caller, callerLeaf: callerLeaf,
                containerSize: size, openedAt: openedAt)
        }
    }

    /// Put a page or a simulator on screen: already shown → bring it forward; a pane with the
    /// caller's pages or simulators → a tab there; room → a new pane right of the caller's chat; no room → a
    /// tab beside the chat that does not cover it. Never moves the person's focus, and never
    /// covers a simulator the person is driving: a hidden one would lose their control.
    private func showBeside(
        _ content: SurfaceContent, called thing: String, isShowing: (SurfaceContent) -> Bool, in current: Workspace, named workspaceName: String, caller: String?, callerLeaf: Int,
        containerSize: CGSize?, openedAt: Int64
    ) -> (WorkspaceOutcome, String) {
        let workspaceId = current.id
        func simulator(_ surfaceId: Int?) -> (any SimOnScreen)? {
            surfaceId.flatMap { simulators[SimTab(workspaceId: workspaceId, surfaceId: $0)] }
        }
        func isDriven(_ leafId: Int) -> Bool { simulator(current.panes[leafId]?.activeTabId)?.holdsControl ?? false }
        let behind = "behind the simulator the person is driving. Ask them to look at it."
        func isPage(_ surface: Surface) -> Bool {
            switch surface.content {
            case .browser, .simulator: true
            case .empty, .agent, .file: false
            }
        }
        // 1. Already shown.
        if let shown = current.surfaces.first(where: { isShowing($0.surface.content) }) {
            if current.panes[shown.leafId]?.activeTabId == shown.surface.id {
                if let ended = simulator(shown.surface.id), ended.hasEnded {
                    ended.tryAgain()
                    return (.applied, "Already open as t\(shown.surface.id) in p\(shown.leafId); connected to it again.")
                }
                return (.unchanged, "Already open as t\(shown.surface.id) in p\(shown.leafId).")
            }
            if isDriven(shown.leafId) {
                return (.unchanged, "Already open as t\(shown.surface.id) in p\(shown.leafId), \(behind)")
            }
            mutate(workspaceId) { $0.panes[shown.leafId]?.activeTabId = shown.surface.id }
            return (.applied, "Already open as t\(shown.surface.id) in p\(shown.leafId); brought it forward.")
        }
        let callerChatLeaf = caller.flatMap { current.location(ofAgent: $0)?.leafId }
        // 2. A pane already showing the caller's pages (never the pane holding its chat).
        if let pagesLeaf = WorkspaceCommandSupport.readingOrder(of: current.root).first(where: { leafId in
            leafId != callerChatLeaf
                && (current.panes[leafId]?.tabs ?? []).contains(where: { isPage($0) && (caller == nil || $0.openedBy == caller) })
        }),
            let tab = newTabKeepingFocus(
                workspaceId: workspaceId, leafId: pagesLeaf, content: content, select: !isDriven(pagesLeaf),
                openedBy: caller, at: openedAt)
        {
            if isDriven(pagesLeaf) { return (.applied, "Opened \(thing) as t\(tab) in p\(pagesLeaf), \(behind)") }
            return (.applied, "Opened \(thing) as t\(tab) in p\(pagesLeaf), beside your other pages.")
        }
        // 3. Room for a pane to the right of the caller's chat.
        if WorkspaceCommandSupport.splitRefusal(
            current, leafId: callerLeaf, side: .right, containerSize: containerSize) == nil,
            let newLeaf = splitKeepingFocus(
                workspaceId: workspaceId, leafId: callerLeaf, side: .right, content: content, openedBy: caller,
                at: openedAt),
            let tab = workspace(id: workspaceId)?.panes[newLeaf]?.tabs.first?.id
        {
            let anchor = callerChatLeaf == callerLeaf ? "your chat" : "p\(callerLeaf)"
            return (.applied, "Opened \(thing) as t\(tab) in a new pane p\(newLeaf) to the right of \(anchor).")
        }
        // 4. No room: a tab beside the chat, left behind it so the chat stays visible.
        let besideChat = callerChatLeaf == callerLeaf
        let covers = !besideChat && isDriven(callerLeaf)
        guard let tab = newTabKeepingFocus(
            workspaceId: workspaceId, leafId: callerLeaf, content: content, select: !besideChat && !covers, openedBy: caller,
            at: openedAt)
        else { return (.notFound, "No pane p\(callerLeaf) in \(workspaceName).") }
        if besideChat {
            return (
                .applied,
                "Opened \(thing) as t\(tab) in p\(callerLeaf), beside your chat; there is no room for another pane. "
                    + "Ask the person to look at it, or select it with `pu tab select t\(tab)`."
            )
        }
        if covers { return (.applied, "Opened \(thing) as t\(tab) in p\(callerLeaf), \(behind)") }
        return (.applied, "Opened \(thing) as t\(tab) in p\(callerLeaf).")
    }

    /// Edit a workspace without moving the person's keyboard focus.
    private func keepingFocus(_ workspaceId: String, _ body: (inout Workspace) -> Void) {
        mutate(workspaceId) { workspace in
            let focused = workspace.focusedLeafId
            body(&workspace)
            if workspace.panes[focused] != nil { workspace.focusedLeafId = focused }
        }
    }

    /// Split for an agent: the new pane holds one tab showing `content`, opened by `openedBy`.
    private func splitKeepingFocus(
        workspaceId: String, leafId: Int, side: PaneSide, content: SurfaceContent, openedBy: String?, at openedAt: Int64
    ) -> Int? {
        var newLeaf: Int?
        keepingFocus(workspaceId) { workspace in
            guard let leaf = workspace.split(leafId: leafId, axis: side.axis, content: content),
                let surfaceId = workspace.panes[leaf]?.tabs.first?.id
            else { return }
            workspace.markOpened(surfaceId, by: openedBy, at: openedAt)
            newLeaf = leaf
        }
        return newLeaf
    }

    /// A tab for an agent, after the pane's shown tab. `select: false` leaves the shown tab
    /// as it was. Returns the new tab's id.
    private func newTabKeepingFocus(
        workspaceId: String, leafId: Int, content: SurfaceContent, select: Bool, openedBy: String?,
        at openedAt: Int64
    ) -> Int? {
        var surfaceId: Int?
        keepingFocus(workspaceId) { workspace in
            let shown = workspace.panes[leafId]?.activeTabId
            guard let id = workspace.newTab(leafId: leafId, content: content) else { return }
            workspace.markOpened(id, by: openedBy, at: openedAt)
            if !select, let shown { workspace.panes[leafId]?.activeTabId = shown }
            surfaceId = id
        }
        return surfaceId
    }

    // MARK: - Persistence

    /// Debounced write (1 second coalesce).
    private func scheduleSave(projectRoot: String) {
        if provisionalProjects.contains(projectRoot) {
            heldSaves.insert(projectRoot)
            return
        }
        saveWorkItems[projectRoot]?.cancel()
        let snapshot = stored(workspacesByProject[projectRoot] ?? [], inProject: projectRoot)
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
            let workspaces = stored(workspaces, inProject: projectRoot)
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
            layoutBases[projectRoot] = decoded(workspaces)
        case .conflict(let document, let modified):
            localLayoutStamps[projectRoot] = modified
            adoptExternalLayout(
                projectRoot, workspaces: WorkspacePersistence.workspaces(from: document))
            // Write the merge now rather than after the debounce: the caller may be a spawn
            // that needs its tab on disk, or quit.
            guard retryAfterConflict, pendingSaves.remove(projectRoot) != nil else { return }
            saveWorkItems[projectRoot]?.cancel()
            saveWorkItems[projectRoot] = nil
            saveLocal(
                stored(workspacesByProject[projectRoot] ?? [], inProject: projectRoot), projectRoot: projectRoot,
                activeWorkspaceId: self.activeWorkspaceId(inProject: projectRoot), retryAfterConflict: false)
        case .skipped:
            break
        }
    }

    /// The saved ID of the workspace on screen, when it is `projectRoot`'s.
    private func activeWorkspaceId(inProject projectRoot: String) -> String? {
        guard let id = activeWorkspaceId, workspacesByProject[projectRoot]?.contains(where: { $0.id == id }) == true
        else { return nil }
        return storedId(id, inProject: projectRoot)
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
