import Foundation
import Network
import Observation
import os

/// Per-project state: agents, worktrees, manifest watching, and daemon interaction.
/// AppState holds an array of these — one per open project.
@Observable
@MainActor
final class ProjectState: Identifiable {
    /// The root on the machine that owns the project — what daemon requests and file paths use.
    let projectRoot: String
    /// Identity: `(machine, root)`. Its string form keys the registry, sidebar and selection.
    nonisolated let key: ProjectKey
    nonisolated var id: String { key.id }
    nonisolated var projectId: String { key.id }
    var isRemote: Bool { key.isRemote }
    var homeInfo: MachineHomeInfo?
    var isMachineHome: Bool { homeInfo != nil }
    /// A computer's root workspace is named for its computer; a project for its folder.
    var projectName: String {
        guard isMachineHome else { return ProjectKey.name(ofRoot: projectRoot) }
        return appState?.machine(for: self)?.machine.name ?? appState?.localMachineName ?? "This machine"
    }
    /// This checkout's git identity, once its daemon reports it (MESH-PROJ.1). Nil until then,
    /// and always from a daemon older than the identity fields.
    var identity: ProjectIdentity?
    /// The project this checkout belongs to: its project ID, or its own key when its daemon
    /// reports none (RF-6). `projectId` above stays the checkout's address.
    var groupKey: String { ProjectGrouping.groupKey(identity: identity, key: key) }

    /// Takes a fresh identity report, writing only a change so observers are not woken for
    /// nothing. A changed `origin` moves the checkout to its new project on the next build,
    /// and its checkout-level state (keyed by `projectId`) goes with it (D-H17).
    /// A report that names no project ID (a transient git error, or an entry without identity
    /// fields) keeps the last-known identity with the report's reason (`ProjectIdentity.merged`),
    /// so a checkout never drops out of its project for one bad read; only a different ID moves it.
    /// A change of project ID carries the project row's UI state to the new ID
    /// (`AppState.migrateProjectGroup`), whichever report brought it: the push, the
    /// inventory, a snapshot or a publish result.
    func applyIdentity(_ next: ProjectIdentity?) {
        let reported = ProjectIdentity.merged(next, keeping: identity)
        guard identity != reported else { return }
        let old = groupKey
        identity = reported
        let new = groupKey
        if old != new { appState?.migrateProjectGroup(from: old, to: new) }
    }

    /// The daemon this project belongs to; remote projects reach theirs over the mesh.
    @ObservationIgnored let endpoint: DaemonEndpoint
    @ObservationIgnored let client: DaemonClient
    /// Where the project's files live and its git runs.
    @ObservationIgnored let host: any ProjectHost
    @ObservationIgnored let git: GitService
    /// Remote projects write their layout through the host; quit and disconnect flush it.
    @ObservationIgnored let remoteLayoutSaver: RemoteLayoutSaver?
    /// A remote project kept in the sidebar while its machine is unreachable, because it has
    /// file tabs with unsaved edits. Nothing is watched until the daemon is back.
    var isUnavailable = false
    /// Leaves suspended agents paused on the next open: a project another device or the CLI
    /// added was not suspended by this app's quit, so its benched agents stay benched.
    @ObservationIgnored var keepsSuspendedAgentsOnNextOpen = false
    @ObservationIgnored var registrationRequest: DaemonRequest?
    @ObservationIgnored var isRegistering = false

    var rootAgents: [AgentModel] = [] { didSet { agentIndex.update(rootAgents: rootAgents, worktrees: worktrees) } }
    var worktrees: [WorktreeModel] = [] { didSet { agentIndex.update(rootAgents: rootAgents, worktrees: worktrees) } }
    /// This project's agents by id, each observable on its own (PERF-NAV-1).
    @ObservationIgnored let agentIndex = AgentIndex()

    /// Whether a snapshot of this project's manifest has been applied at least once.
    /// `worktrees` is empty both before that and for a project that genuinely has none, so a
    /// caller that has to tell the two apart — the sidebar replaying which rows are closed —
    /// reads this instead.
    private(set) var hasLoadedWorktrees = false
    private(set) var worktreeMigrationMessage: String?

    /// Shown from what the last session left on disk (its manifest and layout) because the
    /// daemon has not reported this project yet (PERF-LAUNCH-1). Agent status may be stale,
    /// so anything that needs the live daemon (attaching a terminal, killing, removing) waits
    /// until the daemon's first status replaces it.
    private(set) var isProvisional = false
    /// Why the daemon has not confirmed this provisional project: it could not be started, or
    /// it did not report the project within `provisionalBudget`. Shown on the project's rows
    /// and panes as not connected; the daemon's first report still confirms the project.
    private(set) var daemonWaitFailure: String?
    @ObservationIgnored private var provisionalTimeout: Task<Void, Never>?

    /// A daemon start this open may rely on instead of confirming the daemon again: the app's
    /// launch confirms the local daemon once for every project it opens (PERF-LAUNCH-1).
    /// Used by the next `startWatching` only; a reopen after the daemon was lost checks again.
    @ObservationIgnored var confirmedDaemon: Task<Void, Error>?

    #if os(macOS)
    /// How long a provisional project waits for the daemon before it shows as not connected:
    /// the daemon's startup budget, then the wait for the project's first status.
    nonisolated static var provisionalBudget: Duration { DaemonStartupPolicy.startupBudget + firstStatusFallback }

    /// Show the last session's worktrees, agents and layout until the daemon reports its own.
    func showProvisional(
        _ snapshot: WorkspaceSnapshot?, layout: LaunchSnapshot.Layout?, waitingAtMost budget: Duration = provisionalBudget
    ) {
        isProvisional = true
        daemonWaitFailure = nil
        provisionalTimeout?.cancel()
        provisionalTimeout = Task { [weak self] in
            do { try await Task.sleep(for: budget) } catch { return }
            self?.noteDaemonWaitFailed("The daemon did not report this project within \(budget.components.seconds) seconds.")
        }
        registry?.showProvisionally(projectRoot: projectId, layout: layout?.workspaces, modifiedMs: layout?.modifiedMs)
        guard let snapshot else { return }
        apply(rootAgents: snapshot.rootAgents, worktrees: snapshot.worktrees)
    }

    /// While the project is provisional, show it as not connected for `reason`. Keeps the
    /// first reason: a later retry failing says the same thing less precisely.
    private func noteDaemonWaitFailed(_ reason: String) {
        guard isProvisional, daemonWaitFailure == nil else { return }
        daemonWaitFailure = reason
    }
    #endif

    /// Marks the snapshot as applied. Production sets it where the snapshot is read; tests
    /// use this to stand in for the daemon, which unit tests cannot run.
    func markWorktreesLoadedForTesting() {
        hasLoadedWorktrees = true
    }

    /// Whether a status applied now is its machine's own live inventory, so a worktree missing
    /// from it is known to be gone. Always for this Mac's daemon; `MachineState` answers for a
    /// remote project, and until it does nothing is known gone.
    @ObservationIgnored lazy var reportsLiveInventory: () -> Bool = { [isRemote] in !isRemote }

    @ObservationIgnored weak var registry: WorkspaceRegistry?
    @ObservationIgnored weak var appState: AppState?

