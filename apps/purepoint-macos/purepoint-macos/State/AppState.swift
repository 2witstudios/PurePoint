#if os(macOS)
import AppKit
#else
import SwiftUI
import UIKit
#endif
import CryptoKit
import Foundation
import Observation
import os

/// Multi-project container. Holds an array of ProjectState — one per open project.
/// Provides cross-project queries and manages global daemon lifecycle.
@Observable
@MainActor
final class AppState {
    /// Local projects, in sidebar order. Remote projects belong to their machine.
    var projects: [ProjectState] = []
    /// Other computers, each with the projects its daemon has registered: SSH machines from
    /// `machines.json`, and on macOS the mesh's computers (C41).
    var machines: [MachineState] = []
    /// This computer's mesh roster (`mesh_status`), the last one the daemon answered (C41).
    var meshRoster: MeshRoster = .none
    /// The phone and tablet joins waiting for an admin, held here or announced to it (C46).
    var meshPendingDevices: [MeshDeviceJoin.Pending] = []
    /// The phone and tablet sessions open on this computer (C45, ruling 33), from SubscribeMesh.
    var meshDeviceSessions: [MeshDeviceJoin.Session] = []
    /// The SubscribeMesh entries by member (C44).
    var meshEntries: [String: MeshDeviceCatalog.Entry] = [:]
    /// Whether SubscribeMesh is delivering; false before its first snapshot and after a drop.
    var meshStreamLive = false
    /// Whether the local daemon has answered `mesh_status` since launch. Until it has, the mesh
    /// computers aren't listed, and their checkout snapshots must not be pruned.
    var meshRosterLoaded = false
    private(set) var localMachineHome: ProjectState?
    var localMachineName: String {
        #if os(macOS)
        Host.current().localizedName ?? ProcessInfo.processInfo.hostName
        #else
        "This device"
        #endif
    }
    /// Folder-backed daemon state for Point Guard, kept out of the project sidebar.
    private var pointGuardProjects: [String: ProjectState] = [:]
    /// Ownership survives project promotion and lazy workspace restoration.
    private var pointGuardFolders = Set<String>()
    /// Unknown until Pi reports its actual configured folder.
    var pointGuardRoot: String?

    private var localManagedProjects: [ProjectState] {
        projects + pointGuardProjects.values.filter { hidden in
            !projects.contains { $0.projectRoot == hidden.projectRoot }
        }
    }

    /// Every project the app follows: local, Point Guard folders, and each machine's.
    private var managedProjects: [ProjectState] {
        localManagedProjects + remoteProjects + machines.compactMap(\.homeWorkspace) + [localMachineHome].compactMap { $0 }
    }

    var remoteProjects: [ProjectState] { machines.flatMap(\.projects) }

    /// The active project's key (`ProjectKey.id`) — its root for local projects.
    var activeProjectRoot: String?

    /// The active project when it is local. Library screens (agent definitions, triggers,
    /// agent settings) talk to the local daemon only.
    #if os(macOS)
    var activeLocalProjectRoot: String? {
        guard let activeProjectRoot, !ProjectKey(id: activeProjectRoot).isRemote,
            activeProjectRoot != localMachineHome?.projectId else {
            return projects.first?.projectRoot
        }
        return activeProjectRoot
    }
    #else
    /// On iPad the library screens talk to the library machine's daemon (IPAD-012), so this is
    /// the active project's root on that machine, or that machine's first project.
    var activeLocalProjectRoot: String? {
        guard let machine = libraryMachine else { return nil }
        if let activeProjectRoot {
            let key = ProjectKey(id: activeProjectRoot)
            if key.machineId == machine.machine.id { return key.root }
        }
        return machine.projects.first?.projectRoot
    }
    #endif

    /// The project roots the library screens list and create in.
    var libraryProjectRoots: [String] {
        #if os(macOS)
        projects.map(\.projectRoot)
        #else
        libraryMachine?.projects.map(\.projectRoot) ?? []
        #endif
    }
    // ContentView starts on Dashboard before its first selection-change callback.
    var activeSidebarSelection: SidebarSelection? = .nav(.dashboard)
    /// The failure of an action the user asked for, shown briefly at the bottom of the window.
    /// Everything else that fails is only logged (`reportBackground`).
    private(set) var toast: ToastMessage?
    /// A refusal's drafted grant waiting for the admin to confirm it (ruling 17).
    var pendingMeshGrant: ToastMessage.GrantDraft?
    /// Sends an admin request and answers the daemon's reply; nil (the default) asks the local
    /// daemon. Tests set it to see what an admin action sends, and count the roster re-reads. It
    /// answers the reply line, nil when the daemon didn't answer.
    @ObservationIgnored var meshAdminSendForTesting: (@MainActor (DaemonRequest) async -> Data?)?
    /// Answers `ProjectLocations` in place of the local daemon, in tests.
    /// Receives `MirrorPublish` in place of the local daemon, in tests.
    @ObservationIgnored var mirrorPublishForTesting: (@MainActor (DaemonRequest) async -> Void)?
    @ObservationIgnored var projectLocationsForTesting: (@MainActor (String) async -> ProjectLocationsReport?)?
    @ObservationIgnored var meshAdminRefreshesForTesting = 0
    var showSettings = false
    /// The section Settings shows next; set by `openSettings(_:)`, cleared once shown.
    var requestedSettingsSection: SettingsSection?
    /// Agent ID a spawn just returned. Resolved to its workspace once the manifest lands.
    var pendingSelectAgentId: String?
    var pendingSelectWorktree: SidebarSelection?
    /// A project row's selection, moved to its project's new ID (MESH-PROJ.3); the sidebar
    /// selects it and clears it.
    var pendingSelectProjectGroup: SidebarSelection?
    /// The Publish sheet on screen, if any (MESH-PROJ.3).
    var publishProject: PublishProjectModel?
    /// The Open at <computer> sheet on screen, if any (MESH-PROJ.4).
    var openAtComputer: OpenAtComputerModel?
    /// The New worktree sheet on screen, if any: its location picker or a fetch failure
    /// (MESH-PROJ.5).
    var newWorktree: NewWorktreeModel?
    /// Workspace to select once the sidebar has it — used to restore the last session.
    var pendingSelectWorkspaceId: String?
    private var pendingWorktreeRestore: SidebarSelection?
    @ObservationIgnored private var didRestoreSidebarSelection = false
    var pendingSignalDestination: AgentSignalDestination?
    var pendingFocusAgentId: String?

    @ObservationIgnored lazy var pointGuardChat = PiChatModel()
    #if os(iOS)
    /// The iPad's mesh membership and its `pu-device/1` sessions (C45, C46); Point Guard chat rides them (C47).
    @ObservationIgnored lazy var deviceMesh: DeviceMesh = {
        let mesh = DeviceMesh()
        mesh.client = pointGuardChat
        return mesh
    }()
    #endif
    /// Each workspace root's Files/Changes panel, so a switch shows it from cache (PERF-NAV-3).
    @ObservationIgnored let workspaceFiles = WorkspaceFilesCache()
    /// Each worktree's review, so a revisit shows the last result at once (PERF-NAV-4).
    @ObservationIgnored let worktreeReviews = WorktreeReviewCache()
    #if os(macOS)
    @ObservationIgnored lazy var pointGuardService = PointGuardServiceModel()
    #endif

    #if os(macOS)
    var agentsHubState = AgentsHubState()
    var skillsState = SkillsState()
    var agentConfigState = AgentConfigState()
    var triggersState = TriggersState()
    #else
    /// The machine the library screens use when the selection names none (IPAD-012).
    var pickedLibraryMachineId: UUID?
    /// Each machine's library states, made when its library is first shown
    /// (`AppState+LibraryScope+iOS.swift`).
    @ObservationIgnored var libraryStatesByMachine: [UUID: LibraryStates] = [:]
    @ObservationIgnored lazy var noMachineLibraryStates = LibraryStates(endpoint: nil)
    #endif

    weak var registry: WorkspaceRegistry?

    /// The agent in the focused pane of the on-screen workspace, or nil.
    var focusedAgentId: String? { registry?.activeWorkspace?.focusedAgentId }

    @ObservationIgnored private let service: any WorkspaceService
    @ObservationIgnored private let startProject: @MainActor (ProjectState) -> Void
    /// Waits out how long a toast stays up; tests replace it to decide when that ends.
    @ObservationIgnored private let toastSleep: @Sendable (Duration) async throws -> Void
    @ObservationIgnored private var toastDismissTask: Task<Void, Never>?
    /// Whether `restoreProjects()` follows the local daemon's project list (off in tests).
    @ObservationIgnored let followsLocalDaemon: Bool
    #if os(macOS)
    @ObservationIgnored private var binaryWatcher: ManifestWatcher?
    #endif
    @ObservationIgnored private var machineRegistryWatcher: MachineRegistryWatcher?
    /// Wake, network path and app-activation events that make every machine reconnect or
    /// probe at once (MACH-016).
    @ObservationIgnored private var machineNetworkWatcher: MachineNetworkWatcher?
    @ObservationIgnored var meshSubscription: MeshSubscription?
    #if os(iOS)
    /// The computer the iPad's SubscribeMesh goes through (`followMeshDaemon`).
    @ObservationIgnored var meshSubscriptionMachine: UUID?
    #endif
    #if os(macOS)
    /// Follows the local daemon's registered projects, which decide this Mac's sidebar.
    @ObservationIgnored private var localProjectsSubscription: DaemonProjectsSubscription?
    /// The local daemon's projects as last reported, to tell a removal from a project
    /// whose `init` has not reached the daemon yet; nil until the first report.
    @ObservationIgnored private var lastLocalProjects: Set<String>?
    /// The local daemon confirmed once for this launch: started with the project
    /// subscription, and relied on by every project the launch opens instead of each
    /// confirming the daemon again (PERF-LAUNCH-1).
    @ObservationIgnored private var localDaemonReady: Task<Void, Error>?
    /// Each opened root's canonical path, resolved once rather than on every report.
    @ObservationIgnored private var canonicalRoots: [String: String] = [:]
    #endif
    /// The hub-side project settings (MESH-PROJ.6): the project order and each project's last
    /// location, as shown. The local daemon's SubscribeMesh stream sets it; a change made here
    /// shows at once and is put back to `daemonProjectSettings` if the daemon refuses it.
    var projectSettings = ProjectSettings()
    /// The document as the local daemon last sent it.
    @ObservationIgnored var daemonProjectSettings = ProjectSettings()
    /// This computer's daemon as the Local checkouts show it, from the live connection to it:
    /// online while the project subscription is up, "Daemon stopped" when it could not be
    /// started or is lost mid-session (stopped, crashed, restarting) until it is back. The
    /// iPad has no Local and leaves it online.
    private(set) var localDaemonHealth: CheckoutLocation.Health = .online

