import Foundation
import Observation

/// One machine in the sidebar: its connection state and the projects its daemon has
/// registered, each a full `ProjectState` whose daemon, files and git are on that machine.
@Observable
@MainActor
final class MachineState: Identifiable {
    var machine: Machine
    private let machineId: UUID
    nonisolated var id: UUID { machineId }
    private(set) var state: MachineConnectionState = .disconnected
    /// The last 50 failures and recoveries, for the machine's Connection Log (MACH-018).
    private(set) var connectionLog = MachineConnectionLog()
    private(set) var projects: [ProjectState] = []
    private(set) var homeWorkspace: ProjectState?
    /// The latest failure to list its projects.
    var actionError: String?
    /// Bumped when the hidden set changes so the sidebar menu re-reads the count.
    private(set) var hiddenCountRevision = 0
    /// Whether the machine has reported its project list at least once. `projects` is empty
    /// both before the first inventory reply and for a machine with nothing registered, so
    /// anything that has to tell the two apart — the sidebar replaying which rows are closed
    /// — reads this instead.
    private(set) var hasLoadedProjects = false
    /// Whether `projects` are this computer's last snapshot, seeded at launch, rather than what
    /// it reports now. They are shown greyed ("Not connected yet") until its first inventory.
    private(set) var showsSnapshot = false
    /// The protocol its running daemon reported (`health`), read each time the daemon comes up;
    /// nil while it is not running or has not answered. Gates project placement (C5, C7).
    private(set) var daemonProtocol: Int?
    /// What this computer may call on the mesh computer by the signed policy (C43), for greying
    /// actions; nil while unknown (not read yet, an older daemon).
    private(set) var meshGrants: MeshGrants.Effective?
    @ObservationIgnored private var meshGrantsRevision = 0
    #if os(iOS)
    /// Whether this iPad's grants on the mesh machine include push; nil until it said.
    @ObservationIgnored private(set) var allowsPush: Bool?
    #endif

    /// Whether this machine answers for the rows it shows: its daemon is running and has
    /// reported its list at least once. A machine that is connecting or offline shows rows that
    /// are absent because it cannot answer, not because they are gone — so the sidebar must not
    /// treat that as the whole tree until it is back and an inventory has answered.
    var reportsCompleteProjects: Bool {
        state.isDaemonRunning && hasLoadedProjects
    }

    @ObservationIgnored weak var appState: AppState?
    @ObservationIgnored weak var registry: WorkspaceRegistry?
    #if os(iOS)
    typealias Connection = MeshMachineConnection
    #else
    typealias Connection = MachineConnection
    #endif
    @ObservationIgnored private var connection: Connection!
    @ObservationIgnored private var connectionGeneration = 0
    @ObservationIgnored private var refreshTask: Task<Void, Never>?
    /// Pushes the daemon's project list on every add or remove; the poll is the fallback.
    @ObservationIgnored private var projectsSubscription: DaemonProjectsSubscription?
    @ObservationIgnored private var hiddenRoots: Set<String>
    /// Disconnecting after pending layout saves were flushed; a reconnect waits for it.
    @ObservationIgnored private var disconnectTask: Task<Void, Never>?
    @ObservationIgnored private(set) var isUserDisconnecting = false
    @ObservationIgnored private let snapshots: MachineCheckoutSnapshotStore
    /// Set when it leaves the mesh: nothing it still reports may write its snapshot back.
    @ObservationIgnored private var isForgotten = false

    /// How often the project list and each project's status are re-read while the daemon is up,
    /// in case a pushed change was missed.
    @ObservationIgnored private let refreshInterval: Duration
    @ObservationIgnored private var projectListRevision = 0
    /// Bumped when the daemon stops running, so a late `health` reply can't stamp a newer one.
    @ObservationIgnored private var daemonRunRevision = 0

    var endpoint: DaemonEndpoint { .machine(machine.id) }
    var isConnectedOrConnecting: Bool { state != .disconnected }