    @ObservationIgnored private let service: any WorkspaceService
    #if os(macOS)
    @ObservationIgnored private var manifestWatcher: ManifestWatcher?
    /// Watches this project's `.pu/workspaces.json`, which a Mac working on it over the mesh writes too.
    @ObservationIgnored private var layoutWatcher: ManifestWatcher?
    #endif
    @ObservationIgnored private var workspaceSubscription: DaemonWorkspaceSubscription?
    @ObservationIgnored private var statusSubscription: DaemonStatusSubscription?
    @ObservationIgnored private var statusSubscriptionTask: Task<Void, Never>?
    /// Whether the status stream has delivered an event and is still open. While it is, every
    /// state change already arrives on it, so a manifest write needs no status load of its own.
    @ObservationIgnored private(set) var isStatusStreamLive = false
    /// When the status stream last delivered an event.
    @ObservationIgnored private var lastStatusEventAt: ContinuousClock.Instant?
    /// The pending check for a manifest write the status stream may never report.
    @ObservationIgnored private var externalWriteCheck: Task<Void, Never>?
    /// How long a manifest write may go without a status event before it is taken to be another
    /// process's (the daemon pushes every write it makes) and the project loads status itself.
    static let externalWriteGrace: Duration = .milliseconds(250)
    /// The one status load in flight, nil when none is.
    @ObservationIgnored private var refreshTask: Task<Void, Never>?
    /// A refresh was asked for while `refreshTask` ran; one more load follows it.
    @ObservationIgnored private var refreshPending = false
    @ObservationIgnored private var openTask: Task<Void, Never>?
    @ObservationIgnored private var workspaceSubscriptionTask: Task<Void, Never>?
    @ObservationIgnored private var remoteLayoutTask: Task<Void, Never>?
    /// The delayed resubscribe after a remote daemon was lost.
    @ObservationIgnored private var resubscribeTask: Task<Void, Never>?

    /// Spawns and kills the daemon has not reported yet. `rootAgents`, `worktrees` and the
    /// layout show the last snapshot with these applied (`publish`). A killed agent stays
    /// hidden until the snapshot drops it, so a refresh landing in between cannot re-adopt it
    /// into a new row; a spawn shows as a placeholder row until the snapshot lists its agent.
    private(set) var optimistic = OptimisticAgents()
    /// The last snapshot as the daemon reported it, before `optimistic` is applied: what a
    /// refused kill restores at once.
    @ObservationIgnored private var authoritativeRootAgents: [AgentModel] = []
    @ObservationIgnored private var authoritativeWorktrees: [WorktreeModel] = []
    /// Each pending spawn's timer: marking it slow while the request is out, then dropping it
    /// if the snapshot has not listed its agent `spawnSettleTimeout` after the reply.
    @ObservationIgnored private var spawnTimers: [SpawnPlacement: Task<Void, Never>] = [:]
    /// The `OptimisticAgents` clocks, which tests shorten.
    @ObservationIgnored var spawnSlowAfter: Duration = OptimisticAgents.slowAfter
    @ObservationIgnored var spawnSettleTimeout: Duration = OptimisticAgents.settleTimeout
    @ObservationIgnored var killSettleTimeout: Duration = OptimisticAgents.killSettleTimeout
    /// How many `sendDaemonRequest` requests have been answered, failed or been cancelled, with
    /// their handlers run. Nothing on screen reads it; tests await it for a reply that changes
    /// nothing else.
    private(set) var answeredRequests = 0

    /// How long to keep retrying daemon start + init before surfacing an error.
    private static let daemonConnectBudget: Duration = .seconds(20)

    #if os(macOS)
    init(
        projectRoot: String, service: any WorkspaceService, registry: WorkspaceRegistry?,
        endpoint: DaemonEndpoint = .local, host: any ProjectHost = LocalProjectHost.shared
    ) {
        let key = ProjectKey(machineId: endpoint.machineId, root: projectRoot)
        let client = endpoint.makeClient()
        self.projectRoot = projectRoot
        self.key = key
        self.endpoint = endpoint
        self.client = client
        self.host = host
        self.git = host.isLocal ? GitService.shared : GitService(host: host)
        self.remoteLayoutSaver = endpoint.isLocal ? nil : RemoteLayoutSaver(projectRoot: projectRoot, host: host)
        self.service = service
        self.registry = registry
    }
    #else
    /// iOS has no local machine: every project names its machine endpoint and a
    /// `DaemonProjectHost` on it.
    init(
        projectRoot: String, service: any WorkspaceService, registry: WorkspaceRegistry?,
        endpoint: DaemonEndpoint, host: any ProjectHost
    ) {
        let key = ProjectKey(machineId: endpoint.machineId, root: projectRoot)
        let client = endpoint.makeClient()
        self.projectRoot = projectRoot
        self.key = key
        self.endpoint = endpoint
        self.client = client
        self.host = host
        self.git = host.isLocal ? GitService.shared : GitService(host: host)
        self.remoteLayoutSaver = endpoint.isLocal ? nil : RemoteLayoutSaver(projectRoot: projectRoot, host: host)
        self.service = service
        self.registry = registry
    }
    #endif

    // MARK: - Lifecycle

    func startWatching() {
        if isMachineHome {
            startWatchingRemote()
            return
        }
        #if os(macOS)
        guard endpoint.isLocal else {
            startWatchingRemote()
            return
        }
        let root = projectRoot
        let svc = service
        let client = self.client
        // A registration is retried only when the user migrates the manifest.
        let keepsSuspendedAgents = keepsSuspendedAgentsOnNextOpen
        keepsSuspendedAgentsOnNextOpen = false

        let registration = registrationRequest
        registrationRequest = nil
        isRegistering = registration != nil
        var confirmedDaemon = self.confirmedDaemon
        self.confirmedDaemon = nil
        openTask?.cancel()
        cancelRefresh()
        manifestWatcher?.stop()
        manifestWatcher = nil
        layoutWatcher?.stop()
        layoutWatcher = nil
        hasLoadedWorktrees = false

        openTask = Task { [weak self] in
            // Retry with backoff: right after an update relaunch the previous
            // daemon can still be draining its agents and holding the daemon
            // lock, so the first start attempt fails. Giving up on it left the
            // app daemonless until the user quit and relaunched.
            // Bounded by wall-clock time, not attempts: one attempt against a
            // daemon that never answers can itself take ~20s of health probes.
            let deadline = ContinuousClock.now + Self.daemonConnectBudget
            var attempt = 0
            while true {
                do {
                    if let confirmed = confirmedDaemon {
                        // Confirmed for every project opening at launch; a failure retries below.
                        confirmedDaemon = nil
                        try await confirmed.value
                    } else {
                        try await DaemonLifecycle.ensureDaemon()
                    }
                    break
                } catch is CancellationError {
                    return
                } catch {
                    attempt += 1
                    // Rows drawn from the last session say why they are not confirmed.
                    self?.noteDaemonWaitFailed("Could not start the daemon: \(error.localizedDescription)")
                    guard ContinuousClock.now < deadline else {
                        DaemonLog.background(error, context: "opening \(root), giving up after \(attempt) attempts")
                        return
                    }
                    let failedAttempt = attempt
                    let reason = String(describing: error)
                    DaemonLog.logger.info(
                        "opening \(root, privacy: .public): attempt \(failedAttempt) failed: \(reason, privacy: .public); retrying"
                    )
                    let delay = UInt64(min(attempt, 4)) * 1_000_000_000
                    do { try await Task.sleep(nanoseconds: delay) } catch { return }
                }
            }

            guard let self, !Task.isCancelled else { return }

            if let registration {
                do {
                    let reply = try await client.sendProjectRegistration(registration)
                    guard !Task.isCancelled else { return }
                    if case .error("MANIFEST_MIGRATION_REQUIRED", let message, _) = reply {
                        self.worktreeMigrationMessage = message
                        self.registrationRequest = registration
                    } else if case .initResult = reply {
                        self.worktreeMigrationMessage = nil
                    } else {
                        if case .error(_, let message, _) = reply { throw MachineOpenProjectError(message: message) }
                        throw MachineOpenProjectError(message: "The daemon did not open \(root).")
                    }
                    self.isRegistering = self.registrationRequest != nil
                } catch {
                    guard !Task.isCancelled else { return }
                    self.isRegistering = false
                    self.appState?.closeProject(root)
                    self.appState?.showError("Could not open \(root): \(error.localizedDescription)")
                    return
                }
            }
            let manifestPath = svc.manifestPath(projectRoot: root)
            self.manifestWatcher = ManifestWatcher(path: manifestPath) { [weak self] in
                self?.manifestDidChange()
            }
            let projectId = self.projectId
            self.layoutWatcher = ManifestWatcher(
                path: WorkspacePersistence.filePath(projectRoot: root)
            ) { [weak self] in
                self?.registry?.adoptLocalLayoutIfChanged(projectRoot: projectId)
            }

            self.startWorkspaceSubscription()
            let firstStatus = self.startStatusSubscription()
            // Resume from the snapshot taken after init, not after a fixed delay: a
            // slow first load would otherwise resume against the agents from before
            // init (or a daemon restart) and leave the newly suspended ones paused.
            // The status stream's first event is that snapshot, so the project's status
            // is computed once (PERF-LAUNCH-1).
            guard await self.loadFirstStatus(firstStatus, context: "loading \(root) after opening it") else { return }
            if self.registrationRequest != nil {
                // Migration may have completed before the watcher was installed.
                self.startWatching()
                return
            }
            if !keepsSuspendedAgents { self.resumeSuspendedAgents() }
        }
        #else
        startWatchingRemote()
        #endif
    }