    /// The protocol this computer's daemon reported (`health`) while the live connection is up;
    /// nil otherwise, or until it answers. Gates project placement (C5, C7). The iPad has none.
    private(set) var localDaemonProtocol: Int?
    @ObservationIgnored private var localDaemonRevision = 0

    /// The live connection to this computer's daemon came up (true) or was lost (false).
    func noteLocalDaemonConnection(_ connected: Bool) {
        let health: CheckoutLocation.Health = connected ? .online : .unavailable("Daemon stopped")
        if localDaemonHealth != health { localDaemonHealth = health }
        localDaemonRevision += 1
        noteLocalDaemonProtocol(nil)
        guard connected else { return }
        let revision = localDaemonRevision
        Task { [weak self] in
            let response = try? await DaemonEndpoint.local.makeClient().send(.health)
            guard let self, revision == self.localDaemonRevision else { return }
            if case .healthReport(_, _, let version, _)? = response { self.noteLocalDaemonProtocol(version) }
        }
    }

    /// Records the protocol this computer's daemon reported.
    func noteLocalDaemonProtocol(_ version: Int?) {
        if localDaemonProtocol != version { localDaemonProtocol = version }
    }
    /// Whether the first local project list reopens last session's sidebar, whose agents
    /// this app suspended on quit and resumes. Projects that join later keep theirs paused.
    @ObservationIgnored private var resumesOnFirstLocalList = false

    /// Whether the launch has drawn last session's projects, or had none to draw.
    @ObservationIgnored private var lastSessionShown = false
    @ObservationIgnored private var lastSessionWaiters: [UUID: CheckedContinuation<Void, Never>] = [:]

    /// The sidebar list from before the daemon owned it; read once, then deleted.
    private static let openProjectsKey = "PurePointOpenProjects"

    /// Schedules were removed: delete the event colors the Schedule calendar saved.
    static func removeScheduleColors(from defaults: UserDefaults = .standard) {
        for key in defaults.dictionaryRepresentation().keys where key.hasPrefix("scheduleColor:") {
            defaults.removeObject(forKey: key)
        }
    }

    init(
        service: any WorkspaceService = DaemonWorkspaceService(),
        startProject: @escaping @MainActor (ProjectState) -> Void = { $0.startWatching() },
        followsLocalDaemon: Bool = true,
        toastSleep: @escaping @Sendable (Duration) async throws -> Void = { try await Task.sleep(for: $0) }
    ) {
        self.service = service
        self.startProject = startProject
        self.followsLocalDaemon = followsLocalDaemon
        self.toastSleep = toastSleep
        #if os(iOS)
        installLifecycleHooks()
        #endif
    }

    var isLoaded: Bool { !projects.isEmpty }

    /// Advances when a signal becomes current or stale with no new status packet — the only
    /// time the sidebar has to redraw for the clock. Every other second it stays put, so the
    /// 1 s signal tick does not rebuild the sidebar.
    var signalClock = Date()
    /// When `updateAgentSignals` last looked at the clock.
    @ObservationIgnored private var lastSignalTick = Date()
    /// Each agent's notification identity, kept so a tick does not hash every agent again.
    @ObservationIgnored private var signalIdentities: [SignalIdentityKey: String] = [:]

    private struct SignalIdentityKey: Hashable {
        let projectID: String
        let worktreeID: String?
        let agentID: String
    }
    @ObservationIgnored private lazy var signalNotifications = AgentSignalNotifications.shared

    var signalRoutingTargets: [AgentSignalRouting.Target] {
        guard let registry else { return [] }
        return registry.workspacesByProject.flatMap { projectID, workspaces in
            workspaces.enumerated().flatMap { ordinal, workspace in
                workspace.surfaces.map { entry in
                    AgentSignalRouting.Target(projectID: projectID, worktreeID: workspace.container.worktreeId,
                        workspaceID: workspace.id, agentID: entry.surface.content.agentId,
                        leafID: entry.leafId, surfaceID: entry.surface.id, workspaceOrdinal: ordinal)
                }
            }
        }
    }

    private var visibleSignalWorkspaceID: String? {
        switch activeSidebarSelection {
        case .workspace(let id): return id
        case .nav(.dashboard) where registry?.activeWorkspace?.isPointGuard == true:
            return registry?.activeWorkspaceId
        default: return nil
        }
    }

    private func signalIdentity(projectID: String, worktreeID: String?, agentID: String) -> String {
        let data = (try? JSONEncoder().encode([projectID, worktreeID, agentID])) ?? Data()
        return SHA256.hash(data: data).map { String(format: "%02x", $0) }.joined()
    }

    func updateAgentSignals() {
        let now = Date()
        let projects = managedProjects
        let signals = projects.flatMap { $0.allAgents.compactMap(\.signal) }
        if AgentSignalClock.crossesDeadline(signals, after: lastSignalTick, upTo: now) {
            signalClock = now
        }
        lastSignalTick = now
        var foreground: String?
        let targets = signalRoutingTargets
        var identities: [SignalIdentityKey: String] = [:]
        let agents = projects.flatMap { project in
            project.allAgents.map { agent -> AgentSignalAlertPolicy.Agent in
                let worktreeID = project.worktreeId(forAgentId: agent.id)
                let key = SignalIdentityKey(projectID: project.projectId, worktreeID: worktreeID, agentID: agent.id)
                let identity = signalIdentities[key]
                    ?? self.signalIdentity(projectID: project.projectId, worktreeID: worktreeID, agentID: agent.id)
                identities[key] = identity
                let presentation = agent.signalPresentation(available: !project.isUnavailable, now: now)
                let destination = agent.signal.flatMap { signal -> AgentSignalDestination? in
                    guard let event = presentation.eventID else { return nil }
                    let destination = AgentSignalDestination(projectID: project.projectId, worktreeID: worktreeID,
                        agentID: agent.id, launchID: signal.identity.launch_id, generation: signal.identity.generation,
                        nativeSessionID: signal.identity.native_session_id, eventID: event)
                    return destination.matches(signal, now: now)
                        && AgentSignalRouting.target(for: destination, among: targets) != nil ? destination : nil
                }
                if let destination, let target = AgentSignalRouting.target(for: destination, among: targets),
                    target.workspaceID == visibleSignalWorkspaceID,
                    AgentSignalPresence.isVisible(appActive: NSApplication.shared.isActive,
                        keyWindow: NSApplication.shared.keyWindow != nil, settingsVisible: showSettings,
                        selectedWorkspaceID: visibleSignalWorkspaceID, activeWorkspaceID: registry?.activeWorkspaceId,
                        focusedAgentID: focusedAgentId, activeProjectID: activeProjectRoot, destination: destination) {
                    foreground = identity
                }
                return .init(identity: identity, launch: agent.signal?.identity.launch_id ?? "",
                    presentation: presentation, qualificationKey: agent.signal?.qualificationKey,
                    macOSActionable: agent.signal?.pending_attention.contains {
                        $0.event_id == presentation.eventID && $0.actionability?.macos == true
                    } ?? false, destination: destination)
            }
        }
        signalIdentities = identities
        #if os(iOS)
        signalNotifications.pushCovers = { [weak self] agent in
            guard let projectID = agent.destination?.projectID,
                let machineID = self?.managedProjects.first(where: { $0.projectId == projectID })?.endpoint.machineId
            else { return false }
            return PushRegistrar.shared.covers(machineID: machineID)
        }
        #endif
        signalNotifications.open = { [weak self] notification in
            guard let self, let destination = notification.destination,
                let project = self.managedProjects.first(where: { $0.projectId == destination.projectID }),
                let agent = project.agent(byId: destination.agentID),
                destination.matches(agent.signal), agent.status.isAlive, !agent.suspended, !project.isUnavailable,
                AgentSignalRouting.target(for: destination, among: self.signalRoutingTargets) != nil
            else { return false }
            guard let response = try? await project.client.send(.status(projectRoot: project.projectRoot)),
                case .statusReport(let worktrees, let roots) = response else { return false }
            let current: AgentSignalSnapshot?
            if let worktreeID = destination.worktreeID {
                let matching = worktrees.filter { $0.id == worktreeID }
                guard matching.count == 1 else { return false }
                guard let entry = matching[0].agents[destination.agentID], entry.status.isAlive,
                    entry.suspended != true else { return false }
                current = entry.signal
            } else {
                let matching = roots.filter { $0.id == destination.agentID }
                guard matching.count == 1 else { return false }
                guard matching[0].status == "running", !matching[0].suspended else { return false }
                current = matching[0].signal
            }
            guard destination.matches(current),
                self.managedProjects.contains(where: { $0 === project }), !project.isUnavailable,
                AgentSignalRouting.target(for: destination, among: self.signalRoutingTargets) != nil else { return false }
            project.refresh()
            self.pendingSignalDestination = destination
            NSApplication.shared.activate(ignoringOtherApps: true)
            return true
        }
        signalNotifications.update(agents, foregroundIdentity: foreground)
    }

    // MARK: - Project Management