    init(
        machine: Machine, appState: AppState?, registry: WorkspaceRegistry?,
        snapshots: MachineCheckoutSnapshotStore = .shared, refreshInterval: Duration = .seconds(30)
    ) {
        self.machine = machine
        self.machineId = machine.id
        self.appState = appState
        self.registry = registry
        self.snapshots = snapshots
        self.refreshInterval = refreshInterval
        hiddenRoots = Set(UserDefaults.standard.stringArray(forKey: Self.hiddenKey(machine.id)) ?? [])
        connection = Self.makeConnection(for: self, generation: connectionGeneration)
        seedFromSnapshot()
    }

    /// Shows the checkouts this computer last reported, greyed, until it answers (MESH-TREE.1).
    /// Nothing is watched: the first live inventory restores the ones still registered.
    private func seedFromSnapshot() {
        guard let snapshot = snapshots.snapshot(for: machineId), !snapshot.checkouts.isEmpty else { return }
        projects = snapshot.checkouts.filter { !hiddenRoots.contains($0.root) }.map { checkout in
            let project = makeProject(root: checkout.root)
            project.applyIdentity(checkout.identity)
            project.worktrees = checkout.worktrees.map(\.model)
            project.isUnavailable = true
            return project
        }
        showsSnapshot = !projects.isEmpty
    }

    /// Records what this computer reports now, for the next launch. Only a live report is
    /// written; agents and terminals are not kept (D-H23).
    func saveCheckoutSnapshot() {
        guard hasLoadedProjects, !showsSnapshot, !isForgotten else { return }
        let checkouts = projects.map { project in
            MachineCheckoutSnapshot.Checkout(
                root: project.projectRoot, identity: project.identity,
                worktrees: project.worktrees.map(MachineCheckoutSnapshot.Worktree.init))
        }
        snapshots.save(MachineCheckoutSnapshot(checkouts: checkouts), for: machineId)
    }

    /// Update from a fresh roster read: a member's name may have changed.
    func update(from machine: Machine) {
        guard machine.id == self.machine.id else { return }
        self.machine = machine
    }

    @MainActor
    private static func makeConnection(for state: MachineState, generation: Int) -> Connection {
        let owner = WeakMachineState()
        let connection = Connection(machine: state.machine) { newState in
            Task { @MainActor in
                // Ignore callbacks from a superseded connection.
                guard owner.value?.connectionGeneration == generation else { return }
                owner.value?.apply(newState)
            }
        }
        owner.value = state
        return connection
    }

    var statusText: String {
        switch state {
        case .disconnected: "Disconnected"
        case .connecting: "Connecting…"
        case .waitingForNetwork: "Waiting for network"
        case .connected(.running):
            projects.isEmpty ? "Connected" : "\(projects.count) project\(projects.count == 1 ? "" : "s")"
        case .connected(.incompatible(let version)): "Incompatible (protocol \(version))"
        case .offline: state.offlineStatus ?? "Offline"
        }
    }

    // MARK: - Connection

    func connect() {
        Self.setUserDisconnected(machine.id, false)
        isUserDisconnecting = false
        isForgotten = false
        #if os(iOS)
        appState?.deviceMesh.retry()
        #endif
        let connection = self.connection!
        let pending = disconnectTask
        Task {
            await pending?.value
            await connection.connect()
        }
    }

    /// Stop following the machine. Its daemon and agents keep running (MACH-004).
    /// Layout changes still pending are written first (bounded). Callers confirm discarding unsaved file tabs
    /// (`unsavedFileNames`) before an explicit disconnect. With `keepUnsaved`, projects with
    /// open edits are retained as unavailable instead of dropped.
    /// Disconnecting stops talking to the computer; it does not forget its work: its checkouts
    /// stay, greyed ("Disconnected"). Only `forgetting` (it left the mesh) drops them and their
    /// snapshot.
    func disconnect(remember: Bool = false, keepUnsaved: Bool = false, forgetting: Bool = false) {
        if remember { Self.setUserDisconnected(machine.id, true) }
        isUserDisconnecting = true
        stopRefreshing()
        let savers: [RemoteLayoutSaver]
        if forgetting {
            isForgotten = true
            savers = removeAllProjects(keepingUnsaved: keepUnsaved)
            snapshots.remove(machineId)
            showsSnapshot = false
        } else {
            savers = retainAllProjects()
        }
        setState(.disconnected)
        let connection = self.connection!
        let previous = disconnectTask
        disconnectTask = Task {
            await previous?.value
            // No more probes or reports during the flush.
            await connection.stopSupervising()
            await Self.flush(savers, timeout: .seconds(2))
            await connection.disconnect()
        }
    }