    /// A remote daemon is never started or initialized from here (MACH-003): the machine's
    /// connection owns reachability, and the project is already registered there. Load the
    /// layout through the host, then follow status and workspace commands like a local project.
    private func startWatchingRemote() {
        let projectId = self.projectId
        openTask?.cancel()
        cancelRefresh()
        resubscribeTask?.cancel()
        #if os(macOS)
        manifestWatcher?.stop()
        manifestWatcher = nil
        layoutWatcher?.stop()
        layoutWatcher = nil
        #endif
        hasLoadedWorktrees = false

        startRemoteLayoutRestore()

        openTask = Task { [weak self] in
            guard let self, !Task.isCancelled else { return }
            self.startWorkspaceSubscription()
            let firstStatus = self.startStatusSubscription()
            // The machine row reports reachability; the status stream retries on its own.
            _ = await self.loadFirstStatus(firstStatus, context: "loading remote project \(projectId)")
        }
    }

    /// (Re)start reading the remote layout. Retry Layout calls it to try now instead of
    /// waiting out the backoff.
    func retryRemoteLayout() {
        guard isRemote, !isUnavailable else { return }
        startRemoteLayoutRestore()
    }

    private func startRemoteLayoutRestore() {
        remoteLayoutTask?.cancel()
        remoteLayoutTask = nil
        guard let registry, let saver = remoteLayoutSaver else { return }
        let root = projectRoot
        let projectId = self.projectId
        let host = self.host
        remoteLayoutTask = Task {
            await Self.restoreRemoteLayout(
                projectRoot: root, projectId: projectId, host: host, registry: registry, saver: saver)
        }
    }

    /// Read a remote layout through its host until it arrives, then adopt it and route the
    /// project's saves to `saver`. A failed read (anything but a missing file) surfaces as a
    /// layout error and is retried with backoff; the saver is not registered meanwhile, so no
    /// empty layout can be saved over the real one.
    static func restoreRemoteLayout(
        projectRoot: String, projectId: String, host: any ProjectHost, registry: WorkspaceRegistry,
        saver: RemoteLayoutSaver, retryDelay: @escaping (Int) -> Duration = { .seconds(min(2 * $0, 30)) }
    ) async {
        var attempt = 0
        while !Task.isCancelled {
            do {
                let layout = try await HostIO.run {
                    try WorkspacePersistence.loadRemote(projectRoot: projectRoot, host: host)
                }
                guard !Task.isCancelled else { return }
                saver.loaded(modifiedMs: layout.modifiedMs)
                let target = WeakRegistryRef(registry)
                // Weak: the saver keeps this handler, which must not keep the saver.
                let weakSaver = WeakSaverRef(saver)
                saver.onConflict { document, modified in
                    Task { @MainActor in
                        target.value?.adoptExternalLayout(
                            projectId, workspaces: WorkspacePersistence.workspaces(from: document))
                        weakSaver.value?.loaded(modifiedMs: modified)
                    }
                }
                registry.registerRemoteProject(projectId, restored: layout.workspaces) { workspaces, active in
                    saver.save(workspaces, activeWorkspaceId: active) {
                        Task { @MainActor in target.value?.layoutWritten(projectId, workspaces: workspaces) }
                    }
                }
                return
            } catch {
                guard !Task.isCancelled else { return }
                attempt += 1
                registry.setRemoteLayoutError(projectId, error.localizedDescription)
                do { try await Task.sleep(for: retryDelay(attempt)) } catch { return }
            }
        }
    }

    func stopWatching() {
        invalidateSignals()
        openTask?.cancel()
        isRegistering = false
        remoteLayoutTask?.cancel()
        remoteLayoutTask = nil
        resubscribeTask?.cancel()
        resubscribeTask = nil
        cancelRefresh()
        workspaceSubscriptionTask?.cancel()
        statusSubscriptionTask?.cancel()
        provisionalTimeout?.cancel()
        provisionalTimeout = nil
        let currentWorkspace = workspaceSubscription
        let currentStatus = statusSubscription
        workspaceSubscription = nil
        statusSubscription = nil
        isStatusStreamLive = false
        Task { await currentWorkspace?.stop() }
        Task { await currentStatus?.stop() }
        #if os(macOS)
        manifestWatcher?.stop()
        manifestWatcher = nil
        layoutWatcher?.stop()
        layoutWatcher = nil
        #endif
    }

    #if os(iOS)
    /// Re-open the daemon streams and re-read status after the app was in the background,
    /// where iOS suspends it and its streams drop or stall. Nothing to do for a project
    /// that is not being watched.
    func resumeStreams() {
        guard !isUnavailable, statusSubscription != nil || workspaceSubscription != nil else { return }
        resubscribeTask?.cancel()
        resubscribeTask = nil
        startWorkspaceSubscription()
        startStatusSubscription()
        refresh()
    }
    #endif

    // MARK: - Data

    private func invalidateSignals() {
        let clearRoot = { (agents: [AgentModel]) in agents.map { var agent = $0; agent.signal = nil; return agent } }
        let clearTrees = { (trees: [WorktreeModel]) in
            trees.map { worktree in
                var copy = worktree
                copy.agents = clearRoot(copy.agents)
                return copy
            }
        }
        rootAgents = clearRoot(rootAgents)
        worktrees = clearTrees(worktrees)
        authoritativeRootAgents = clearRoot(authoritativeRootAgents)
        authoritativeWorktrees = clearTrees(authoritativeWorktrees)
    }

    #if os(macOS)
    /// The manifest file was written. A pending migration reopens the project. With the status
    /// stream down, load status here. While it is live, the daemon pushes every write it makes,
    /// so asking again would only repeat the decode and apply; but another process (the CLI, an
    /// older daemon) can write the file without the daemon knowing. A write with no status event
    /// within `externalWriteGrace` either side of it is such a write, and loads status once
    /// however many writes came in that time.
    func manifestDidChange() {
        if registrationRequest != nil {
            startWatching()
        } else if isStatusStreamLive {
            layoutWatcher?.retry()  // as `refresh` would: the layout file may be new
            let changedAt = ContinuousClock.now
            externalWriteCheck?.cancel()
            externalWriteCheck = Task { [weak self] in
                do { try await Task.sleep(for: ProjectState.externalWriteGrace) } catch { return }
                guard let self, !Task.isCancelled else { return }
                self.externalWriteCheck = nil
                if let last = self.lastStatusEventAt, last >= changedAt - ProjectState.externalWriteGrace {
                    return
                }
                self.refresh()
            }
        } else {
            refresh()
        }
    }
    #endif

    /// Apply a status event pushed by the daemon. The stream is live from its first event.
    func applyStatusEvent(rootAgents: [AgentModel], worktrees: [WorktreeModel]) {
        isStatusStreamLive = true
        lastStatusEventAt = ContinuousClock.now
        applyStatus(rootAgents: rootAgents, worktrees: worktrees)
    }

    /// Load the project's status and apply it.
    ///
    /// The manifest is rewritten many times a second while agents work, and each write asks
    /// for a refresh. A load already in flight is never cancelled for a newer one, which only
    /// tore down its daemon connection mid-request: the newer ask is noted, and exactly one
    /// more load runs when the current one ends, so the last write is always read.
    func refresh() {
        #if os(macOS)
        layoutWatcher?.retry()  // the layout file may not have existed when watching began
        #endif
        guard refreshTask == nil else {
            refreshPending = true
            return
        }
        startRefresh()
    }