    /// Open a project on this Mac. iOS has no local machine: every iPad project is
    /// machine-backed and arrives through its `MachineState`, so a local root never opens.
    /// `lastSession`: the project as the last session left it on disk, shown until the daemon
    /// reports it (PERF-LAUNCH-1).
    func openProject(
        _ root: String, resumingSuspendedAgents: Bool = true, registration: DaemonRequest? = nil,
        fromRegistry: Bool = false, lastSession: LaunchSnapshot.Project? = nil
    ) {
        #if os(macOS)
        guard !projects.contains(where: { $0.projectRoot == root }) else { return }

        let reused = pointGuardProjects.removeValue(forKey: root)
        let project = reused ?? ProjectState(projectRoot: root, service: service, registry: registry)
        project.appState = self
        if !fromRegistry {
            project.registrationRequest = registration ?? .reopenProject(projectRoot: root)
            project.isRegistering = true
        } else {
            // The launch confirms the daemon once for every project in its registry.
            project.confirmedDaemon = localDaemonReady
        }
        if !resumingSuspendedAgents { project.keepsSuspendedAgentsOnNextOpen = true }
        // A Point Guard folder already open is current; only a new project is drawn from disk.
        if reused == nil, let lastSession {
            project.showProvisional(lastSession.snapshot, layout: lastSession.layout)
        }
        projects.append(project)
        startProject(project)
        initializeActiveProjectIfNeeded(root: root)

        startBinaryWatcherIfNeeded()

        persistOpenProjects()
        #endif
    }

    /// Returns true when the root is no longer managed and its local files can be discarded.
    @discardableResult
    func closeProject(_ root: String) -> Bool {
        let key = ProjectKey(id: root)
        if key.isRemote {
            // Removing a remote project only hides it here; nothing on the machine changes.
            guard let machine = machines.first(where: { $0.machine.id == key.machineId }) else { return false }
            machine.hideProject(root: key.root)
            if activeProjectRoot == root { activeProjectRoot = projects.first?.projectRoot }
            return false
        }
        guard let index = projects.firstIndex(where: { $0.projectRoot == root }) else { return false }
        let project = projects.remove(at: index)
        if isPointGuardFolder(root) {
            pointGuardFolders.insert(root)
            pointGuardProjects[root] = project
        } else {
            project.stopWatching()
            registry?.forgetProject(root)
        }
        if activeProjectRoot == root {
            activeProjectRoot = projects.first?.projectRoot
        }
        persistOpenProjects()
        return projectState(forRoot: root) == nil
    }

    /// Whether Point Guard uses this local folder independently of the sidebar.
    func isPointGuardFolder(_ root: String) -> Bool {
        root == pointGuardRoot || pointGuardFolders.contains(root)
            || registry?.workspacesByProject[root]?.contains(where: \.isPointGuard) == true
    }

    /// Remove the project from the owning daemon and close its sidebar entry.
    func removeProject(_ project: ProjectState) async throws {
        if project.isRemote {
            guard let machine = machine(for: project) else { return }
            try await machine.removeProject(root: project.key.root, suspendAgents: true)
            if activeProjectRoot == project.projectId { activeProjectRoot = projects.first?.projectRoot }
            return
        }
        let root = project.projectRoot
        try await DaemonEndpoint.local.makeClient().removeProject(
            root: Self.canonicalPath(root), suspendAgents: true, daemonName: "The daemon")
        closeProject(root)
    }

    /// Whether a path is too broad to open as a project: `/`, `$HOME`, or an ancestor
    /// of `$HOME`. Mirrors the daemon's `is_too_broad_project_root` validation so the
    /// app doesn't attempt to open roots the daemon will reject.
    func isTooBroadProjectRoot(_ path: String) -> Bool {
        let url = URL(fileURLWithPath: path)
        let canonical = url.resolvingSymlinksInPath().standardizedFileURL.path
        // Filesystem root
        if canonical == "/" { return true }
        // $HOME or an ancestor of $HOME
        if let home = ProcessInfo.processInfo.environment["HOME"] {
            let homeCanonical = URL(fileURLWithPath: home)
                .resolvingSymlinksInPath().standardizedFileURL.path
            if homeCanonical.hasPrefix(canonical + "/") || homeCanonical == canonical {
                return true
            }
        }
        return false
    }

    /// Open the projects this Mac shows. With a root (`--project-root`) only that one; otherwise
    /// the local daemon's registered projects, followed from then on, so a project added or
    /// removed on any device, or with `pu projects`, is added or removed here too.
    func restoreProjects(projectRoot: String? = nil) {
        // The list saved before the daemon owned it is opened once, which registers each
        // project with the daemon, and then deleted.
        let paths = projectRoot.map { [$0] }
            ?? UserDefaults.standard.stringArray(forKey: Self.openProjectsKey) ?? []
        // Opening projects persists current state, so snapshot the saved lists first.
        let savedPointGuardFolders = UserDefaults.standard.stringArray(forKey: "PurePointPointGuardFolders") ?? []
        pointGuardFolders.formUnion(savedPointGuardFolders)
        var notImported: [String] = []
        for path in paths {
            guard projectRoot != nil || FileManager.default.fileExists(atPath: path) else {
                // On a volume that is not mounted yet: try again next launch.
                notImported.append(path)
                continue
            }
            guard !isTooBroadProjectRoot(path) else { continue }
            openProject(path, registration: projectRoot == nil ? .initProject(projectRoot: path) : nil)
        }
        // The first list reopens last session's sidebar, unless that came from the legacy list.
        resumesOnFirstLocalList = paths.count == notImported.count
        if projectRoot == nil {
            if notImported.isEmpty {
                UserDefaults.standard.removeObject(forKey: Self.openProjectsKey)
            } else {
                UserDefaults.standard.set(notImported, forKey: Self.openProjectsKey)
            }
        }
        for root in savedPointGuardFolders {
            guard FileManager.default.fileExists(atPath: root) else { continue }
            guard !isTooBroadProjectRoot(root) else { continue }
            ensurePointGuardProject(root: root)
        }
        #if os(macOS)
        if projectRoot == nil, followsLocalDaemon {
            followLocalProjects()
            showLastSessionFromDisk()
        } else {
            markLastSessionShown()
        }
        #else
        markLastSessionShown()
        #endif
        // Workspace layouts load lazily in WorkspaceRegistry.reconcile, on the first
        // manifest read for each project.
    }

    #if os(macOS)
    private func followLocalProjects() {
        guard localProjectsSubscription == nil else { return }
        let subscription = DaemonProjectsSubscription(client: DaemonEndpoint.local.makeClient())
        localProjectsSubscription = subscription
        // The daemon holds the project list, so it runs even before any project opens.
        let ready = Task { try await DaemonLifecycle.ensureDaemon() }
        localDaemonReady = ready
        Task { [weak self] in
            do {
                try await ready.value
            } catch {
                // The Local checkouts grey with the reason until the daemon answers (MESH-TREE.1).
                self?.noteLocalDaemonConnection(false)
            }
            // Home is discovered alongside the project list, not before it (PERF-LAUNCH-1).
            Task { [weak self] in _ = try? await self?.discoverLocalMachineHome() }
            await subscription.start(
                onChange: { [weak self] roots, identities in self?.applyLocalProjects(roots, identities: identities) },
                onConnection: { [weak self] connected in self?.noteLocalDaemonConnection(connected) })
        }
    }

    /// Read last session's projects from disk off the main thread and draw them, so the
    /// sidebar and last workspace appear before the daemon answers (PERF-LAUNCH-1).
    private func showLastSessionFromDisk() {
        let registryPath = LaunchSnapshot.localRegistryPath
        Task { [weak self] in
            let launch = await Task.detached(priority: .userInitiated) {
                LaunchSnapshot.read(registryPath: registryPath, isTooBroad: { _ in false })
            }.value
            self?.showLastSession(launch)
        }
    }

    /// Open last session's projects as it left them, in the daemon's order. Each stays
    /// provisional until the daemon reports it; the daemon's project list then confirms
    /// these same rows (or closes one it no longer has) without reopening or reordering
    /// them. Does nothing once the daemon has reported its projects: those are current.
    func showLastSession(_ launch: [LaunchSnapshot.Project]) {
        defer { markLastSessionShown() }
        guard lastLocalProjects == nil else { return }
        let open = Set(projects.map { canonicalRoot(of: $0.projectRoot) })
        for project in launch where !open.contains(project.root) && !isTooBroadProjectRoot(project.root) {
            let owner = pointGuardProjects.keys.first { canonicalRoot(of: $0) == project.root }
            openProject(
                owner ?? project.root, resumingSuspendedAgents: resumesOnFirstLocalList, fromRegistry: true,
                lastSession: project)
        }
        sortLocalProjects(by: launch.map(\.root))
    }
    #endif

    /// Returns once the launch has drawn last session's sidebar and workspace (PERF-LAUNCH-1),
    /// so work that can wait, like verifying the bundle for Point Guard, starts after it.
    /// Returns early when the waiting task is cancelled.
    func untilLastSessionShown() async {
        guard !lastSessionShown else { return }
        let id = UUID()
        await withTaskCancellationHandler {
            await withCheckedContinuation { continuation in
                if lastSessionShown || Task.isCancelled {
                    continuation.resume()
                } else {
                    lastSessionWaiters[id] = continuation
                }
            }
        } onCancel: {
            Task { @MainActor in self.lastSessionWaiters.removeValue(forKey: id)?.resume() }
        }
    }

    private func markLastSessionShown() {
        guard !lastSessionShown else { return }
        lastSessionShown = true
        let waiters = lastSessionWaiters.values
        lastSessionWaiters = [:]
        for waiter in waiters { waiter.resume() }
    }

    #if os(macOS)
    func discoverLocalMachineHome() async throws -> ProjectState {
        let info = try await DaemonEndpoint.local.makeClient().machineHome()
        if let current = localMachineHome, current.projectRoot == info.scope {
            current.homeInfo = info
            return current
        }
        if let old = localMachineHome {
            old.stopWatching()
            registry?.forgetProject(old.projectId)
        }
        let workspace = ProjectState(projectRoot: info.scope, service: service, registry: registry)
        workspace.homeInfo = info
        workspace.appState = self
        localMachineHome = workspace
        workspace.startWatching()
        return workspace
    }
    #endif