    /// Quit: write pending layout saves synchronously (bounded).
    func disconnectForTermination(deadline: DispatchTime) {
        isUserDisconnecting = true
        saveCheckoutSnapshot()
        stopRefreshing()
        for saver in removeAllProjects(keepingUnsaved: false) { saver.flush(until: deadline) }
        setState(.disconnected)
        let connection = self.connection!
        Task { await connection.disconnect() }
    }

    /// Names of files with unsaved edits in this machine's projects — file-pane tabs and the
    /// editors of worktree and checkout views — and in its Home, which disconnecting would drop.
    var unsavedFileNames: [String] {
        var names: [String] = []
        for project in projects + [homeWorkspace].compactMap({ $0 }) {
            for name in unsavedFileNames(in: project) where !names.contains(name) { names.append(name) }
        }
        return names
    }

    func unsavedFileNames(in project: ProjectState) -> [String] {
        let tabs = registry?.unsavedFileNames(inProject: project.projectId) ?? []
        let roots = [project.projectRoot] + project.worktrees.map(\.path)
        let editors = OpenEditors.unsavedFileNames(hostIdentity: project.host.identity, roots: roots)
        return tabs + editors.filter { !tabs.contains($0) }
    }

    /// Projects hidden from the sidebar; their daemon still has them registered.
    var hiddenProjectCount: Int { hiddenRoots.count }

    /// Bring back every hidden project (they reappear with the next project refresh).
    func showHiddenProjects() {
        hiddenRoots.removeAll()
        UserDefaults.standard.removeObject(forKey: Self.hiddenKey(machine.id))
        hiddenCountRevision += 1
        guard state.isDaemonRunning else { return }
        Task { await refreshProjects() }
    }

    private static func flush(_ savers: [RemoteLayoutSaver], timeout: Duration) async {
        guard !savers.isEmpty else { return }
        let seconds = Double(timeout.components.seconds) + Double(timeout.components.attoseconds) / 1e18
        await HostIO.value {
            let deadline = DispatchTime.now() + seconds
            for saver in savers { saver.flush(until: deadline) }
        }
    }

    #if os(macOS)
    /// A policy apply reached this computer: a mesh computer whose refusal waits for one probes
    /// again (the fixture's `policy_apply` retry).
    func meshPolicyApplied() {
        let connection = self.connection!
        Task { await connection.policyApplied() }
        refreshMeshGrants()
    }

    /// Ask this computer's daemon what it may call on the mesh computer (C43). Any failure,
    /// an older daemon's PARSE_ERROR included, leaves the grants unknown, so nothing is greyed.
    func refreshMeshGrants() {
        let member = machine.meshMemberId
        meshGrantsRevision += 1
        let revision = meshGrantsRevision
        Task {
            let line = try? await DaemonEndpoint.local.makeClient().sendRaw(.meshEffectiveGrants(member: member))
            // A later read (a newer policy) wins over a slower earlier one.
            guard revision == meshGrantsRevision else { return }
            meshGrants = line.flatMap(MeshGrants.Effective.decode)
        }
    }
    #else
    /// A policy may have changed what this iPad may do: probe the mesh machine again and ask it.
    func meshPolicyApplied() {
        networkChanged()
        if state.isDaemonRunning { refreshMeshGrants() }
    }

    /// Ask the mesh machine what this iPad may do there. A failure keeps the last answer.
    func refreshMeshGrants() {
        meshGrantsRevision += 1
        let revision = meshGrantsRevision
        let client = endpoint.makeClient()
        Task {
            let reply = try? await client.send(.deviceGrants(subscribe: false))
            guard revision == meshGrantsRevision, case .deviceGrants(let grants)? = reply else { return }
            let effective = MeshGrants.effective(grants)
            if effective != meshGrants { meshGrants = effective }
            allowsPush = grants.push
            PushRegistrar.shared.grantsRead(self)
        }
    }
    #endif