    /// Whether a status load is running. For tests.
    var isRefreshing: Bool { refreshTask != nil }

    /// Re-read a remote project's status, in case its stream missed a change: nothing else would
    /// notice, as no file watcher reaches its machine. Nothing to do while a load is running or
    /// the project isn't watched.
    func pollStatus() async {
        guard isRemote, !isUnavailable, statusSubscription != nil, refreshTask == nil else { return }
        startRefresh(polling: true)
        await refreshTask?.value
    }

    /// `polling`: a status event that arrives during the load is newer than its answer.
    private func startRefresh(polling: Bool = false) {
        let root = projectRoot
        let svc = service
        let startedAt = ContinuousClock.now
        refreshPending = false
        refreshTask = Task { [weak self] in
            do {
                let snapshot = try await svc.loadWorkspace(projectRoot: root)
                guard let self, !Task.isCancelled else { return }
                #if os(macOS)
                if self.registrationRequest != nil {
                    self.startWatching()
                    return
                }
                #endif
                if !polling || self.lastStatusEventAt.map({ $0 < startedAt }) ?? true {
                    self.applyStatus(rootAgents: snapshot.rootAgents, worktrees: snapshot.worktrees)
                }
            } catch {
                if !Task.isCancelled { self?.captureWorktreeMigration(error) }
                // The next manifest write or status event loads it again.
                DaemonLog.background(error, context: "refreshing \(root)")
            }
            // A cancelled load was already replaced by `cancelRefresh`; leave its successor be.
            guard let self, !Task.isCancelled else { return }
            self.refreshTask = nil
            if self.refreshPending { self.startRefresh() }
        }
    }

    /// Stop the load in flight and drop any queued one: the project is reopening or closing.
    private func cancelRefresh() {
        refreshTask?.cancel()
        refreshTask = nil
        refreshPending = false
        externalWriteCheck?.cancel()
        externalWriteCheck = nil
    }

    /// Convert…: the one-time worktree migration of this project, run by its computer's daemon
    /// (`migrate_worktrees`): a preview, or with `apply` the migration itself. An applied one
    /// opens the project again, now that its manifest reads.
    func migrateWorktrees(apply: Bool) async throws -> WorktreeMigration {
        switch try await client.send(.migrateWorktrees(projectRoot: projectRoot, apply: apply)) {
        case .worktreeMigration(let result):
            if result.report.applied || result.report.alreadyMigrated { startWatching() }
            return result
        case .error(_, let message, _):
            throw MachineOpenProjectError(message: message)
        default:
            throw MachineOpenProjectError(message: "The daemon did not convert \(projectName).")
        }
    }

    private func captureWorktreeMigration(_ error: Error) {
        if case .manifestMigrationRequired(let message)? = error as? DaemonWorkspaceError {
            worktreeMigrationMessage = message
        }
    }

    // MARK: - Queries

    func agent(byId id: String) -> AgentModel? {
        for wt in worktrees {
            if let agent = wt.agents.first(where: { $0.id == id }) { return agent }
        }
        return rootAgents.first(where: { $0.id == id })
    }

    var allAgents: [AgentModel] {
        worktrees.flatMap(\.agents) + rootAgents
    }

    func worktreeId(forAgentId agentId: String) -> String? {
        for wt in worktrees {
            if wt.agents.contains(where: { $0.id == agentId }) { return wt.id }
        }
        return nil
    }

    // MARK: - Agent Operations

    /// `onStarted` runs once the daemon has started the agent, and not when it fails or is cancelled.
    func createAgent(
        agent: String, prompt: String, isWorktree: Bool = false, selection: SidebarSelection?,
        command: String? = nil, role: String? = nil, fetch: WorktreeFetch? = nil, onStarted: (() -> Void)? = nil
    ) {
        let root = projectRoot
        let target = SpawnTargetResolver.resolve(
            isWorktree: isWorktree,
            selection: selection,
            worktreeIdForWorkspace: { self.registry?.workspace(id: $0)?.container.worktreeId }
        )
        let fetch = fetch ?? (isWorktree && target.parentWorktreeId == nil && !isMachineHome
            ? defaultWorktreeFetch(kind: .agent(agent: agent, prompt: prompt, command: command, role: role)) : nil)

        let container: WorkspaceContainer = target.worktree.map { .worktree($0) } ?? .projectRoot
        let title = OptimisticAgents.placeholderTitle(agent: agent)

        // The placeholder row and tab go in now, on the main actor, before anything awaits: the
        // click shows in the sidebar on the next frame (PERF-AG-1). The agent fills this same
        // workspace when it arrives, so the row is reconfigured and the selection stays put.
        guard let registry, let placement = registry.addReservedWorkspace(projectRoot: projectId, container: container)
        else {
            sendUnplacedSpawn(
                agent: agent, prompt: prompt, target: target, command: command, role: role, fetch: fetch,
                onStarted: onStarted)
            return
        }
        beginSpawn(placement, title: title, container: container)
        if appState?.projectState(forId: projectId) != nil {
            appState?.activeProjectRoot = projectId
        }
        appState?.pendingSelectWorkspaceId = placement.workspace

        let spawn = DaemonRequest.spawn(
            projectRoot: isMachineHome ? "" : root, prompt: prompt, agent: agent,
            root: target.root, worktree: target.worktree,
            command: command, placement: placement, mode: AgentChatPreference.spawnMode(),
            fetchBase: fetch?.fetchBase ?? false, allowLocalBase: fetch?.allowLocalBase ?? false,
            baseCommit: fetch?.baseCommit, role: role)
        let request = isMachineHome ? spawnRequest(spawn) : worktreeCreationRequest(spawn, under: target.parentWorktreeId)
        afterPublishing(fetch?.baseCommit) {
            self.sendReservedSpawn(request, placement: placement, fetch: fetch, onStarted: onStarted)
        }
    }

    /// Runs `send` once a pinned commit is in the hub's mirror (MESH-MIRROR); at once when nothing
    /// is pinned.
    private func afterPublishing(_ pinned: String?, _ send: @escaping () -> Void) {
        guard pinned != nil, let appState else {
            send()
            return
        }
        Task {
            await appState.publishPinnedBase(at: self)
            send()
        }
    }

    /// A spawn with no placeholder, for a project whose layout could not be loaded: the agent
    /// shows once the manifest lists it.
    private func sendUnplacedSpawn(
        agent: String, prompt: String, target: SpawnTarget, command: String?, role: String?, fetch: WorktreeFetch?,
        onStarted: (() -> Void)?
    ) {
        let spawn = DaemonRequest.spawn(
            projectRoot: isMachineHome ? "" : projectRoot, prompt: prompt, agent: agent,
            root: target.root, worktree: target.worktree,
            command: command, mode: AgentChatPreference.spawnMode(),
            fetchBase: fetch?.fetchBase ?? false, allowLocalBase: fetch?.allowLocalBase ?? false,
            baseCommit: fetch?.baseCommit, role: role)
        let request = isMachineHome ? spawnRequest(spawn) : worktreeCreationRequest(spawn, under: target.parentWorktreeId)
        afterPublishing(fetch?.baseCommit) {
            self.sendDaemonRequest(request, onFailure: { fetch?.onResult(.failed) }) { response in
                if case .worktreeFetchFailed(let failure) = response {
                    fetch?.onResult(.fetchFailed(failure))
                    return
                }
                fetch?.onResult(.created)
                if case .spawnResult(_, let agentId, _) = response {
                    if self.appState?.projectState(forId: self.projectId) != nil {
                        self.appState?.activeProjectRoot = self.projectId
                    }
                    self.appState?.selectWhenReady(agentId: agentId, machineId: self.endpoint.machineId)
                    onStarted?()
                }
            }
        }
    }