    /// Match the sidebar to the owning daemon's authoritative registry.
    func applyLocalProjects(_ roots: [String], identities: [String: ProjectIdentity]? = nil) {
        #if os(macOS)
        let registered = Set(roots)
        for project in projects {
            if registered.contains(canonicalRoot(of: project.projectRoot)) {
                project.isRegistering = false
            } else if !project.isRegistering {
                closeProject(project.projectRoot)
            }
        }
        let open = Set(projects.map { canonicalRoot(of: $0.projectRoot) })
        let resuming = resumesOnFirstLocalList
        resumesOnFirstLocalList = false
        for root in roots where !open.contains(root) {
            guard FileManager.default.fileExists(atPath: root), !isTooBroadProjectRoot(root) else { continue }
            let owner = pointGuardProjects.keys.first { canonicalRoot(of: $0) == root }
            openProject(owner ?? root, resumingSuspendedAgents: resuming, fromRegistry: true)
        }
        // The daemon's list is in its saved order. Projects are shown in this client's order by
        // project ID (the hub-side `projectSettings.order`), which starts from this one.
        sortLocalProjects(by: roots)
        lastLocalProjects = registered
        // An identity-aware push (MESH-PROJ.1) carries each root's git identity; an older one names roots only,
        // and the inventory (which then has none either) is read in case it does.
        if let identities {
            applyLocalIdentities(identities)
        } else if localProjectsSubscription != nil {
            // Only while following the daemon: a list applied any other way has no daemon to ask.
            Task { [weak self] in await self?.refreshLocalIdentities() }
        }
        #endif
    }

    #if os(macOS)
    /// Reads each local project's git identity (MESH-PROJ.1) from the local daemon.
    func refreshLocalIdentities() async {
        guard case .inventory(let report)? = try? await DaemonEndpoint.local.makeClient().send(.inventory(kind: "projects")),
            report.projectRoot == nil
        else { return }
        applyLocalIdentities(report.identitiesByRoot)
    }
    #endif

    /// Gives each local project the identity the daemon reported for its (canonical) root. A
    /// root the report leaves out keeps its last-known identity.
    func applyLocalIdentities(_ identities: [String: ProjectIdentity]) {
        for project in projects {
            #if os(macOS)
            let root = canonicalRoot(of: project.projectRoot)
            #else
            let root = project.projectRoot
            #endif
            guard let identity = identities[root] ?? identities[project.projectRoot] else { continue }
            project.applyIdentity(identity)
        }
    }

    // MARK: - Projects by project ID (RF-6)

    /// Every checkout this app shows, where it lives: local projects, then each computer's.
    /// The Local ones carry this computer's daemon health, so a stopped daemon shows them
    /// unreachable ("Daemon stopped") here as in the sidebar.
    var projectCheckouts: [ProjectCheckout] {
        var local = CheckoutLocation.local(name: localMachineName)
        local.health = localDaemonHealth
        return projects.map { ProjectCheckout(project: $0, location: local) }
            + machines.flatMap { machine in
                let location = CheckoutLocation.machine(machine)
                return machine.projects.map { ProjectCheckout(project: $0, location: location) }
            }
    }

    /// The sidebar's projects, one per project ID, in the hub-side order (MESH-PROJ.6).
    var projectGroups: [ProjectGroup] {
        ProjectGrouping.groups(projectCheckouts, order: projectSettings.order)
    }

    /// The project a group row stands for, by its project ID.
    func projectGroup(id: String) -> ProjectGroup? {
        projectGroups.first { $0.id == id }
    }

    /// Move a whole project, every checkout with it, to `index` among the projects. The order
    /// is the hub-side one (MESH-PROJ.6), so every client of the mesh shows it.
    func moveProjectGroup(_ groupId: String, to index: Int) {
        guard let next = ProjectGroupOrder.moving(groupId, to: index, in: projectGroups, saved: projectSettings.order)
        else { return }
        updateProjectSettings(.order(next))
    }

    /// Move a whole project to just before another (nil: to the end), as a drop places it.
    /// Works from the full list, so a drop made while the location filter hides some
    /// projects keeps the hidden ones where they were.
    func moveProjectGroup(_ groupId: String, before target: String?) {
        let others = projectGroups.map(\.id).filter { $0 != groupId }
        moveProjectGroup(groupId, to: target.flatMap { others.firstIndex(of: $0) } ?? others.count)
    }

    /// Move a whole project one place up (`step` -1) or down (+1) among the projects `shown`,
    /// past the neighbour there; projects the location filter hides keep their places.
    func moveProjectGroup(_ groupId: String, step: Int, among shown: [String]) {
        guard let target = ProjectGrouping.stepTarget(groupId, step: step, shown: shown, all: projectGroups.map(\.id))
        else { return }
        moveProjectGroup(groupId, before: target.before)
    }

    /// Project IDs that changed under the user's eyes, old to new, for the sidebar to carry
    /// each old project row's expansion over to the new one (`SidebarExpansionStore`).
    @ObservationIgnored private(set) var projectGroupRenames: [String: String] = [:]

    /// A checkout's project ID changed from `old` to `new`: a repository published (`l-` to
    /// `p-`), its identity reported for the first time (its key to its ID), or `origin`
    /// changed. Once no checkout is left in `old`, its UI state moves with the checkout:
    /// - the saved order: `new` takes `old`'s slot, unless `new` already has one (it then
    ///   joined a project already placed, and `old` is dropped);
    /// - the project row's expansion, unless `new` was already on screen (it keeps its own);
    /// - a project row selection pinned to it.
    /// Checkout rows are keyed by checkout, so they keep their state on their own. Idempotent,
    /// and a no-op when `old == new`.
    func migrateProjectGroup(from old: String, to new: String) {
        guard old != new else { return }
        let groupKeys = projectCheckouts.map(\.project.groupKey)
        guard !groupKeys.contains(old) else { return }
        // `new` is live again: a rename away from it is stale.
        projectGroupRenames.removeValue(forKey: new)
        if let order = ProjectGroupOrder.renaming(old, to: new, in: projectSettings.order) {
            updateProjectSettings(.order(order))
        }
        // Another checkout already in `new` means its row was on screen with its own state.
        if groupKeys.filter({ $0 == new }).count <= 1 {
            projectGroupRenames[old] = new
        }
        if case .projectGroup(old, let checkout) = activeSidebarSelection {
            let moved = SidebarSelection.projectGroup(new, checkout: checkout)
            activeSidebarSelection = moved
            pendingSelectProjectGroup = moved
        }
    }

    /// Opens the Publish sheet for a checkout with no remote (MESH-PROJ.3).
    func beginPublish(_ project: ProjectState) {
        let computer = project.isRemote ? SidebarMenus.machineName(of: project) : localMachineName
        let model = PublishProjectModel(
            projectName: project.projectName,
            root: project.isRemote ? project.key.root : Self.canonicalPath(project.projectRoot),
            computerName: computer, currentBranch: project.identity?.currentBranch)
        model.project = project
        publishProject = model
    }

    /// Publishes through the checkout's own daemon. On success the checkout takes its new
    /// identity at once, so it joins its project without waiting for the registry push, and the
    /// sheet closes; on failure the sheet stays open with the reason.
    /// `send` replaces the checkout's daemon in tests.
    func confirmPublish(
        _ model: PublishProjectModel, send: ((DaemonRequest) async throws -> DaemonResponse)? = nil
    ) async {
        guard let project = model.project else { return }
        let client = project.client
        let identity = await model.publish(send: send ?? { try await client.send($0) })
        guard let identity else { return }
        applyPublished(identity, to: project)
        if publishProject === model { publishProject = nil }
    }

    // MARK: - Open at <computer> (MESH-PROJ.4)

    /// The computers a project can be cloned onto, as checkout locations: this Mac while its
    /// daemon answers (an iPad has no local daemon), and every computer connected with a running
    /// daemon and its live inventory; each only when its daemon speaks project placement
    /// (protocol `DaemonProtocol.projectPlacementProtocol` or later, C5 Rev 2.1). An unknown
    /// protocol is not offered.
    var openAtComputers: [CheckoutLocation] {
        var computers: [CheckoutLocation] = []
        #if os(macOS)
        if DaemonProtocol.speaksProjectPlacement(localDaemonProtocol) {
            var local = CheckoutLocation.local(name: localMachineName)
            local.health = localDaemonHealth
            computers.append(local)
        }
        #endif
        computers += machines.filter { DaemonProtocol.speaksProjectPlacement($0.daemonProtocol) }
            .map(CheckoutLocation.machine)
        return computers.filter(\.isReachable)
    }

    /// The exact commit a new top-level worktree at `checkout` starts at when the checkout is on a
    /// mesh computer (MESH-BRIDGE R2): that daemon takes the app as a peer, which must pin it. As
    /// `pu spawn --at` does, it is this computer's checkout's HEAD, else (no checkout here) that
    /// checkout's own HEAD. Nil on this computer or an SSH one, or with no HEAD to name.
    func pinnedBaseCommit(at checkout: ProjectState) -> String? {
        pinSource(at: checkout)?.commit
    }

    /// Before a launch pinned to this computer's commit, puts it in the hub's mirror (MESH-MIRROR),
    /// as `pu spawn --at` does, unless the checkout's branch is known to be on its upstream (nothing
    /// ahead). Best effort: without a hub (`MIRROR_UNAVAILABLE`) or on any error the launch goes
    /// on, and a target that can't get the commit says `SOURCE_UNAVAILABLE`.
    func publishPinnedBase(at checkout: ProjectState) async {
        guard let source = pinSource(at: checkout), let root = source.publishFrom else { return }
        let request = DaemonRequest.mirrorPublish(projectRoot: root, commit: source.commit)
        if let send = mirrorPublishForTesting {
            await send(request)
            return
        }
        #if os(macOS)
        _ = try? await DaemonEndpoint.local.makeClient().sendRaw(request)
        #endif
    }