    /// Why `action` is greyed on this mesh computer (in `project`), nil when it is allowed or the
    /// grants aren't known (C43 "Before acting": a hint only).
    func meshGate(_ action: MeshGrants.Action, project: ProjectState?) -> MeshGrants.Refusal? {
        MeshGrants.gate(meshGrants, action, computerName: machine.name, project: project?.identity?.projectId)
    }

    /// Test seam: the grants as the daemon would report them.
    func setMeshGrantsForTesting(_ grants: MeshGrants.Effective?) {
        // A read already in flight must not overwrite these.
        meshGrantsRevision += 1
        meshGrants = grants
    }

    /// A wake from sleep, a network path change or the app becoming active (MACH-016): the
    /// connection skips its backoff and reconnects, or probes its link now.
    func networkChanged() {
        guard !isUserDisconnecting, state != .disconnected else { return }
        let connection = self.connection!
        Task { await connection.nudge() }
    }

    /// Every state change goes through here: it keeps the connection log and the state the
    /// machine's streams wait on (`MachineConnectivity`) in step with `state`.
    private func setState(_ newState: MachineConnectionState) {
        // Each time a mesh computer comes up, read what this computer may do there.
        if newState.isDaemonRunning, !state.isDaemonRunning { refreshMeshGrants() }
        state = newState
        MachineConnectivity.shared.setConnected(newState.isDaemonRunning, machineId: machineId)
        let now = Date()
        switch newState {
        case .offline(let detail, let title, _):
            connectionLog.recordFailure(title: title ?? "Offline", message: detail, at: now)
        case .waitingForNetwork:
            connectionLog.recordFailure(title: "Network", message: "No usable network path", at: now)
        case .connected:
            connectionLog.recordRecovery(at: now)
        case .disconnected:
            connectionLog.recordEnded()
        case .connecting:
            break
        }
    }

    private func apply(_ newState: MachineConnectionState) {
        // Reports still in flight from a connection the user closed must not reopen it.
        if isUserDisconnecting, newState != .disconnected { return }
        let wasRunning = state.isDaemonRunning
        setState(newState)
        if newState.isDaemonRunning {
            if !wasRunning {
                startRefreshing()
                #if os(iOS)
                PushRegistrar.shared.machineRunning(self)
                #endif
            }
        } else {
            stopRefreshing()
            // An incompatible daemon gets no further requests and a disconnected computer is not
            // asked. Its checkouts stay, greyed with the reason, until it answers again
            // (MESH-TREE.1: never hidden). While it is connecting or offline they stay as they are.
            if case .connected = newState { retainAllProjects() }
            if newState == .disconnected { retainAllProjects() }
        }
    }

    // MARK: - Projects

    /// Installs the sidebar fixture without starting a remote connection or a subscription.
    func replaceProjectsForTesting(_ projects: [ProjectState]) {
        self.projects = projects
        hasLoadedProjects = true
    }

    /// Sets the connection state without connecting, for the sidebar fixture.
    func setStateForTesting(_ state: MachineConnectionState) {
        self.state = state
    }

    /// Runs a connection-state report as the connection would deliver it.
    func applyForTesting(_ state: MachineConnectionState) {
        apply(state)
    }

    /// Sets the protocol its daemon reported, without asking it.
    func setDaemonProtocolForTesting(_ version: Int?) {
        daemonProtocol = version
    }

    private func startRefreshing() {
        stopRefreshing()
        Task { [weak self] in await self?.readDaemonProtocol() }
        let subscription = DaemonProjectsSubscription(client: endpoint.makeClient())
        projectsSubscription = subscription
        Task { [weak self] in
            await subscription.start { [weak self] roots, identities in
                guard let self, self.projectsSubscription === subscription, self.state.isDaemonRunning else { return }
                self.projectListRevision += 1
                self.setProjects(roots: roots)
                // An identity-aware push (MESH-PROJ.1) carries each root's git identity; an older one names roots only.
                if let identities {
                    self.applyIdentities(identities)
                } else {
                    Task { [weak self] in await self?.refreshIdentities() }
                }
                self.saveCheckoutSnapshot()
            }
        }
        let interval = refreshInterval
        refreshTask = Task { [weak self] in
            // The first round leaves statuses to the streams, which are only now opening.
            var streamsOpened = false
            while !Task.isCancelled {
                #if os(iOS)
                // Paused in the background; the return to the foreground refreshes at once.
                await AppActivity.shared.untilForeground()
                if Task.isCancelled { return }
                #endif
                #if os(macOS)
                _ = try? await self?.discoverMachineHome()
                #else
                self?.refreshMeshGrants()
                #endif
                await self?.refreshProjects()
                if streamsOpened { await self?.pollStatuses() }
                streamsOpened = true
                do { try await Task.sleep(for: interval) } catch { return }
            }
        }
    }