    private func spawnRequest(_ request: DaemonRequest) -> DaemonRequest {
        guard isMachineHome else { return request }
        return .spawnMachineHome(scope: projectRoot, requestId: UUID(), launch: request)
    }

    /// Spawn an agent into a specific tab.
    ///
    /// The tab is reserved before the request goes out, so whichever arrives first — the
    /// manifest write or the spawn response — the agent lands in this tab and never
    /// surfaces as a workspace of its own. The request also names the tab, which the daemon
    /// records on the agent, so any other Mac showing this project places it there too.
    func spawnAgentForSurface(
        agent: String, prompt: String, workspaceId: String, surfaceId: Int, command: String? = nil, role: String? = nil
    ) {
        guard let registry, let workspace = registry.workspace(id: workspaceId) else { return }
        let root = projectId
        let spawnWorktree = workspace.container.worktreeId

        registry.reserveSurface(projectRoot: root, workspaceId: workspaceId, surfaceId: surfaceId)
        let placement = SpawnPlacement(workspace: workspaceId, surface: surfaceId)
        beginSpawn(
            placement, title: OptimisticAgents.placeholderTitle(agent: agent),
            container: workspace.container)
        let request = DaemonRequest.spawn(
            projectRoot: isMachineHome ? "" : projectRoot, prompt: prompt, agent: agent,
            root: spawnWorktree == nil, worktree: spawnWorktree, command: command,
            placement: registry.storedPlacement(placement, inProject: root),
            mode: AgentChatPreference.spawnMode(), role: role
        )
        sendReservedSpawn(spawnRequest(request), placement: placement)
    }

    /// Send a spawn for a reserved tab and settle its placeholder with the outcome.
    private func sendReservedSpawn(
        _ request: DaemonRequest, placement: SpawnPlacement, fetch: WorktreeFetch? = nil, onStarted: (() -> Void)? = nil
    ) {
        guard let registry else { return }
        let root = projectId
        let workspaceId = placement.workspace
        let surfaceId = placement.surface

        // Another Mac showing this project must see the new tab before the agent appears, or
        // it has nowhere to put it: write the layout first.
        registry.saveNow(projectRoot: root)
        guard let saver = remoteLayoutSaver else {
            sendSurfaceSpawn(request, placement: placement, fetch: fetch, onStarted: onStarted)
            return
        }
        Task {
            // A save that met another Mac's write merges and queues the merge; write that too.
            for _ in 0..<2 {
                _ = await HostIO.value { saver.flush(until: .now() + 5) }
                await Task.yield()
                guard registry.hasPendingSave(projectRoot: root) else { break }
                registry.saveNow(projectRoot: root)
            }
            // The tab may have been closed, or the project closed, while the layout was written.
            guard registry.workspace(id: workspaceId)?.surface(id: surfaceId)?.content == .empty else {
                self.endSpawn(placement)
                fetch?.onResult(.failed)
                return
            }
            self.sendSurfaceSpawn(request, placement: placement, fetch: fetch, onStarted: onStarted)
        }
    }

    private func sendSurfaceSpawn(
        _ request: DaemonRequest, placement: SpawnPlacement, fetch: WorktreeFetch?, onStarted: (() -> Void)?
    ) {
        sendDaemonRequest(
            request,
            onFailure: { [weak self] in
                self?.endSpawn(placement)
                fetch?.onResult(.failed)
            }
        ) { [weak self] response in
            guard let self else { return }
            if case .spawnResult(_, let agentId, _) = response {
                let kept = self.spawnReturned(placement, agentId: agentId)
                fetch?.onResult(.created)
                if kept { onStarted?() }
            } else if case .worktreeFetchFailed(let failure) = response {
                // Nothing was created: the placeholder goes, and the failure is shown with its
                // explicit "Use local <base>" choice, never a silent fallback (C6).
                self.endSpawn(placement)
                fetch?.onResult(.fetchFailed(failure))
            } else {
                self.endSpawn(placement)
                fetch?.onResult(.failed)
            }
        }
    }

    // MARK: - Optimistic spawns and kills

    /// Record a spawn whose placeholder (a reserved tab) is on screen. It waits as long as the
    /// request does, saying so once `spawnSlowAfter` has passed; only the request ends it.
    private func beginSpawn(_ placement: SpawnPlacement, title: String, container: WorkspaceContainer) {
        optimistic.requestSpawn(token: placement, title: title, container: container, now: .now)
        let slowAfter = spawnSlowAfter
        startSpawnTimer(placement, after: slowAfter) { project in
            var next = project.optimistic
            if next.markSlow(now: .now, after: slowAfter) { project.optimistic = next }
        }
    }

    private func startSpawnTimer(
        _ placement: SpawnPlacement, after delay: Duration, _ fire: @escaping (ProjectState) -> Void
    ) {
        spawnTimers[placement]?.cancel()
        spawnTimers[placement] = Task { [weak self] in
            do { try await Task.sleep(for: delay) } catch { return }
            guard let self else { return }
            fire(self)
        }
    }

    /// The spawn reply named the agent: bind it to its tab. A snapshot that does not list the
    /// agent yet keeps the tab bound through `OptimisticAgents.pendingLive`, for at most
    /// `spawnSettleTimeout`. False when the user had closed the placeholder, which ends the agent.
    private func spawnReturned(_ placement: SpawnPlacement, agentId: String) -> Bool {
        let settleWithin = spawnSettleTimeout
        let wasPending = optimistic.spawnReturned(
            token: placement, agentId: agentId, now: .now, settleWithin: settleWithin)
        if wasPending {
            startSpawnTimer(placement, after: settleWithin) { project in
                // No snapshot listed it in time: the agent is already gone. No error; its exit is
                // the daemon's to report.
                for spawn in project.optimistic.expire(now: .now) { project.settleSpawn(spawn) }
            }
        }
        if wasPending, registry?.workspace(id: placement.workspace)?.surface(id: placement.surface) == nil {
            // The user closed the placeholder row or tab while it waited: that cancels the spawn.
            endSpawn(placement)
            killAgent(agentId)
            return false
        }
        // The snapshot may have delivered and placed the agent already. Binding again is a no-op,
        // and binding a tab that timed out and was removed does nothing either.
        registry?.fulfillReservation(
            projectRoot: projectId, workspaceId: placement.workspace, surfaceId: placement.surface, agentId: agentId)
        return true
    }

    /// The spawn is over without an agent, or its agent has arrived: drop its placeholder and
    /// stop holding its tab. A reserved workspace left with only its empty tab goes with it.
    private func endSpawn(_ placement: SpawnPlacement) {
        guard let spawn = optimistic.spawnFailed(token: placement) else {
            // Already settled; a tab still reserved for it (an unplaced remote save) is let go.
            spawnTimers.removeValue(forKey: placement)?.cancel()
            registry?.releaseReservation(
                projectRoot: projectId, workspaceId: placement.workspace, surfaceId: placement.surface)
            return
        }
        settleSpawn(spawn)
    }

    /// Finish a spawn `optimistic` no longer holds.
    private func settleSpawn(_ spawn: OptimisticAgents.PendingSpawn) {
        spawnTimers.removeValue(forKey: spawn.token)?.cancel()
        // A tab bound to an agent the snapshot never listed is held by `pendingLive` alone.
        if spawn.agentId != nil { publish() }
        registry?.releaseReservation(
            projectRoot: projectId, workspaceId: spawn.token.workspace, surfaceId: spawn.token.surface)
    }

    /// Hide agents being killed, at once. If the daemon refuses, never confirms, or answers
    /// with anything but a kill result, they come back: a refusal shows the daemon's message,
    /// and the row reappearing is what a lost connection shows (`sendDaemonRequest`). Agents
    /// the daemon skipped come back too, and so does any the snapshot still lists
    /// `killSettleTimeout` after the daemon confirmed it (its manifest write failed).
    private func killOptimistically(_ agentIds: [String], target: KillTarget) {
        optimistic.requestKill(agentIds)
        publish()
        sendDaemonRequest(
            .kill(projectRoot: projectRoot, target: target),
            onFailure: { [weak self] in self?.restoreKilled(agentIds) }
        ) { [weak self] response in
            guard let self else { return }
            guard case .killResult(let killed) = response else {
                self.restoreKilled(agentIds)
                return
            }
            let settleWithin = self.killSettleTimeout
            self.optimistic.killReturned(requested: agentIds, killed: killed, now: .now, settleWithin: settleWithin)
            self.publish()
            Task { [weak self] in
                do { try await Task.sleep(for: settleWithin) } catch { return }
                guard let self else { return }
                var next = self.optimistic
                guard !next.expireKills(now: .now).isEmpty else { return }
                self.optimistic = next
                self.publish()
            }
        }
    }