    private func pinSource(at checkout: ProjectState) -> (commit: String, publishFrom: String?)? {
        let group = projectGroup(containing: checkout)
        let location = group?.checkouts.first { $0.project === checkout }?.location
        guard let machineId = location.map(\.machineId) ?? checkout.endpoint.machineId,
            machines.first(where: { $0.machine.id == machineId })?.machine.isMesh == true
        else { return nil }
        if let here = group?.checkouts.first(where: { $0.location.isLocal })?.project,
            let head = here.identity?.head, WorktreeLocationPicker.isFullCommit(head)
        {
            let pushed = (here.identity?.upstream).map { $0.ahead == 0 && !$0.gone } ?? false
            return (head, pushed ? nil : here.projectRoot)
        }
        guard let own = checkout.identity?.head, WorktreeLocationPicker.isFullCommit(own) else { return nil }
        return (own, nil)
    }

    /// Whether a new worktree at `checkout` fetches its base first: it has a remote and its own
    /// daemon speaks protocol 24 (C6, C7).
    func fetchesBase(at checkout: ProjectState) -> Bool {
        let location = projectGroup(containing: checkout)?.checkouts.first { $0.project === checkout }?.location
        let machineId = location.map(\.machineId) ?? checkout.endpoint.machineId
        return WorktreeLocationPicker.fetchesBase(
            checkout.identity, speaksProjectPlacement: speaksProjectPlacement(machineId))
    }

    /// Whether the daemon that clones onto `machineId` (nil: Local) speaks project placement:
    /// `suggest_clone_dir`, `clone_project` and `cancel_clone` go only to one that does.
    func speaksProjectPlacement(_ machineId: UUID?) -> Bool {
        guard let machineId else { return DaemonProtocol.speaksProjectPlacement(localDaemonProtocol) }
        return DaemonProtocol.speaksProjectPlacement(machines.first { $0.machine.id == machineId }?.daemonProtocol)
    }

    /// Opens the sheet to clone `group` onto the computer `machineId` names (nil: Local). With
    /// `startsAtOnce` (a spawn the palette sent there) the clone starts into the suggested folder
    /// without waiting for Open, and `then` runs on the new checkout once it is in.
    /// `suggest` and `stream` replace the computer's daemon in tests.
    func beginOpenAt(
        _ group: ProjectGroup, machineId: UUID?, startsAtOnce: Bool = false,
        suggest: ((DaemonRequest) async throws -> DaemonResponse)? = nil,
        stream: ((DaemonRequest) -> AsyncThrowingStream<DaemonResponse, any Error>)? = nil,
        refresh: (() async -> Void)? = nil,
        then: ((ProjectState) -> Void)? = nil
    ) {
        guard let remoteURL = group.cloneRemoteURL,
            let location = group.openAtLocations(among: openAtComputers).first(where: { $0.machineId == machineId })
        else { return }
        let model = OpenAtComputerModel(
            projectName: group.name, groupId: group.id, remoteURL: remoteURL, machineId: machineId,
            computerName: location.name)
        model.then = then
        openAtComputer = model
        let client = openAtClient(machineId)
        Task {
            await model.loadSuggestion(send: suggest ?? { try await client.send($0) })
            if startsAtOnce, model.canOpen { await self.confirmOpenAt(model, stream: stream, refresh: refresh) }
        }
    }

    /// The daemon that clones onto `machineId` (nil: Local).
    private func openAtClient(_ machineId: UUID?) -> DaemonClient {
        machineId.map { DaemonEndpoint.machine($0).makeClient() } ?? DaemonEndpoint.local.makeClient()
    }

    /// Clones through the chosen computer's daemon. On success the clone, which that daemon
    /// registered, is read in at once and takes its identity, so it shows as another checkout of
    /// the same project; the project row is selected, pinned to it, and the sheet closes. On a
    /// failure the sheet stays open with the reason; on Cancel it closes. `stream` and `refresh`
    /// replace the daemon in tests: `refresh` reads the computer's projects again.
    func confirmOpenAt(
        _ model: OpenAtComputerModel,
        stream: ((DaemonRequest) -> AsyncThrowingStream<DaemonResponse, any Error>)? = nil,
        refresh: (() async -> Void)? = nil
    ) async {
        guard speaksProjectPlacement(model.machineId) else {
            model.refuseOutdatedDaemon()
            return
        }
        let client = openAtClient(model.machineId)
        let result = await model.clone(stream: stream ?? { client.responses(for: $0) })
        guard let result else {
            if model.wasCancelled, openAtComputer === model { openAtComputer = nil }
            return
        }
        await applyCloned(root: result.root, identity: result.identity, model: model, refresh: refresh)
        if openAtComputer === model { openAtComputer = nil }
    }

    /// Cancel on the sheet: asks the daemon to stop a clone in flight (`cancel_clone`, on its own
    /// connection). Its `ok` only means the cancel was sent (C5 Rev 2.1): the sheet says
    /// "Cancelling…" and stays until the clone itself answers, closing silently on `CANCELLED`, or
    /// joining the project as usual if the clone finished first. With nothing in flight, closes it.
    func cancelOpenAt(_ model: OpenAtComputerModel, send: ((DaemonRequest) async throws -> DaemonResponse)? = nil) async {
        guard model.isCloning else {
            if openAtComputer === model { openAtComputer = nil }
            return
        }
        // Only a daemon that speaks placement is sent `cancel_clone`. One that no longer reports it
        // (it restarted) ends the clone's own stream, which closes or fails the sheet.
        guard speaksProjectPlacement(model.machineId) else { return }
        let client = openAtClient(model.machineId)
        await model.cancel(send: send ?? { try await client.send($0) })
    }

    /// The clone the daemon registered: read its computer's projects so it appears now, give it
    /// the identity the clone reported, and select the project row pinned to it. Order and
    /// expansion are the project's own and stay as they were.
    private func applyCloned(
        root: String, identity: ProjectIdentity, model: OpenAtComputerModel, refresh: (() async -> Void)?
    ) async {
        let machine = model.machineId.flatMap { id in machines.first { $0.machine.id == id } }
        if let refresh {
            await refresh()
        } else if let machine {
            await machine.refreshProjects()
        } else {
            openProject(root, resumingSuspendedAgents: false, fromRegistry: true)
        }
        let checkout =
            machine.flatMap { machine in machine.projects.first { $0.key.root == root } }
            ?? (model.machineId == nil ? projects.first { $0.projectRoot == root } : nil)
        guard let checkout else { return }
        checkout.applyIdentity(identity)
        let selection = SidebarSelection.projectGroup(checkout.groupKey, checkout: checkout.projectId)
        updateActiveProject(for: selection)
        pendingSelectProjectGroup = selection
        model.then?(checkout)
    }

    /// A publish result's identity, applied to its checkout.
    func applyPublished(_ identity: ProjectIdentity, to project: ProjectState) {
        project.applyIdentity(identity)
    }

    #if os(macOS)
    private func sortLocalProjects(by roots: [String]) {
        let ordered = ProjectOrder.sorted(projects, by: roots, root: { self.canonicalRoot(of: $0.projectRoot) })
        if ordered.map(\.projectRoot) != projects.map(\.projectRoot) { projects = ordered }
    }
    #endif

    #if os(macOS)
    private func canonicalRoot(of root: String) -> String {
        if let known = canonicalRoots[root] { return known }
        guard let resolved = Self.resolvedPath(root) else {
            // Not resolvable yet (an unmounted volume): try again on the next report.
            return root
        }
        canonicalRoots[root] = resolved
        return resolved
    }
    #endif

    /// Until the local daemon first reports its projects, a saved workspace selection may
    /// belong to one that has not opened yet.
    private var awaitingLocalProjects: Bool {
        #if os(macOS)
        localProjectsSubscription != nil && lastLocalProjects == nil
        #else
        false
        #endif
    }

    /// The machine a remote project lives on; nil for a local one.
    func machine(for project: ProjectState) -> MachineState? {
        machines.first { $0.machine.id == project.key.machineId }
    }

    /// The path with symlinks resolved, as the daemon's `canonicalize` reports it (unlike
    /// `URL.resolvingSymlinksInPath`, which drops `/private`).
    nonisolated static func canonicalPath(_ path: String) -> String {
        resolvedPath(path) ?? path
    }

    /// The path with symlinks resolved, or nil when it does not resolve (yet).
    nonisolated private static func resolvedPath(_ path: String) -> String? {
        guard let resolved = realpath(path, nil) else { return nil }
        defer { free(resolved) }
        return String(cString: resolved)
    }

    // MARK: - New worktree location (MESH-PROJ.5)

    /// The project `checkout` is a checkout of.
    func projectGroup(containing checkout: ProjectState) -> ProjectGroup? {
        projectGroups.first { group in group.checkouts.contains { $0.project === checkout } }
    }

    // MARK: - Spawn location (MESH-FOUNDATION)

    /// The palette's Location for work started from `checkout`: every computer holding the project,
    /// or able to clone it, starting on `checkout`'s own computer. Nil for a computer's own row,
    /// whose work runs there.
    func spawnLocationChoice(for checkout: ProjectState) -> SpawnLocationChoice? {
        guard !checkout.isMachineHome, let group = projectGroup(containing: checkout) else { return nil }
        let options = WorktreeLocationPicker.spawnLocations(
            for: group, computers: openAtComputers, preferring: checkout.projectId)
        guard !options.isEmpty else { return nil }
        let choice = SpawnLocationChoice(
            projectId: group.id, options: options,
            selectedId: WorktreeLocationPicker.defaultLocation(
                options, from: checkout.projectId,
                stored: pickerLocation(stored: projectSettings.lastLocations[group.id])))
        if let local = group.checkouts.first(where: { $0.location.isLocal }) {
            let root = local.project.projectRoot
            Task { [weak self, weak choice] in
                guard let self, let report = await self.projectLocations(projectRoot: root), let choice else { return }
                choice.update(WorktreeLocationPicker.applying(
                    report, to: choice.options, forSpawn: true, reportKey: self.locationReportKey))
            }
        }
        return choice
    }