    /// The agents and terminals running on this machine, in every project and its Home; nil when it
    /// doesn't say in a few seconds.
    func runningNow() async -> MachineUpdatePage.Running? {
        guard state.isDaemonRunning else { return nil }
        let client = endpoint.makeClient()
        guard case .inventory(let report)? = try? await ReplyDeadline.within(5, {
            try await client.send(.inventory(kind: "agents"))
        }), report.complete else { return nil }
        // The inventory leaves Home's out.
        let home = (homeWorkspace?.allAgents ?? []).filter { $0.status.isAlive && !$0.suspended }.map(\.agentType)
        return Self.running(report.agents, home: home)
    }

    nonisolated static func running(_ agents: [InventoryAgentPayload], home: [String]) -> MachineUpdatePage.Running {
        let types = agents.filter { $0.state == "running" }.map(\.agentType) + home
        let terminals = types.filter { $0 == "terminal" }.count
        return .init(agents: types.count - terminals, terminals: terminals)
    }

    /// Re-reads each watched project's status, one at a time.
    private func pollStatuses() async {
        for project in projects + [homeWorkspace].compactMap({ $0 }) {
            guard !Task.isCancelled, state.isDaemonRunning else { return }
            await project.pollStatus()
        }
    }

    private func stopRefreshing() {
        projectListRevision += 1
        daemonRunRevision += 1
        // A daemon that comes back may be another version: it is asked again then.
        if daemonProtocol != nil { daemonProtocol = nil }
        refreshTask?.cancel()
        refreshTask = nil
        let subscription = projectsSubscription
        projectsSubscription = nil
        Task { await subscription?.stop() }
    }

    /// Asks the running daemon its protocol (`health`); kept only while that daemon still runs.
    private func readDaemonProtocol() async {
        let revision = daemonRunRevision
        // Raw: the typed reply drops `machine_id`.
        let line = try? await endpoint.makeClient().sendRaw(.health)
        guard state.isDaemonRunning, revision == daemonRunRevision else { return }
        if let line, case .health(let version, _) = MeshReply.decode(line) {
            daemonProtocol = version
        } else {
            daemonProtocol = nil
        }
    }

    /// Discover the daemon's registered projects (`inventory`, kind projects, all roots).
    func refreshProjects() async {
        let client = endpoint.makeClient()
        projectListRevision += 1
        let revision = projectListRevision
        let response: DaemonResponse
        do {
            response = try await client.send(.inventory(kind: "projects"))
        } catch {
            if state.isDaemonRunning, revision == projectListRevision {
                actionError = "Could not list projects on \(machine.name): \(error.localizedDescription)"
            }
            return
        }
        guard state.isDaemonRunning, revision == projectListRevision else { return }
        switch response {
        case .inventory(let report) where report.projectRoot == nil:
            actionError = nil
            let roots = report.projects.map(\.projectRoot)
            setProjects(roots: roots, complete: report.complete)
            applyIdentities(report.identitiesByRoot)
            saveCheckoutSnapshot()
        case .error(_, let message, _):
            actionError = "Could not list projects on \(machine.name): \(message)"
        default:
            break
        }
    }

    /// Re-reads every project's git identity without touching the list, which the push owns.
    func refreshIdentities() async {
        guard state.isDaemonRunning,
            case .inventory(let report)? = try? await endpoint.makeClient().send(.inventory(kind: "projects")),
            report.projectRoot == nil, state.isDaemonRunning
        else { return }
        applyIdentities(report.identitiesByRoot)
        saveCheckoutSnapshot()
    }

    /// Gives each project the identity its daemon reported. A root the report leaves out keeps
    /// its last-known identity, so an offline or partial report never splits a project.
    func applyIdentities(_ identities: [String: ProjectIdentity]) {
        for project in projects {
            guard let identity = identities[project.projectRoot] else { continue }
            project.applyIdentity(identity)
        }
    }