    private func restoreKilled(_ agentIds: [String]) {
        optimistic.killFailed(agentIds)
        publish()
    }

    func createWorktree(name: String?, parentWorktreeId: String? = nil, fetch: WorktreeFetch? = nil) {
        // A child worktree grows from its parent, not from the remote's base.
        let fetch = fetch ?? (parentWorktreeId == nil ? defaultWorktreeFetch(kind: .worktree(name: name)) : nil)
        let create = DaemonRequest.createWorktree(
            projectRoot: projectRoot, name: name, fetchBase: fetch?.fetchBase ?? false,
            allowLocalBase: fetch?.allowLocalBase ?? false, baseCommit: fetch?.baseCommit)
        let request = worktreeCreationRequest(create, under: parentWorktreeId)
        afterPublishing(fetch?.baseCommit) {
            self.sendDaemonRequest(request, onFailure: { fetch?.onResult(.failed) }) { response in
                if case .worktreeFetchFailed(let failure) = response {
                    fetch?.onResult(.fetchFailed(failure))
                    return
                }
                fetch?.onResult(.created)
                if case .createWorktreeResult(let worktreeId) = response {
                    if self.appState?.projectState(forId: self.projectId) != nil {
                        self.appState?.activeProjectRoot = self.projectId
                    }
                    self.appState?.pendingSelectWorktree = .worktree(worktreeId, projectId: self.projectId)
                }
            }
        }
    }

    /// A new worktree here: its base is fetched when the project has a remote and
    /// its daemon speaks protocol 24, and a fetch failure opens the New worktree sheet with its message (MESH-PROJ.5).
    private func defaultWorktreeFetch(kind: NewWorktreeKind) -> WorktreeFetch? {
        if let pinned = appState?.pinnedBaseCommit(at: self) {
            return WorktreeFetch(fetchBase: false, allowLocalBase: false, baseCommit: pinned) { _ in }
        }
        guard appState?.fetchesBase(at: self) == true else { return nil }
        return WorktreeFetch(fetchBase: true, allowLocalBase: false) { [weak self] result in
            guard let self, case .fetchFailed(let failure) = result else { return }
            self.appState?.showWorktreeFetchFailure(failure, from: self, kind: kind)
        }
    }

    private func worktreeCreationRequest(_ request: DaemonRequest, under parentWorktreeId: String?) -> DaemonRequest {
        guard let parentWorktreeId else { return request }
        return .nestedWorktree(projectRoot: projectRoot, parentWorktreeId: parentWorktreeId, request: request)
    }

    /// Where the palette's worktree actions create, from the selection it opened with.
    ///
    /// **Worktree** (`subtitle`) always creates at the project level, so creating several in a row
    /// leaves them siblings however the selection moves between them. **Child Worktree** creates
    /// under the selected worktree (`parentId`); with none selected there is no child to offer.
    func worktreePaletteDestination(
        selection: SidebarSelection?
    ) -> (parentId: String?, subtitle: String, childSubtitle: String?) {
        let parentId = SpawnTargetResolver.worktreeId(for: selection) { workspaceId in
            guard registry?.projectRoot(forWorkspace: workspaceId) == projectId else { return nil }
            return registry?.workspace(id: workspaceId)?.container.worktreeId
        }
        let subtitle = "Create in \(projectName)"
        guard let parentId else { return (nil, subtitle, nil) }
        let branch = worktrees.first(where: { $0.id == parentId })?.branch ?? parentId
        return (parentId, subtitle, "Create under \(branch)")
    }

    // MARK: - Roles

    /// The roles that count in this project, or nil when its daemon tells of none.
    func roles() async -> [RoleInfo]? {
        guard case .roleList(let roles)? = try? await client.send(.roleList(projectRoot: projectRoot)) else { return nil }
        return roles
    }

    /// Approves `role` as it was shown; what went wrong, or nil.
    func approve(_ role: RoleInfo) async -> String? {
        do {
            let response = try await client.send(
                .roleApprove(projectRoot: projectRoot, name: role.name, digest: role.digest))
            if case .error(_, let message, _) = response { return message }
            return nil
        } catch { return error.localizedDescription }
    }

    func handlePaletteResult(
        _ result: CommandPaletteResult, selection: SidebarSelection?, parentWorktreeId: String?, definitions: DefinitionsState,
        onAgentStarted: (() -> Void)? = nil
    ) {
        switch result {
        case .spawnBuiltIn(let variant, let prompt, let role):
            createAgent(
                agent: variant.id, prompt: prompt ?? "", isWorktree: variant.createsWorktree,
                selection: selection, role: role, onStarted: onAgentStarted)
        case .spawnAgentDef(let def, let prompt, let role):
            definitions.launch(def, typed: prompt, root: projectRoot, failed: { [weak self] in self?.appState?.showError($0) }) {
                [weak self] in
                self?.createAgent(
                    agent: $0.agent, prompt: $0.prompt, selection: selection, command: $0.command, role: role,
                    onStarted: onAgentStarted)
            }
        case .runSwarm(let def):
            let root = projectRoot
            if isRemote {
                // The swarm runs on this project's machine, resolved by its daemon.
                let pinned = appState?.pinnedBaseCommit(at: self)
                afterPublishing(pinned) {
                    self.sendDaemonCommand(.runSwarm(projectRoot: root, swarmName: def.name, vars: [:], baseCommit: pinned))
                }
            } else {
                Task {
                    do { try await definitions.runSwarm(projectRoot: root, name: def.name) } catch {
                        appState?.showError("Could not run \(def.name): \(error.localizedDescription)")
                    }
                }
            }
        case .createWorktree(let name, let nested):
            // Only Child Worktree creates under the selection. Worktree creates at the project
            // level even while a worktree is selected, which is where the selection is left after
            // creating one or spawning into it.
            createWorktree(name: name, parentWorktreeId: nested ? parentWorktreeId : nil)
        case .openFilePane, .openBrowserPane, .openSimulatorPane, .addProject:
            break  // Pane-targeted palettes handle these actions.
        }
    }

    /// Remove an agent's row at once, then kill it through the daemon. Used by pane-close and
    /// every other single-agent kill.
    func removeAndKillAgent(_ agentId: String) {
        killAgent(agentId)
    }

    func killAgent(_ agentId: String) {
        killOptimistically([agentId], target: .agent(agentId))
    }

    func renameAgent(_ agentId: String, to name: String) {
        sendDaemonCommand(.rename(projectRoot: projectRoot, agentId: agentId, name: name))
    }

    func killAllAgents() {
        let ids = (authoritativeRootAgents + authoritativeWorktrees.flatMap(\.agents)).map(\.id)
        killOptimistically(ids, target: .all)
    }

    func deleteWorktree(_ worktreeId: String, localOnly: Bool) {
        sendDaemonRequest(.deleteWorktree(projectRoot: projectRoot, worktreeId: worktreeId, localOnly: localOnly)) { [weak self] response in
            if case .deleteWorktreeResult(_, _, _, _, let error?) = response {
                self?.appState?.showError(error)
            }
        }
    }

    /// The daemon has no such worktree: it was removed elsewhere and this copy is stale. Drop the
    /// row, then reload in case more is.
    private func dropMissingWorktree(_ worktreeId: String) {
        if authoritativeWorktrees.contains(where: { $0.id == worktreeId }) {
            authoritativeWorktrees.removeAll { $0.id == worktreeId }
            publish()
        }
        refresh()
    }