    /// The palette's answer, started on the computer `location` chose: there on `checkout` itself
    /// (with the palette's selection), on that computer's checkout of the project (at its root), or,
    /// when it has none, once the project has been cloned there. A Child Worktree, and anything
    /// else that is not a spawn, stays with `checkout`.
    func handlePaletteResult(
        _ result: CommandPaletteResult, from checkout: ProjectState, at location: SpawnLocationChoice?,
        selection: SidebarSelection?, parentWorktreeId: String?, hub: AgentsHubState
    ) {
        guard let location, let chosen = location.selected, result.startsAtLocation else {
            checkout.handlePaletteResult(result, selection: selection, parentWorktreeId: parentWorktreeId, hub: hub)
            return
        }
        updateProjectSettings(.lastLocation(projectId: location.projectId, location: storedLocation(of: chosen.id)))
        if chosen.checkoutId == checkout.projectId {
            checkout.handlePaletteResult(result, selection: selection, parentWorktreeId: parentWorktreeId, hub: hub)
        } else if let id = chosen.checkoutId {
            projectState(forId: id)?.handlePaletteResult(result, selection: nil, parentWorktreeId: nil, hub: hub)
        } else if let group = projectGroups.first(where: { $0.id == location.projectId }) {
            beginOpenAt(group, machineId: chosen.machineId, startsAtOnce: true) { cloned in
                cloned.handlePaletteResult(result, selection: nil, parentWorktreeId: nil, hub: hub)
            }
        }
    }

    /// This computer's daemon's `ProjectLocations` for a local checkout (MESH-PLACE); nil when it
    /// can't say (the iPad has no local daemon).
    private func projectLocations(projectRoot: String) async -> ProjectLocationsReport? {
        if let answer = projectLocationsForTesting { return await answer(projectRoot) }
        #if os(macOS)
        guard let line = try? await DaemonEndpoint.local.makeClient().sendRaw(.projectLocations(projectRoot: projectRoot)),
            case .projectLocations(let report) = DaemonClient.parse(line)
        else { return nil }
        return report
        #else
        return nil
        #endif
    }

    /// A picker location's key in `ProjectLocations`: `local`, or the mesh computer's member ID
    /// (nil for an SSH computer, which the report doesn't name).
    func locationReportKey(_ locationId: String) -> String? {
        if locationId == ProjectSettings.localValue { return locationId }
        return machines.first { $0.machine.id.uuidString == locationId }?.machine.meshMemberId
    }

    /// A worktree created with no picker whose base could not be fetched: the sheet opens on
    /// the failure, with Retry and, when there is a local tip, "Use local <base>".
    func showWorktreeFetchFailure(_ failure: WorktreeFetchFailure, from checkout: ProjectState, kind: NewWorktreeKind) {
        let group = projectGroup(containing: checkout)
        let location = group?.checkouts.first { $0.project === checkout }?.location
            ?? CheckoutLocation.local(name: localMachineName)
        let option = WorktreeLocationOption(
            locationId: WorktreeLocationPicker.locationId(location), name: location.name,
            checkoutId: checkout.projectId)
        let model = NewWorktreeModel(
            projectId: group?.id ?? checkout.projectId, projectName: group?.name ?? checkout.projectName,
            kind: kind, at: option)
        model.failed(failure, at: location.name)
        newWorktree = model
    }

    /// Retry at the location that failed. `allowLocalBase` is the
    /// person's explicit "Use local <base>" after a fetch failure; nothing falls back on its own.
    /// It sends no fetch (C6 Rev 2.1), so the worktree starts at the local tip that was shown.
    /// `create` replaces sending it to the checkout's daemon in tests.
    func confirmNewWorktree(
        _ model: NewWorktreeModel, allowLocalBase: Bool = false,
        create: ((ProjectState, NewWorktreeKind, WorktreeFetch) -> Void)? = nil
    ) {
        let option = model.selected
        guard let checkout = projectState(forId: option.checkoutId) else { return }
        model.beginCreate()
        let pinned = pinnedBaseCommit(at: checkout)
        let fetch = WorktreeFetch(
            fetchBase: pinned == nil && !allowLocalBase && fetchesBase(at: checkout),
            allowLocalBase: pinned == nil && allowLocalBase,
            baseCommit: pinned
        ) { [weak self, weak model] result in
            guard let self, let model else { return }
            switch result {
            case .created:
                model.finished()
                if self.newWorktree === model { self.newWorktree = nil }
            case .fetchFailed(let failure):
                model.failed(failure, at: option.name)
            case .failed:
                model.finished()
            }
        }
        if let create {
            create(checkout, model.kind, fetch)
            return
        }
        switch model.kind {
        case .worktree(let name):
            checkout.createWorktree(name: name, fetch: fetch)
        case .agent(let agent, let prompt, let name, let command):
            checkout.createAgent(
                agent: agent, prompt: prompt, name: name, isWorktree: true, selection: nil, command: command,
                fetch: fetch)
        }
    }

    // MARK: - Machines

    /// Read `~/.pu/machines.json` and connect every machine the user has not disconnected.
    /// Starts a file watcher so later CLI or other-instance edits show up without a restart.
    func loadMachines() {
        FileIOService.removeLocalCopies()
        reloadMachines()
        startMachineRegistryWatcher()
        startMachineNetworkWatcher()
        startMeshFollowing()
    }

    /// Re-read `~/.pu/machines.json` and diff against the current machines: connect any new
    /// ones, update existing ones whose name or SSH host changed, and remove any that are no
    /// longer registered. Called at startup and by the registry file watcher.
    func reloadMachines() {
        var registered: [Machine]
        do {
            registered = try MachineRegistryStore.load()
        } catch {
            reportBackground(error, context: "reading machines from \(MachineRegistryStore.displayPath)")
            return
        }
        registered += meshMachines()
        for machine in registered {
            if let existing = machines.first(where: { $0.machine.id == machine.id }) {
                existing.update(from: machine)
            } else {
                let state = MachineState(machine: machine, appState: self, registry: registry)
                machines.append(state)
                if !MachineState.isUserDisconnected(machine.id) { state.connect() }
            }
        }
        // Remove machines no longer in the registry (CLI remove or another instance).
        // KeepUnsaved preserves projects with unsaved tabs as unavailable.
        let registeredIds = Set(registered.map(\.id))
        // A computer removed anywhere (here, the CLI, another instance) leaves no snapshot behind.
        MachineCheckoutSnapshotStore.shared.retain(machineIds: registeredIds, keepingMesh: !meshRosterLoaded)
        let removed = machines.filter { !registeredIds.contains($0.machine.id) }
        for state in removed {
            state.disconnect(keepUnsaved: true, forgetting: true)
            machines.removeAll { $0 === state }
            if let active = activeProjectRoot, ProjectKey(id: active).machineId == state.machine.id {
                activeProjectRoot = projects.first?.projectRoot
            }
        }
    }

    /// Watch `~/.pu/machines.json` for changes from the CLI or another app instance.
    private func startMachineRegistryWatcher() {
        guard machineRegistryWatcher == nil else { return }
        machineRegistryWatcher = MachineRegistryWatcher { [weak self] in
            self?.reloadMachines()
        }
    }

    /// Tell every machine when a wake, a network path change or the app becoming active
    /// makes waiting out its reconnect backoff pointless.
    private func startMachineNetworkWatcher() {
        guard machineNetworkWatcher == nil else { return }
        let watcher = MachineNetworkWatcher { [weak self] in
            for machine in self?.machines ?? [] { machine.networkChanged() }
        }
        watcher.start()
        machineNetworkWatcher = watcher
    }

    /// The registry update takes a file lock shared with `pu machine`, so it runs off the
    /// main thread.
    @discardableResult
    func addMachine(name: String, sshHost: String, id: UUID = UUID()) async throws -> MachineState {
        let machine = try await Task.detached {
            try MachineRegistryStore.update { machines in
                try MachineRegistryStore.add(name: name, sshHost: sshHost, id: id, to: &machines)
            }
        }.value
        // The watcher may have reloaded between the registry write and this resume, adding
        // this machine already; reuse that state rather than creating a duplicate.
        if let existing = machines.first(where: { $0.machine.id == machine.id }) {
            existing.update(from: machine)
            if !MachineState.isUserDisconnected(machine.id) { existing.connect() }
            return existing
        }
        let state = MachineState(machine: machine, appState: self, registry: registry)
        machines.append(state)
        state.connect()
        return state
    }

    /// Show Settings at `section` (Point Guard and the pane link to Devices this way).
    func openSettings(_ section: SettingsSection) {
        requestedSettingsSection = section
        showSettings = true
    }

    /// Forget a machine: close its forward and drop it from the shared registry. Its daemon,
    /// projects and agents on the machine are untouched.
    func removeMachine(_ state: MachineState) {
        // A mesh computer is the roster's, never machines.json's (ruling 6).
        guard !state.machine.isMesh else { return }
        state.disconnect(forgetting: true)
        machines.removeAll { $0 === state }
        let id = state.machine.id
        let name = state.machine.name
        #if os(iOS)
        // A removed machine's host key is trusted no longer (REQ-IPAD-026).
        try? HostKeyPinStore.shared.reset(machineId: id)
        #endif
        Task {
            do {
                try await Task.detached {
                    try MachineRegistryStore.update { machines in machines.removeAll { $0.id == id } }
                }.value
            } catch {
                // The machine is already gone from the sidebar; if the file keeps it, it comes back.
                showError("Could not remove \(name) from \(MachineRegistryStore.displayPath): \(error.localizedDescription)")
            }
        }
        if let active = activeProjectRoot, ProjectKey(id: active).machineId == id {
            activeProjectRoot = projects.first?.projectRoot
        }
    }

    // MARK: - Active Project Routing