    func applyRemovedProject(root: String) {
        projectListRevision += 1
        unhideProject(root: root)
        guard let project = projects.first(where: { $0.projectRoot == root }) else { return }
        if hasUnsavedTabs(project) {
            markUnavailable(project)
        } else {
            forget(project)
            projects.removeAll { $0 === project }
        }
    }

    private func setProjects(roots: [String], complete: Bool = true) {
        var visible = roots.filter { !hiddenRoots.contains($0) }
        let observed = Set(visible)
        if !complete {
            // The registry stream confirms removals independently of manifest availability.
            // Rows seeded from the last snapshot are not carried through: this computer may
            // have unregistered them while the app was closed.
            let existing = showsSnapshot ? [] : projects.map(\.projectRoot)
            let existingRoots = Set(existing)
            visible = existing + visible.filter { !existingRoots.contains($0) }
        }
        let wanted = Set(visible)
        var kept: [ProjectState] = []
        for project in projects where !wanted.contains(project.projectRoot) {
            if hasUnsavedTabs(project) {
                // Gone from the daemon, but its unsaved edits are still open here.
                markUnavailable(project)
                kept.append(project)
            } else {
                forget(project)
            }
        }
        var next: [ProjectState] = []
        var seen = Set<String>()
        // One row per root: a repeated root would otherwise build two sidebar nodes with
        // the same identity, so an expansion, a lookup or a click could land on either.
        for root in visible where seen.insert(root).inserted {
            if let existing = projects.first(where: { $0.projectRoot == root }) {
                next.append(existing)
            } else {
                next.append(makeProject(root: root))
            }
        }
        next += kept
        let added = next.filter { candidate in !projects.contains { $0 === candidate } }
        let restored = next.filter { $0.isUnavailable && observed.contains($0.projectRoot) }
        if next.map(\.projectRoot) != projects.map(\.projectRoot) { projects = next }
        hasLoadedProjects = true
        // Live now, from the inventory or the push: the launch snapshot is replaced.
        showsSnapshot = false
        for project in added { project.startWatching() }
        for project in restored {
            project.isUnavailable = false
            project.startWatching()
        }
    }

    func discoverMachineHome() async throws -> ProjectState {
        guard state.isDaemonRunning else {
            throw MachineOpenProjectError(message: "Connect \(machine.name) to use its Home workspace.")
        }
        let generation = connectionGeneration
        let subscription = projectsSubscription
        let info = try await endpoint.makeClient().machineHome()
        guard generation == connectionGeneration, projectsSubscription === subscription, state.isDaemonRunning else {
            throw CancellationError()
        }
        if let current = homeWorkspace, current.projectRoot == info.scope {
            current.homeInfo = info
            if current.isUnavailable {
                current.isUnavailable = false
                current.startWatching()
            }
            return current
        }
        if let old = homeWorkspace { forget(old) }
        let home = makeProject(root: info.scope)
        home.homeInfo = info
        homeWorkspace = home
        home.startWatching()
        return home
    }

    private func makeProject(root: String) -> ProjectState {
        let endpoint = self.endpoint
        let client = endpoint.makeClient()
        let project = ProjectState(
            projectRoot: root, service: DaemonWorkspaceService(client: client), registry: registry,
            endpoint: endpoint, host: DaemonProjectHost(client: client, machineId: machine.id))
        project.appState = appState
        project.reportsLiveInventory = { [weak self, weak project] in
            guard let self, let project, !project.isUnavailable, !self.showsSnapshot else { return false }
            return Self.reportsLiveInventory(
                online: self.state.isDaemonRunning, loaded: self.hasLoadedProjects,
                entry: self.appState?.meshEntries[self.machine.meshMemberId])
        }
        return project
    }

    /// Whether a worktree missing from this machine's status is known to be gone: it is online,
    /// its projects are loaded, and it is reached directly (the mesh's direct
    /// route). Through the hub, or by a route not known yet, nothing is. The iPad never knows: the
    /// mesh's entries are another machine's routes, not its own.
    nonisolated static func reportsLiveInventory(
        online: Bool, loaded: Bool, entry: MeshDeviceCatalog.Entry?
    ) -> Bool {
        #if os(macOS)
        online && loaded && entry?.state == "ok" && entry?.route == MeshDeviceCatalog.Route.direct.rawValue
        #else
        false
        #endif
    }