    func killWorktreeAgents(_ worktreeId: String) {
        let ids = authoritativeWorktrees.first { $0.id == worktreeId }?.agents.map(\.id) ?? []
        killOptimistically(ids, target: .worktree(worktreeId))
    }

    // MARK: - Resume

    func reopenHomeTerminal(_ agentId: String) {
        guard isMachineHome else { return }
        sendDaemonCommand(.resume(projectRoot: projectRoot, agentId: agentId))
    }

    private func resumeSuspendedAgents() {
        for agent in allAgents where agent.suspended {
            let name = agent.displayName
            let client = self.client
            Task {
                do {
                    let response = try await client.send(.resume(projectRoot: projectRoot, agentId: agent.id))
                    if case .error(_, let message, _) = response {
                        // The agent stays suspended and visibly so; the user can resume it.
                        DaemonLog.background(message, context: "resuming \(name)")
                    }
                } catch {
                    DaemonLog.background(error, context: "resuming \(name)")
                }
            }
        }
    }

    /// The one place manifest data enters this project's state.
    ///
    /// Reconciling on the same edge that delivers the agents is what keeps panes and rows
    /// in step: there is no window in which an agent exists but its workspace does not.
    ///
    /// `confirmed`: the daemon reported it just now, rather than the last session's snapshot.
    private func apply(
        rootAgents incoming: [AgentModel], worktrees incomingWorktrees: [WorktreeModel], confirmed: Bool = false
    ) {
        if worktreeMigrationMessage != nil { worktreeMigrationMessage = nil }
        authoritativeRootAgents = incoming
        authoritativeWorktrees = incomingWorktrees

        // Spawns the snapshot lists and kills it has dropped are done.
        let live = WorkspaceReconciler.liveAgents(rootAgents: incoming, worktrees: incomingWorktrees)
        var next = optimistic
        let settled = next.reconcile(live: live) { [registry, projectId] token in
            registry?.storedPlacement(token, inProject: projectId) ?? token
        }
        if next != optimistic { optimistic = next }

        publish(worktreesConfirmed: confirmed && reportsLiveInventory())
        // After the layout has placed their agents: releasing a reservation first would let
        // its now-empty tab go as a ghost.
        for spawn in settled { settleSpawn(spawn) }
    }

    /// Show `authoritative ⊕ pending`: the last snapshot without the agents being killed, laid
    /// out with the agents spawn replies named that the snapshot does not list yet.
    private func publish(worktreesConfirmed: Bool = false) {
        let (visibleRoot, visibleWorktrees) = optimistic.visible(
            rootAgents: authoritativeRootAgents, worktrees: authoritativeWorktrees)
        mergeWorktrees(visibleWorktrees)
        mergeRootAgents(visibleRoot)
        let live = WorkspaceReconciler.liveAgents(rootAgents: rootAgents, worktrees: worktrees)
        registry?.reconcile(
            projectRoot: projectId, rootAgents: rootAgents, worktrees: worktrees,
            pending: optimistic.pendingLive(excluding: live), worktreesConfirmed: worktreesConfirmed)
    }

    /// The pending spawn a sidebar row is a placeholder for: one holding nothing else.
    func placeholder(for workspace: Workspace) -> OptimisticAgents.PendingSpawn? {
        guard !optimistic.spawns.isEmpty else { return nil }
        let unresolved = workspace.agentIds.filter { agent(byId: $0) == nil }
        guard unresolved.count == workspace.agentIds.count else { return nil }
        return optimistic.placeholder(workspaceId: workspace.id, agentIds: unresolved)
    }

    /// The pending spawn a tab is waiting on, or whose agent the snapshot does not list yet.
    func placeholder(workspaceId: String, surface: Surface) -> OptimisticAgents.PendingSpawn? {
        switch surface.content {
        case .empty: optimistic.spawn(workspaceId: workspaceId, surfaceId: surface.id)
        case .agent(let agentId): agent(byId: agentId) == nil ? optimistic.spawn(agentId: agentId) : nil
        default: nil
        }
    }

    // MARK: - Selective Merge

    /// Merge root agents by ID: update changed agents in-place, add new, remove stale.
    /// Only triggers view updates for agents whose observable properties changed.
    private func mergeRootAgents(_ incoming: [AgentModel]) {
        let incomingById = Dictionary(uniqueKeysWithValues: incoming.map { ($0.id, $0) })
        let currentById = Dictionary(uniqueKeysWithValues: rootAgents.map { ($0.id, $0) })

        // If the sets differ, just replace (avoids complex diff for add/remove)
        if Set(incomingById.keys) != Set(currentById.keys) || rootAgents != incoming {
            rootAgents = incoming
        }
    }

    /// Merge worktrees by ID with nested agent merge.
    private func mergeWorktrees(_ incoming: [WorktreeModel]) {
        if worktrees != incoming {
            worktrees = incoming
        }
    }

    // MARK: - Private

    /// A user action whose response nothing waits on. See `sendDaemonRequest`.
    private func sendDaemonCommand(_ request: DaemonRequest) {
        sendDaemonRequest(request) { _ in }
    }

    /// Send a request for an action the user asked for and route its outcome.
    ///
    /// - The daemon refusing it (an `error` response) is the one failure the user is shown,
    ///   as a toast with the daemon's message, which says what to change.
    /// - A transport failure is retried once when that is safe (`sendRetryingOnce`). If it
    ///   still fails it is logged, not shown: `onFailure` puts the UI back as it was, which
    ///   is the visible part.
    /// - Cancellation is neither, except for a kill: its rows were hidden before it went out,
    ///   and `onFailure` is what brings them back.
    @discardableResult
    func sendDaemonRequest(
        _ request: DaemonRequest,
        onFailure: (() -> Void)? = nil,
        onSuccess: @escaping (DaemonResponse) -> Void
    ) -> Task<Void, Never> {
        let client = self.client
        let retryDelay = self.retryDelay
        return Task {
            defer { answeredRequests += 1 }
            do {
                let response = try await Self.sendRetryingOnce(request, client: client, retryDelay: retryDelay)
                if case .error("WORKTREE_NOT_FOUND", _, _) = response, case .deleteWorktree(_, let worktreeId, _) = request {
                    // What was asked for is already so.
                    self.dropMissingWorktree(worktreeId)
                } else if case .error(let code, let message, _) = response {
                    if code == "PARSE_ERROR", case .deleteWorktree(_, _, true) = request {
                        self.appState?.showError("Update the daemon to remove worktrees locally only.")
                    } else if code == "PARSE_ERROR", case .nestedWorktree = request {
                        self.appState?.showError("Update the daemon to create nested worktrees.")
                    } else {
                        self.appState?.showError(
                            WorktreeLocationPicker.launchErrorMessage(
                                code: code, message: message, computer: self.locationName))
                    }
                    onFailure?()
                } else {
                    onSuccess(response)
                }
            } catch is CancellationError {
                // A kill hid its rows before it went out; nothing else would bring them back.
                if case .kill = request { onFailure?() }
                return
            } catch {
                DaemonLog.background(error, context: "\(request.logName) request")
                switch request {
                case .deleteWorktree(_, _, true):
                    self.appState?.showError("The daemon did not confirm removal. Refresh the project before retrying.")
                case .spawnMachineHome:
                    self.appState?.showError("The daemon did not confirm the launch. Check Home sessions before trying again.")
                case .spawn, .nestedWorktree(_, _, .spawn):
                    // The placeholder goes; the agent may still have started, and then shows up.
                    self.appState?.showError("The daemon did not confirm the spawn. Check the sidebar before trying again.")
                default: break
                }
                onFailure?()
            }
        }
    }

    /// The name of the computer this checkout is on, as the location picker shows it.
    var locationName: String {
        appState?.projectGroup(containing: self)?.checkouts.first { $0.project === self }?.location.name
            ?? appState?.localMachineName ?? "This machine"
    }

    /// How long `sendDaemonRequest` waits before its one retry; tests set it to zero.
    @ObservationIgnored var retryDelay: Duration = .milliseconds(250)