    /// Update `activeProjectRoot` and `activeSidebarSelection` based on what the user selected
    /// in the sidebar. Terminal, agent, worktree, and project selections resolve to their owning
    /// project; nav and nil selections preserve the last-known project.
    /// Writes only what changes: an unchanged write still invalidates every observer, and a
    /// sidebar click applies its selection twice (see `applySidebarSelection`).
    func updateActiveProject(for selection: SidebarSelection?) {
        if pendingWorktreeRestore != nil { pendingWorktreeRestore = nil }
        if activeSidebarSelection != selection { activeSidebarSelection = selection }

        let root: String?
        switch selection {
        case .workspace(let id):
            root = registry?.workspace(id: id)?.isPointGuard != true ? registry?.projectRoot(forWorkspace: id) : nil
        case .worktree(let id, let projectId):
            root = projectId ?? projectState(forWorktreeId: id)?.projectId
        case .project(let root):
            if activeProjectRoot != root { activeProjectRoot = root }
            return
        case .projectGroup(_, let checkout):
            // A project row speaks through the checkout pinned when it was selected.
            if activeProjectRoot != checkout { activeProjectRoot = checkout }
            return
        case .environment(let machineId):
            let home = machineId.flatMap { id in machines.first { $0.id == id }?.homeWorkspace?.projectId }
                ?? (machineId == nil ? localMachineHome?.projectId : nil)
            if activeProjectRoot != home { activeProjectRoot = home }
            return
        case nil, .nav:
            root = nil  // keep last known project
        }
        if let root, activeProjectRoot != root { activeProjectRoot = root }
    }

    /// What a sidebar selection does to the rest of the app: the active project, and the
    /// workspace whose grid is shown. The sidebar calls this in the same transaction as it sets
    /// the selection, so a click costs one ContentView body pass, not two (PERF-NAV-1, N7);
    /// ContentView's `onChange(of: selection)` calls it again for programmatic selections, and
    /// for a click that is already applied it writes nothing.
    func applySidebarSelection(_ selection: SidebarSelection?) {
        updateActiveProject(for: selection)
        guard let registry else { return }
        // Selecting a workspace shows its grid and focuses a pane. A single-pane workspace is
        // a grid of one, so one click lands the user in the terminal.
        if selection == .nav(.dashboard) {
            // Ensured every time, so a Point Guard folder changed while its workspace is active
            // is followed; it writes only what differs.
            activatePointGuardWorkspace()
            return
        }
        guard case .workspace(let workspaceId) = selection else {
            if registry.activeWorkspaceId != nil { registry.activeWorkspaceId = nil }
            return
        }
        registry.activate(workspaceId: workspaceId)
    }

    /// Set `activeProjectRoot` to the given root if no project is active yet.
    /// Called when a project is first opened so Cmd+N works before any sidebar click.
    func initializeActiveProjectIfNeeded(root: String) {
        if activeProjectRoot == nil {
            activeProjectRoot = root
        }
    }

    /// Pi's configured folder is independent of the selected coding project.
    func updatePointGuardRoot(_ cwd: String) {
        pointGuardRoot = cwd.isEmpty ? nil : URL(fileURLWithPath: cwd).standardizedFileURL.path
    }

    private func ensurePointGuardProject(root: String) {
        // Unchanged, the set is not written: a write would invalidate its observers.
        if !pointGuardFolders.contains(root) { pointGuardFolders.insert(root) }
        persistOpenProjects()
        #if os(macOS)
        guard projectState(forRoot: root) == nil else { return }
        let project = ProjectState(projectRoot: root, service: service, registry: registry)
        project.appState = self
        pointGuardProjects[root] = project
        guard !isTooBroadProjectRoot(root) else { return }
        project.keepsSuspendedAgentsOnNextOpen = true
        startProject(project)
        startBinaryWatcherIfNeeded()
        #endif
    }

    @discardableResult
    func activatePointGuardWorkspace() -> String? {
        guard let registry else { return nil }
        guard let root = pointGuardRoot, !isTooBroadProjectRoot(root) else {
            if registry.activeWorkspaceId != nil { registry.activeWorkspaceId = nil }
            return nil
        }
        ensurePointGuardProject(root: root)
        guard let id = try? registry.ensurePointGuardWorkspace(projectRoot: root) else {
            if registry.activeWorkspaceId != nil { registry.activeWorkspaceId = nil }
            return nil
        }
        registry.activate(workspaceId: id)
        return id
    }

    /// Cmd+N uses the same folder and palette as Point Guard splits.
    func newPointGuardTab() {
        guard let registry, let id = activatePointGuardWorkspace(),
            let workspace = registry.workspace(id: id)
        else { return }
        registry.pendingPaletteSurfaceId = registry.newTab(workspaceId: id, leafId: workspace.focusedLeafId)
    }

    /// Load the pane's own local definitions as well as definitions from visible projects.
    /// The owning root comes first so a Point Guard-only session still queries global definitions.
    func paletteProjectRoots(forWorkspace workspaceId: String) -> [String] {
        let visibleRoots = projects.map(\.projectRoot)
        // Definitions come from the local daemon, so a remote workspace adds no root of its own.
        guard let root = registry?.projectRoot(forWorkspace: workspaceId), !ProjectKey(id: root).isRemote else {
            return visibleRoots
        }
        return [root] + visibleRoots.filter { $0 != root }
    }

    // MARK: - Cross-Project Queries

    /// The agent with this id, observed on its own: a view that shows it is re-evaluated when
    /// it changes, not when another agent does (PERF-NAV-1, M14). An agent no project holds
    /// yet falls back to the scan, which observes every project until the agent arrives.
    func observedAgent(byId id: String) -> AgentModel? {
        for project in managedProjects {
            if let slot = project.agentIndex.slot(for: id) { return slot.agent }
        }
        return agent(byId: id)
    }

    /// This agent's project if it is still drawn from the last session's files, awaiting the
    /// daemon (PERF-LAUNCH-1). Observes only that project's flag, as `observedAgent(byId:)`
    /// observes only the agent.
    func projectAwaitingDaemon(agentId id: String) -> ProjectState? {
        guard let project = managedProjects.first(where: { $0.agentIndex.slot(for: id) != nil }),
            project.isProvisional
        else { return nil }
        return project
    }

    func agent(byId id: String) -> AgentModel? {
        for project in managedProjects {
            if let agent = project.agent(byId: id) { return agent }
        }
        return nil
    }

    func projectState(forAgentId agentId: String) -> ProjectState? {
        managedProjects.first { $0.agent(byId: agentId) != nil }
    }

    /// The project owning `agentId` via the non-observing `AgentIndex`, so callers inside SwiftUI
    /// `body` (such as `AgentChatPane`) do not subscribe to every project's `worktrees` and
    /// `rootAgents` arrays. Falls back to `projectState(forAgentId:)` only while unindexed.
    func observedProject(forAgentId agentId: String) -> ProjectState? {
        if let project = managedProjects.first(where: { $0.agentIndex.slot(for: agentId) != nil }) {
            return project
        }
        return projectState(forAgentId: agentId)
    }

    func projectState(forWorktreeId worktreeId: String, inProject projectId: String? = nil) -> ProjectState? {
        if let projectId { return projectState(forId: projectId) }
        return managedProjects.first { $0.worktrees.contains { $0.id == worktreeId } }
    }

    /// The project with this key (`ProjectKey.id`; a local project's id is its root).
    func projectState(forId id: String) -> ProjectState? {
        managedProjects.first { $0.projectId == id }
    }

    func projectState(forRoot root: String) -> ProjectState? { projectState(forId: root) }

    /// Why the checkout a project row was pinned to cannot take an action now, or nil when it
    /// can: it left the project's computers, or its computer cannot answer.
    func pinnedCheckoutUnavailableReason(_ checkout: String) -> String? {
        guard let project = projectState(forId: checkout) else {
            return "The checkout this project row acted on is gone. Select the project again."
        }
        if let machineId = ProjectKey(id: checkout).machineId {
            if let machine = machines.first(where: { $0.machine.id == machineId }),
                let reason = CheckoutLocation.machine(machine).unreachableReason
            {
                return reason
            }
        } else {
            var local = CheckoutLocation.local(name: localMachineName)
            local.health = localDaemonHealth
            if let reason = local.unreachableReason { return reason }
        }
        return project.isUnavailable ? "\(project.projectName) is unavailable." : nil
    }

    func projectState(forWorkspace workspaceId: String, registry: WorkspaceRegistry) -> ProjectState? {
        registry.projectRoot(forWorkspace: workspaceId).flatMap { projectState(forId: $0) }
    }

    func agentId(forSessionId sessionId: String) -> String? {
        for project in managedProjects {
            if let agent = project.allAgents.first(where: { $0.sessionId == sessionId }) {
                return agent.id
            }
        }
        return nil
    }

    // MARK: - Lifecycle

    #if os(macOS)
    /// Synchronously suspend all agents and shut down daemon.
    /// Must complete before the process exits — uses DispatchSemaphore to block.
    func shutdownWithSuspend() {
        pointGuardService.stopForTermination()
        persistSidebarSelection()
        registry?.saveAll()

        for project in managedProjects {
            project.stopWatching()
        }
        // Remote daemons own their agents (MACH-004): only the SSH forwards close — after
        // the layout saves saveAll just queued have gone through them (2 s at most overall).
        let remoteSaveDeadline = DispatchTime.now() + 2.0
        for machine in machines {
            machine.disconnectForTermination(deadline: remoteSaveDeadline)
        }
        binaryWatcher?.stop()
        binaryWatcher = nil
        machineRegistryWatcher?.stop()
        machineRegistryWatcher = nil
        machineNetworkWatcher?.stop()
        machineNetworkWatcher = nil
        FileIOService.removeLocalCopies()

        // Block until daemon RPCs complete (macOS terminates shortly after willTerminate)
        let projectRoots = localManagedProjects.map(\.projectRoot)
        let semaphore = DispatchSemaphore(value: 0)
        Task.detached {
            let client = DaemonEndpoint.local.makeClient()
            // Only an instance that owns the daemon stops anything. A second app
            // instance attached to a shared daemon must leave the owner's agents
            // running: suspending them would strand them, since that daemon stays
            // up and nothing would resume them.
            guard await DaemonLifecycle.didLaunchDaemon() else {
                semaphore.signal()
                return
            }
            for root in projectRoots {
                _ = try? await client.send(.suspend(projectRoot: root, target: .all))
            }
            _ = try? await client.send(.shutdown)
            semaphore.signal()
        }
        // Timeout after 5s — don't hang indefinitely if daemon is unresponsive
        _ = semaphore.wait(timeout: .now() + 5.0)
    }
    #endif