    /// Hide a project on this device only. Nothing on the machine is deleted or stopped, and
    /// other devices still show it; `removeProject` removes it from the machine instead.
    /// Pending layout saves are written, not dropped. Callers confirm discarding unsaved file
    /// tabs first.
    func hideProject(root: String) {
        hiddenRoots.insert(root)
        hiddenCountRevision += 1
        UserDefaults.standard.set(Array(hiddenRoots), forKey: Self.hiddenKey(machine.id))
        if let project = projects.first(where: { $0.projectRoot == root }) {
            forget(project)
            projects.removeAll { $0 === project }
        }
    }

    /// Show a hidden project again; it reappears with the next project refresh.
    func unhideProject(root: String) {
        guard hiddenRoots.remove(root) != nil else { return }
        hiddenCountRevision += 1
        UserDefaults.standard.set(Array(hiddenRoots), forKey: Self.hiddenKey(machine.id))
    }

    /// Keep every project, unwatched and shown as unavailable, saving what it last reported
    /// first. Returns the savers whose queued layout writes should be flushed.
    @discardableResult
    func retainAllProjects() -> [RemoteLayoutSaver] {
        saveCheckoutSnapshot()
        if let home = homeWorkspace { markUnavailable(home) }
        for project in projects { markUnavailable(project) }
        return projects.compactMap(\.remoteLayoutSaver)
    }

    /// Drop every project, returning the savers whose queued layout writes should be flushed
    /// before it disconnects. With `keepingUnsaved`, a project holding unsaved file tabs
    /// stays (unwatched, shown as unavailable) so its edits are not lost.
    @discardableResult
    func removeAllProjects(keepingUnsaved: Bool) -> [RemoteLayoutSaver] {
        var savers: [RemoteLayoutSaver] = []
        if let home = homeWorkspace {
            if keepingUnsaved, hasUnsavedTabs(home) {
                markUnavailable(home)
            } else {
                if let saver = forget(home) { savers.append(saver) }
                homeWorkspace = nil
            }
        }
        var kept: [ProjectState] = []
        for project in projects {
            if keepingUnsaved, hasUnsavedTabs(project) {
                markUnavailable(project)
                kept.append(project)
            } else if let saver = forget(project) {
                savers.append(saver)
            }
        }
        if projects.map(\.projectRoot) != kept.map(\.projectRoot) { projects = kept }
        return savers
    }

    private func hasUnsavedTabs(_ project: ProjectState) -> Bool {
        !unsavedFileNames(in: project).isEmpty
    }

    private func markUnavailable(_ project: ProjectState) {
        guard !project.isUnavailable else { return }
        project.stopWatching()
        project.isUnavailable = true
    }

    @discardableResult
    private func forget(_ project: ProjectState) -> RemoteLayoutSaver? {
        project.stopWatching()
        registry?.forgetProject(project.projectId)
        return project.remoteLayoutSaver
    }

    // MARK: - Persisted preferences

    private static func hiddenKey(_ id: UUID) -> String {
        "PurePointHiddenRemoteProjects." + id.uuidString.lowercased()
    }

    private static let userDisconnectedKey = "PurePointDisconnectedMachines"

    /// Machines the user disconnected stay disconnected across launches.
    static func isUserDisconnected(_ id: UUID) -> Bool {
        (UserDefaults.standard.stringArray(forKey: userDisconnectedKey) ?? []).contains(id.uuidString.lowercased())
    }

    private static func setUserDisconnected(_ id: UUID, _ value: Bool) {
        var ids = Set(UserDefaults.standard.stringArray(forKey: userDisconnectedKey) ?? [])
        if value { ids.insert(id.uuidString.lowercased()) } else { ids.remove(id.uuidString.lowercased()) }
        UserDefaults.standard.set(Array(ids), forKey: userDisconnectedKey)
    }
}

/// Lets the connection's sendable callback reach its machine without retaining it.
@MainActor
private final class WeakMachineState {
    weak var value: MachineState?
}