    /// Send `request`, and send it once more if the first attempt failed in the transport and
    /// a second cannot make the daemon act twice: either the connection failed before any of
    /// the request was written, so the daemon never saw it, or the request is idempotent
    /// (`DaemonRequest.isIdempotent`). A spawn or worktree creation whose connection dropped
    /// after it was written may have run, so it is never resent.
    nonisolated static func sendRetryingOnce(
        _ request: DaemonRequest, client: DaemonClient, retryDelay: Duration
    ) async throws -> DaemonResponse {
        do {
            return try await client.sendTracked(request)
        } catch let failure as DaemonSendFailure {
            guard !failure.mayHaveReachedDaemon || request.isIdempotent else { throw failure.underlying }
            DaemonLog.logger.info(
                "retrying \(request.logName, privacy: .public) after: \(String(describing: failure.underlying), privacy: .public)"
            )
            if retryDelay > .zero { try await Task.sleep(for: retryDelay) }
            do {
                return try await client.sendTracked(request)
            } catch let failure as DaemonSendFailure {
                throw failure.underlying
            }
        }
    }

    /// How long an opening project waits for the status stream's first event before asking
    /// for its status directly. The stream sends nothing when the daemon cannot read the
    /// manifest (for example one that needs migrating), and the request reports why.
    static let firstStatusFallback: Duration = .seconds(3)

    /// Wait for the status stream's first event, which applied the project's status; if it
    /// does not come within `firstStatusFallback`, load the status once directly. False when
    /// the project has no status (the reason is recorded) or the open was cancelled.
    private func loadFirstStatus(_ firstStatus: AsyncStream<Void>, context: String) async -> Bool {
        let service = self.service
        let root = projectRoot
        let outcome = await Self.firstStatus(from: firstStatus, fallbackAfter: Self.firstStatusFallback) {
            try await service.loadWorkspace(projectRoot: root)
        }
        guard !Task.isCancelled else { return false }
        switch outcome {
        case .streamed:
            return true
        case .loaded(let snapshot):
            applyStatus(rootAgents: snapshot.rootAgents, worktrees: snapshot.worktrees)
            return true
        case .failed(let error):
            captureWorktreeMigration(error)
            // The manifest watcher and the status stream load it again.
            DaemonLog.background(error, context: context)
            return false
        }
    }

    enum FirstStatus {
        /// The status stream delivered (and applied) the first status.
        case streamed
        /// The stream stayed silent; this is the status loaded instead.
        case loaded(WorkspaceSnapshot)
        case failed(Error)
    }

    /// The project's first status: the stream's first event, or after `fallbackAfter`
    /// without one, a single `load`. Either way the status is computed once when the stream
    /// works, which is every open but one whose manifest the daemon cannot read.
    nonisolated static func firstStatus(
        from stream: AsyncStream<Void>, fallbackAfter: Duration,
        load: @escaping @Sendable () async throws -> WorkspaceSnapshot
    ) async -> FirstStatus {
        let streamed = await withTaskGroup(of: Bool.self) { group in
            group.addTask {
                for await _ in stream { return true }
                return false
            }
            group.addTask {
                try? await Task.sleep(for: fallbackAfter)
                return false
            }
            let first = await group.next() ?? false
            group.cancelAll()
            return first
        }
        if streamed { return .streamed }
        do {
            try Task.checkCancellation()
            return .loaded(try await load())
        } catch {
            return .failed(error)
        }
    }

    /// Apply a status the daemon reported: the project is then current, not provisional.
    private func applyStatus(rootAgents: [AgentModel], worktrees: [WorktreeModel]) {
        // Confirmed first, so this reconcile loads and saves the layout as any other does.
        registry?.confirmProject(projectId)
        // Written only on a change: every status event lands here, and an equal write would
        // still invalidate each view that reads the flag.
        if isProvisional { isProvisional = false }
        if daemonWaitFailure != nil { daemonWaitFailure = nil }
        provisionalTimeout?.cancel()
        provisionalTimeout = nil
        apply(rootAgents: rootAgents, worktrees: worktrees, confirmed: true)
        if !hasLoadedWorktrees { hasLoadedWorktrees = true }
    }

    /// Start following the project's status. The returned stream yields once, after the
    /// first event was applied.
    @discardableResult
    private func startStatusSubscription() -> AsyncStream<Void> {
        statusSubscriptionTask?.cancel()
        let previousStatus = statusSubscription
        Task { await previousStatus?.stop() }
        let sub = DaemonStatusSubscription(projectRoot: projectRoot, client: client)
        statusSubscription = sub
        let (firstStatus, firstStatusContinuation) = AsyncStream<Void>.makeStream()
        isStatusStreamLive = false
        statusSubscriptionTask = Task { [weak self] in
            await sub.start(
                onEvent: { worktrees, agents in
                    guard let self, self.statusSubscription === sub else { return }
                    self.applyStatusEvent(rootAgents: agents, worktrees: worktrees)
                    firstStatusContinuation.yield()
                    firstStatusContinuation.finish()
                },
                onInterrupted: {
                    guard let self, self.statusSubscription === sub else { return }
                    self.isStatusStreamLive = false
                    self.invalidateSignals()
                },
                // The daemon is gone (crashed, or exited with the app instance
                // that launched it). startWatching ensures a daemon, then inits and
                // resumes, so this project's agents come back on the new one.
                onDaemonLost: {
                    // A project stopped as its stream dropped stays stopped.
                    guard let self, self.statusSubscription === sub else { return }
                    self.isStatusStreamLive = false
                    self.invalidateSignals()
                    if self.isRemote {
                        // Never start a remote daemon; resubscribe once it answers again.
                        self.resubscribeTask?.cancel()
                        self.resubscribeTask = Task { [weak self] in
                            do { try await Task.sleep(for: .seconds(5)) } catch { return }
                            #if os(iOS)
                            await AppActivity.shared.untilForeground()
                            #endif
                            if Task.isCancelled { return }
                            self?.startWatching()
                        }
                    } else {
                        self.startWatching()
                    }
                }
            )
            firstStatusContinuation.finish()
            // However it ended, manifest writes load status again until a new stream delivers.
            guard let self, self.statusSubscription === sub else { return }
            self.isStatusStreamLive = false
        }
        return firstStatus
    }

    private func startWorkspaceSubscription() {
        workspaceSubscriptionTask?.cancel()
        // Capture before reassigning: the Task runs later and would otherwise stop
        // the new subscription and leak the old one.
        let previousWorkspace = workspaceSubscription
        workspaceSubscription = nil
        Task { await previousWorkspace?.stop() }
        guard let registry else { return }
        let sub = DaemonWorkspaceSubscription(projectRoot: projectRoot, projectId: projectId, registry: registry, client: client)
        workspaceSubscription = sub
        workspaceSubscriptionTask = Task { await sub.start() }
    }
}

/// Lets a save callback running off the main thread reach the registry without retaining it.
nonisolated final class WeakRegistryRef: @unchecked Sendable {
    @MainActor weak var value: WorkspaceRegistry?

    @MainActor init(_ value: WorkspaceRegistry) {
        self.value = value
    }
}

/// Lets a saver's own conflict handler reach it without retaining it.
nonisolated final class WeakSaverRef: @unchecked Sendable {
    weak var value: RemoteLayoutSaver?

    init(_ value: RemoteLayoutSaver) {
        self.value = value
    }
}

/// How a new top-level worktree is created (MESH-PROJ.5, C6): fetched from the remote first,
/// or from the local base by the person's explicit choice, and who hears how it ended.
struct WorktreeFetch {
    enum Result: Equatable {
        case created
        case fetchFailed(WorktreeFetchFailure)
        /// Refused or lost; the error is already shown.
        case failed
    }

    var fetchBase: Bool
    var allowLocalBase: Bool
    /// On a mesh computer, the exact commit the worktree starts at (MESH-BRIDGE R2), in place of
    /// the C6 flags: that daemon takes the app as a peer, which must pin it.
    var baseCommit: String? = nil
    var onResult: (Result) -> Void
}