    #if os(iOS)
    /// The iPad's replacement for the Mac's `NSApplication` activity and termination hooks:
    /// the scene phase the iPad App forwards. Installed when the App creates its state, which
    /// is also before launch-time notification responses arrive, as the Mac's application
    /// delegate installs the notification delegate.
    private func installLifecycleHooks() {
        _ = AgentSignalNotifications.shared
        AppLifecycleHooks.scenePhaseChanged = { [weak self] phase in
            self?.scenePhaseChanged(phase)
        }
    }

    /// Background: pause polling (pollers wait on `AppActivity`) and save what a quit would
    /// save, since iOS may end a suspended app without notice. Foreground again: refresh state
    /// and resume the daemon streams.
    func scenePhaseChanged(_ phase: ScenePhase) {
        let returned = AppActivity.shared.apply(phase)
        if phase == .background {
            persistSidebarSelection()
            registry?.saveAll()
            deviceMesh.setForeground(false)
        } else if returned {
            deviceMesh.setForeground(true)
            refreshAfterBackground()
        }
        // A join waiting for an admin resumes as soon as the app is up, not when Devices opens.
        if phase == .active { deviceMesh.membership.resumePendingJoin() }
    }

    private func refreshAfterBackground() {
        for machine in machines {
            machine.checkAfterForeground()
        }
        for machine in machines where machine.state.isDaemonRunning {
            Task { await machine.refreshProjects() }
        }
        for project in managedProjects {
            project.resumeStreams()
        }
        signalNotifications.refreshBadge()
        updateAgentSignals()
    }
    #endif

    // MARK: - Selection Persistence

    private static let activeWorkspaceKey = "PurePointActiveWorkspaceId"
    private static let activeWorktreeKey = "PurePointActiveWorktree"

    /// The removed project channel kept its drafts and read marks under `channel.*`: dropped at launch.
    static func removeChannelDefaults(_ defaults: UserDefaults = .standard) {
        for key in defaults.dictionaryRepresentation().keys where key.hasPrefix("channel.") {
            defaults.removeObject(forKey: key)
        }
    }

    func persistSidebarSelection(defaults: UserDefaults = .standard) {
        // A remote host might still be connecting when the app backgrounds or quits.
        let worktreeSelection = pendingWorktreeRestore ?? activeSidebarSelection
        if case .worktree(let id, let projectId?) = worktreeSelection {
            defaults.set(["id": id, "projectId": projectId], forKey: Self.activeWorktreeKey)
            defaults.removeObject(forKey: Self.activeWorkspaceKey)
        } else {
            defaults.removeObject(forKey: Self.activeWorktreeKey)
            defaults.set(registry?.activeWorkspaceId, forKey: Self.activeWorkspaceKey)
        }
    }

    /// Queue the last selection once. The initial project and machine snapshots may still be loading.
    func restoreSidebarSelection(defaults: UserDefaults = .standard) {
        guard !didRestoreSidebarSelection else { return }
        didRestoreSidebarSelection = true
        guard activeSidebarSelection == .nav(.dashboard) else { return }
        if let saved = defaults.dictionary(forKey: Self.activeWorktreeKey),
            let id = saved["id"] as? String, let projectId = saved["projectId"] as? String,
            !id.isEmpty, !projectId.isEmpty
        {
            pendingWorktreeRestore = .worktree(id, projectId: projectId)
        } else {
            pendingSelectWorkspaceId = defaults.string(forKey: Self.activeWorkspaceKey)
        }
    }

    /// Restore only against the exact visible project, including its owning machine.
    var worktreeSelectionToRestore: SidebarSelection? {
        guard case .worktree(let id, let projectId?) = pendingWorktreeRestore,
            let project = (projects + remoteProjects).first(where: { $0.projectId == projectId }),
            !project.isUnavailable, project.worktrees.contains(where: { $0.id == id })
        else { return nil }
        return pendingWorktreeRestore
    }

    /// The pending workspace to select, once the registry has it. The pending ID is cleared
    /// when it resolves, or when every open project has reconciled and it still names nothing.
    func resolvePendingWorkspaceSelection() -> String? {
        guard let pendingId = pendingSelectWorkspaceId, let registry else { return nil }

        if let root = registry.projectRoot(forWorkspace: pendingId) {
            pendingSelectWorkspaceId = nil
            if registry.workspace(id: pendingId)?.isPointGuard != true {
                activeProjectRoot = root
            }
            return pendingId
        }
        // An unreachable machine may never load its layouts; it must not hold the selection.
        if !awaitingLocalProjects,
            localManagedProjects.allSatisfy({ registry.workspacesByProject[$0.projectId] != nil })
        {
            pendingSelectWorkspaceId = nil
        }
        return nil
    }

    // MARK: - Private

    /// Keep Point Guard folders independently of the daemon's project registry.
    private func persistOpenProjects() {
        UserDefaults.standard.set(Array(pointGuardFolders), forKey: "PurePointPointGuardFolders")
    }

    #if os(macOS)
    private func startBinaryWatcherIfNeeded() {
        guard binaryWatcher == nil, let binPath = DaemonLifecycle.findBinary() else { return }
        binaryWatcher = ManifestWatcher(path: binPath) { [weak self] in
            self?.restartDaemonAndRefresh(enginePath: binPath)
        }
    }

    private func restartDaemonAndRefresh(enginePath: String) {
        Task {
            do {
                guard try await DaemonLifecycle.replaceDaemon(ifNotRunning: enginePath) else { return }
                let home = try? await discoverLocalMachineHome()
                home?.startWatching()
                // Resume watching with the new daemon without registering any folders.
                for project in localManagedProjects {
                    if !projects.contains(where: { $0 === project }) {
                        project.keepsSuspendedAgentsOnNextOpen = true
                    }
                    startProject(project)
                }
            } catch {
                // Each project's open retries the daemon itself.
                self.reportBackground(error, context: "restarting the daemon after an update")
            }
        }
    }
    #endif
}

// MARK: - Errors

/// A short message about an action that failed, shown in the window's toast.
nonisolated struct ToastMessage: Equatable, Identifiable, Sendable {
    let id = UUID()
    let text: String
    /// On an admin, for a mesh refusal a grant can fix: the grant its Grant… offers (ruling 17).
    var grant: GrantDraft? = nil

    /// A drafted grant and the words of the confirmation the admin sees before it is signed.
    struct GrantDraft: Equatable, Sendable {
        let grant: MeshGrants.Grant
        let title: String
        let message: String
    }
}

extension AppState {
    /// How long a toast stays up.
    nonisolated static let toastDuration: Duration = .seconds(5)

    /// Record a failure the user did not directly cause and cannot act on: a background
    /// refresh, a reconnect, a save the UI already rolled back. It goes to the log, never the
    /// window. Cancellation is not a failure and is dropped.
    func reportBackground(_ error: Error, context: String) {
        DaemonLog.background(error, context: context)
    }

    /// `reportBackground` for a failure that arrives as a message, such as a daemon's
    /// `error` response to a request the app made on its own.
    func reportBackground(_ message: String, context: String) {
        DaemonLog.background(message, context: context)
    }

    /// Tell the user an action they asked for failed, with a message they can act on (the
    /// daemon refusing it, say). The toast fades after `toastDuration`; the same message
    /// again restarts that wait instead of stacking a second toast.
    func showError(_ message: String) {
        let toast: ToastMessage
        if let current = self.toast, current.text == message {
            toast = current
        } else {
            toast = ToastMessage(text: message, grant: meshGrantDraft(for: message))
            self.toast = toast
        }
        DaemonLog.logger.notice("shown to the user: \(message, privacy: .public)")
        toastDismissTask?.cancel()
        let sleep = toastSleep
        toastDismissTask = Task { [weak self] in
            do { try await sleep(Self.toastDuration) } catch { return }
            guard !Task.isCancelled, let self, self.toast?.id == toast.id else { return }
            self.toast = nil
        }
    }

    /// Whether a failed action's error says something the user can act on: the daemon
    /// refusing it, or a file that could not be read or written. Transport failures (the
    /// daemon not answering, a dropped connection) and cancellation are not: they are logged.
    static func isUserFacing(_ error: Error) -> Bool {
        switch error {
        case is MachineOpenProjectError, is CocoaError: true
        default: false
        }
    }

    /// Take the toast down now: the user clicked it.
    func dismissToast() {
        toastDismissTask?.cancel()
        toastDismissTask = nil
        toast = nil
    }
}

extension AppState {
    /// The directory a workspace's file panes are rooted at: its worktree, else the project root.
    func fileRoot(forWorkspace workspaceId: String, registry: WorkspaceRegistry) -> String? {
        guard let projectId = registry.projectRoot(forWorkspace: workspaceId) else { return nil }
        let project = projectState(forId: projectId)
        guard project?.isMachineHome != true else { return nil }
        if let worktreeId = registry.workspace(id: workspaceId)?.container.worktreeId,
            let path = project?.worktrees.first(where: { $0.id == worktreeId })?.path
        {
            return path
        }
        return project?.projectRoot ?? ProjectKey(id: projectId).root
    }

    /// Where a workspace's files live: this Mac, or its project's machine.
    func host(forWorkspace workspaceId: String, registry: WorkspaceRegistry) -> any ProjectHost {
        if let project = projectState(forWorkspace: workspaceId, registry: registry) { return project.host }
        // A remote workspace whose project is not available must never fall back to this
        // Mac's disk with the remote path.
        if let projectId = registry.projectRoot(forWorkspace: workspaceId), ProjectKey(id: projectId).isRemote {
            return UnavailableProjectHost()
        }
        #if os(macOS)
        return LocalProjectHost.shared
        #else
        // No local machine: a workspace without a project has no files to reach.
        return UnavailableProjectHost()
        #endif
    }

    /// The daemon owning an agent, so terminals and chats attach without observing all agents.
    func client(forAgentId agentId: String) -> DaemonClient? {
        observedProject(forAgentId: agentId)?.client
    }
}
