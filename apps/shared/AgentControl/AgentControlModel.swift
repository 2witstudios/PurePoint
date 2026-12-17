import Combine
import Foundation
import SwiftUI
#if os(iOS)
import UserNotifications
#endif

@MainActor final class AgentControlModel: ObservableObject {
    typealias Request = @MainActor (String, [String: Any]) async throws -> JSONValue
    @Published private(set) var workspaceManagement = false
    private var homeGrants: [String: String] = [:]
    @Published private(set) var workspaceSupported = false
    @Published private(set) var workspaceLayoutSupported = false
    @Published private(set) var workspaceLayoutSelectionSupported = false
    /// Whether the bridge relays browser streams and opens saved workspaces by ID (PHBR).
    @Published private(set) var browserSupported = false
    private final class BrowserReference { weak var stream: (any PhoneBrowserStream)? }
    private var browserStreams: [String: BrowserReference] = [:]
    /// Whether the bridge can save a machine's project order.
    @Published private(set) var projectOrderSupported = false
    @Published private(set) var localWorktreeRemovalSupported = false
    @Published private(set) var scopedWorkspaceInventorySupported = false
    @Published private(set) var permission: AgentTerminalPermission = .off
    @Published private(set) var machines: [AgentMachine] = []
    @Published private(set) var connected = false
    /// What the session's computer serves (`DeviceFeature`); each part is used only when named.
    @Published private(set) var features: Set<String> = []
    @Published private(set) var loading = false
    @Published private(set) var selected: AgentScope?
    @Published private(set) var streamId: String?
    @Published private(set) var terminalRevision = 0
    @Published private(set) var terminalEpoch = UUID()
    @Published private(set) var cols = 80
    @Published private(set) var rows = 24
    @Published private(set) var hasSize = false
    @Published private(set) var screenMayBeInexact = false
    @Published private(set) var composer = AgentComposer()
    @Published private(set) var recoveries: [AgentPromptRecovery] = []
    @Published private(set) var attachState = AgentAttachState.idle
    /// The open chat agent's conversation (CHAT-5.2); chat agents have no terminal stream.
    @Published private(set) var conversation: PhoneConversation?
    /// The upload `attachState` describes; closing the agent screen lets it finish quietly.
    private var attachUpload: UUID?
    @Published var error: String?
    @Published var rawTyping = false
    @Published var rawText = ""
    /// Pins and recents, shared with every agent model on the same store.
    private(set) var navigation: AgentNavigationPreferences {
        get { store.navigation }
        set { objectWillChange.send(); store.navigation = newValue }
    }
    private var host = ""
    private var request: Request?
    private var generation = 0
    private var screen = 0
    private var permissionRevision = 0
    // Workspace grant changes must not invalidate an authorized terminal receipt.
    private var terminalPermissionRevision = 0
    private var refreshRevision = 0
    /// Bumped by each project reorder; an inventory fetched across one keeps the order on screen.
    private var projectOrderRevision = 0
    private var projectsRemovedDuringRefresh: [String: Set<String>] = [:]
    /// Project reorders sent but not yet answered.
    private var projectOrdersPending = 0
    private var pendingOpen: AgentPendingOpen?
    // Legacy bridge agents may lack a registered project association.
    private var resumeScope: AgentScope?
    /// An agent a tapped push asked for, opened once its computer's inventory shows it (PUSH-4.2).
    private var pushScope: AgentScope?
    /// Bumped whenever a tapped push opens its agent, so the screen shows it.
    @Published private(set) var pushOpenRevision = 0
    private var workspaceSelection: WorkspaceAgentDestination? {
        get { store.workspaceSelection }
        set { store.workspaceSelection = newValue }
    }
    private var refreshTask: Task<Void, Never>?
    private var discovering = false
    private var inventoryInFlight = false
    private var visibleRefreshTask: Task<Void, Never>?
    private var inventoryVisible = false
    private var inventoryForeground = true
    private let inventoryRefreshNanoseconds: UInt64
    private var inputRefreshTask: Task<Void, Never>?
    private var terminalChunks: [AgentTerminalUpdate] = []
    private(set) var terminalBaseCols = 80
    private(set) var terminalBaseRows = 24
    private var terminalBytes = 0
    // Last size this phone claimed for the open stream; the bridge re-asserts it on reattach.
    private var claimedSize: (cols: Int, rows: Int, stream: String)?
    private var savedRecoveries: [String: [AgentPromptRecovery]] {
        get { store.savedRecoveries }
        set { store.savedRecoveries = newValue }
    }
    private var recoveryUnavailable = false
    private var drafts: [String: String] {
        get { store.drafts }
        set { store.drafts = newValue }
    }
    private var composers: [AgentScope: AgentComposer] = [:]
    private let defaults: UserDefaults
    private let store: AgentControlStore
    /// The attention count the app badge shows; a mesh of several computers sums every model's.
    var badgeTotal: (() -> Int)?

    /// `store` is shared by models that keep their drafts, recoveries and navigation in the same
    /// defaults (one per computer of a mesh); nil gives the model its own.
    init(defaults: UserDefaults = .standard, store: AgentControlStore? = nil, inventoryRefreshNanoseconds: UInt64 = 5_000_000_000) {
        self.inventoryRefreshNanoseconds = inventoryRefreshNanoseconds
        let store = store ?? AgentControlStore(defaults: defaults)
        self.store = store
        self.defaults = store.defaults
        if store.recoveryUnreadable {
            recoveryUnavailable = true
            error = "Saved agent prompt recovery could not be read. Keep this phone's local data and resolve storage before sending."
        }
    }

    var signalAttentionCount: Int {
        guard connected, inventoryForeground else { return 0 }
        return Set(machines.flatMap { machine in
            machine.agents.compactMap { agent -> String? in
                guard machine.online, machine.metadataStatus != "error",
                    agent.signal?.identity.worktree_id == agent.worktreeId,
                    agent.signalPresentation().needsAttention else { return nil }
                return AgentScope(host: host, machine: machine.id, agent: agent.id).storageKey
            }
        }).count
    }
    private var lastSignalBadge: Int?
    func updateSignalBadge() {
        let count = badgeTotal?() ?? signalAttentionCount
        guard lastSignalBadge != count else { return }
        lastSignalBadge = count
        #if os(iOS)
        Task { @MainActor [weak self] in
            let center = UNUserNotificationCenter.current()
            if count > 0 {
                guard (try? await center.requestAuthorization(options: [.badge])) == true else { return }
            }
            guard let self, (self.badgeTotal?() ?? self.signalAttentionCount) == count else { return }
            try? await center.setBadgeCount(count)
        }
        #endif
    }

    var contextToken: Int { generation }
    var screenToken: Int { screen }
    func closeScreen(screen token: Int) { guard token == screen else { return }; closeScreen() }
    func editDraft(_ value: String, screen token: Int) { guard token == screen else { return }; draft = value }

    func editRawText(_ value: String, screen token: Int) {
        guard token == screen, controlEnabled, rawTyping else { return }; rawText = value
    }
    func setRawTyping(_ value: Bool, screen token: Int) {
        guard token == screen, controlEnabled else { return }; rawTyping = value
    }

    var agent: ControlledAgent? {
        guard let selected, let machine = machines.first(where: { $0.id == selected.machine }) else { return nil }
        if let destination = workspaceSelection, destination.scope == selected {
            return destination.matchingAgent(in: machine)
        }
        return machine.agents.first { $0.id == selected.agent }
    }
    var destinationContext: AgentDestinationContext? {
        selected.map { AgentDestinationContext.resolve(scope: $0, machines: machines, connected: connected) }
    }
    var shortcuts: [AgentShortcut] {
        var seen = Set<String>()
        return machines.flatMap { machine in machine.agents.compactMap { agent -> AgentShortcut? in
            let scope = AgentScope(host: host, machine: machine.id, agent: agent.id)
            guard seen.insert(scope.storageKey).inserted else { return nil }
            return AgentShortcut(scope: scope, machine: machine, agent: agent)
        } }
    }
    var pinnedShortcuts: [AgentShortcut] {
        let entries = shortcuts.reduce(into: [String: AgentShortcut]()) { entries, shortcut in
            if entries[shortcut.id] == nil { entries[shortcut.id] = shortcut }
        }
        var seen = Set<String>()
        return navigation.pins.compactMap { key in
            guard seen.insert(key).inserted else { return nil }; return entries[key]
        }
    }
    var recentShortcuts: [AgentShortcut] {
        shortcuts.filter { !navigation.isPinned($0.scope) && !navigation.isHidden($0.scope) }.sorted {
            let left = navigation.recency($0.scope, startedAt: $0.agent.startedAt)
            let right = navigation.recency($1.scope, startedAt: $1.agent.startedAt)
            return left == right ? $0.id < $1.id : left > right
        }
    }
    func togglePin(_ scope: AgentScope) {
        if navigation.isPinned(scope) { navigation.unpin(scope) } else { navigation.pin(scope) }; saveNavigation()
    }
    func hideShortcut(_ scope: AgentScope) { navigation.hide(scope); saveNavigation() }
    private func recordInteraction(_ scope: AgentScope) { navigation.interact(scope); saveNavigation() }
    private func saveNavigation() { store.saveNavigation() }
    var controlEnabled: Bool { connected && permission == .control && streamId != nil && agent != nil && machines.contains { $0.id == selected?.machine && $0.online && $0.metadataStatus != "error" } }
    var sendExplanation: String? {
        if recoveryUnavailable {
            return "Saved prompt recovery is unavailable. Resolve this phone's storage before sending."
        }
        if recoveries.count >= 50 {
            return "Saved prompt recovery is full. Copy or recover and dismiss a saved prompt before sending."
        }
        if !connected { return "Connect to your computer to control agents." }
        if permission != .control { return "Terminal access is view only. Change this device’s grants in Devices on a computer in your mesh." }
        if streamId == nil { return "Open the terminal before sending." }
        guard let agent else { return "Agent status is unavailable. Refresh before sending a prompt." }
        if let reason = agent.promptBlockReason { return reason }
        if composer.pending != nil {
            return "Waiting for a delivery result. This prompt will never resend automatically."
        }
        if composer.text.utf8.count > 65536 { return "Prompt exceeds 64 KiB. Shorten it before sending." }
        return nil
    }
    var canSend: Bool {
        sendExplanation == nil && !composer.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }
    /// Sending the draft could submit a turn that may already have arrived, including
    /// one recorded before a relaunch, so the phone asks before sending it.
    var resendNeedsConfirmation: Bool { composer.needsConfirmationToSend(given: recoveries) }
    var draft: String {
        get { composer.text }
        set { composer.text = newValue; saveComposer() }
    }

    func setInventoryVisible(_ value: Bool) { guard inventoryVisible != value else { return }; inventoryVisible = value; if !value { inputRefreshTask?.cancel() }; restartVisibleInventory() }
    func setInventoryForeground(_ value: Bool) { guard inventoryForeground != value else { return }; inventoryForeground = value; conversation?.setForeground(value); updateSignalBadge(); if !value { inputRefreshTask?.cancel() }; restartVisibleInventory() }
    private func restartVisibleInventory() {
        visibleRefreshTask?.cancel(); visibleRefreshTask = nil
        guard inventoryVisible, inventoryForeground, connected, permission != .off else { return }
        let token = generation
        visibleRefreshTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, token == self.generation, self.inventoryVisible, self.inventoryForeground, self.connected, self.permission != .off else { return }
                await self.refresh()
                try? await Task.sleep(nanoseconds: self.inventoryRefreshNanoseconds)
            }
        }
    }
    func revokeAccess() {
        workspaceManagement = false; workspaceSupported = false
        applyPermission(.off)
    }
    func transport(host: String, connected: Bool, features: Set<String> = DeviceFeature.all, request: Request? = nil) {
        visibleRefreshTask?.cancel(); visibleRefreshTask = nil
        generation += 1; inventoryInFlight = false; inputRefreshTask?.cancel(); inputRefreshTask = nil; refreshRevision += 1; refreshTask?.cancel(); refreshTask = nil
        // A pending send is uncertain after disconnect, never silently resent.
        if let submission = composer.pending {
            if let selected {
                settleRecovery(
                    submission.id, scope: selected, status: "Delivery uncertain",
                    reason: "Connection changed before confirmation. Inspect the terminal before sending again.")
            }
            composer.finish(
                submission, outcome: .failed,
                reason: "Connection changed. Delivery may be uncertain. Inspect the terminal before sending again.")
        }
        // Close through the originating transport before adopting another host.
        let resume = (selected == workspaceSelection?.scope ? nil : selected) ?? resumeScope
        closeCurrentScreen()
        let sameHost = self.host == host
        resumeScope = sameHost ? resume : nil
        self.request = request; self.connected = connected; self.features = connected ? features : []
        self.host = host; if !sameHost { machines = []; permission = .off }; workspaceManagement = false; workspaceSupported = false; projectOrderSupported = false; localWorktreeRemovalSupported = false; scopedWorkspaceInventorySupported = false; permissionRevision += 1; terminalPermissionRevision += 1
        workspaceLayoutSupported = false
        workspaceLayoutSelectionSupported = false
        browserSupported = false
        let browsers = browserStreams.values.compactMap(\.stream)
        browserStreams = [:]
        for browser in browsers { browser.transportChanged() }
        loading = false; error = nil
        // Without terminals there is no agent list to discover on this computer.
        guard connected, features.contains(DeviceFeature.terminals) else {
            discovering = false
            if connected { applyPermission(.off) }
            return
        }
        discovering = true
        let token = generation
        refreshTask = Task { [weak self] in
            guard let self, let request else { return }
            let revision = self.permissionRevision
            do {
                let data = try await request("permissions", [:])
                guard token == self.generation else { return }
                if revision == self.permissionRevision {
                    self.applyWorkspacePermission(data)
                    self.applyPermission(try data["terminals"].decode(AgentTerminalPermission.self))
                }
                await self.refresh()
            } catch { if token == self.generation { self.error = error.localizedDescription } }
            if token == self.generation { self.discovering = false }
        }
    }

    func receive(_ envelope: WireEnvelope) {
        if envelope.type == "permissions" {
            workspaceManagement = envelope.workspaceManagement ?? false
            applyHomeGrants(envelope.machineHomes ?? [:])
            workspaceSupported = served(DeviceFeature.workspaces) && ((try? envelope.workspace?["management"].decode(Bool.self)) ?? false)
            workspaceLayoutSupported = served(DeviceFeature.workspaces) && ((try? envelope.workspace?["layout"].decode(Bool.self)) ?? false)
            workspaceLayoutSelectionSupported = served(DeviceFeature.workspaces) && ((try? envelope.workspace?["layoutSelection"].decode(Bool.self)) ?? false)
            browserSupported = served(DeviceFeature.browser) && ((try? envelope.workspace?["browser"].decode(Bool.self)) ?? false)
            projectOrderSupported = served(DeviceFeature.workspaces) && ((try? envelope.workspace?["projectOrder"].decode(Bool.self)) ?? false)
            localWorktreeRemovalSupported = served(DeviceFeature.workspaces) && ((try? envelope.workspace?["removeWorktreeLocal"].decode(Bool.self)) ?? false)
            scopedWorkspaceInventorySupported = served(DeviceFeature.workspaces) && ((try? envelope.workspace?["scopedInventory"].decode(Bool.self)) ?? false)
            applyPermission(AgentTerminalPermission(rawValue: envelope.terminals ?? "") ?? .off)
            return
        }
        if envelope.type.hasPrefix("browser.") {
            guard let event = PhoneBrowserEvent(envelope) else { return }
            browserStreams[event.streamId]?.stream?.receive(event)
            if case .closed = event.kind { browserStreams[event.streamId] = nil }
            return
        }
        guard permission != .off, connected, let id = envelope.streamId else { return }
        let event = AgentTerminalEvent(
            type: envelope.type, streamId: id, data: envelope.data?.text, cols: envelope.cols, rows: envelope.rows,
            reason: envelope.reason)
        if id == streamId { apply(event) } else if pendingOpen != nil { pendingOpen?.append(event) }
    }

    private func applyWorkspacePermission(_ data: JSONValue) {
        workspaceManagement = (try? data["workspaceManagement"].decode(Bool.self)) ?? false
        applyHomeGrants((try? data["machineHomes"].decode([String: String].self)) ?? [:])
        workspaceSupported = served(DeviceFeature.workspaces) && ((try? data["workspace"]["management"].decode(Bool.self)) ?? false)
        workspaceLayoutSupported = served(DeviceFeature.workspaces) && ((try? data["workspace"]["layout"].decode(Bool.self)) ?? false)
        workspaceLayoutSelectionSupported = served(DeviceFeature.workspaces) && ((try? data["workspace"]["layoutSelection"].decode(Bool.self)) ?? false)
        browserSupported = served(DeviceFeature.browser) && ((try? data["workspace"]["browser"].decode(Bool.self)) ?? false)
        projectOrderSupported = served(DeviceFeature.workspaces) && ((try? data["workspace"]["projectOrder"].decode(Bool.self)) ?? false)
        localWorktreeRemovalSupported = served(DeviceFeature.workspaces) && ((try? data["workspace"]["removeWorktreeLocal"].decode(Bool.self)) ?? false)
        scopedWorkspaceInventorySupported = served(DeviceFeature.workspaces) && ((try? data["workspace"]["scopedInventory"].decode(Bool.self)) ?? false)
    }
    private func applyHomeGrants(_ grants: [String: String]) {
        guard grants != homeGrants else { return }
        homeGrants = grants
        machines = machines.map { filterHome($0) }
        storeInventoryCache()
    }

    private func filterHome(_ machine: AgentMachine) -> AgentMachine {
        var result = machine
        let scope = homeGrants[machine.id]
        result.agents.removeAll { $0.id.hasPrefix("ag-home-") && ($0.projectRoot == nil || $0.projectRoot != scope) }
        if result.machineHome?.id != scope { result.machineHome = nil }
        return result
    }

    func served(_ feature: String) -> Bool { features.contains(feature) }
    /// Chat agents open as conversations only where the computer serves them.
    var conversationsSupported: Bool { served(DeviceFeature.conversations) }
    var canManage: Bool { connected && permission == .control && workspaceManagement && workspaceSupported }
    var bridgeIdentity: String { host }
    func catalog(machine: String, project: String) async throws -> WorkspaceCatalog {
        guard connected, permission != .off, let request else { throw AgentControlFailure(message: "Connect with terminal access to load launch options.") }
        let token = generation, revision = permissionRevision
        let value = try await request("workspace.catalog", ["machine": machine, "projectId": project]).decode(WorkspaceCatalog.self)
        guard token == generation, revision == permissionRevision, permission != .off else { throw AgentControlFailure(message: "Connection or read permission changed. Reload launch options.") }; return value
    }
    func workspaceLayout(machine: String, project: String, agentId: String) async throws -> AgentWorkspaceLayout {
        guard connected, workspaceLayoutSupported, permission != .off, let request else {
            throw AgentControlFailure(message: "Connect to a bridge with workspace layouts to load panes and tabs.")
        }
        let token = generation, revision = permissionRevision
        let value = try await request("workspace.layout", ["machine": machine, "projectId": project, "agentId": agentId])
            .decode(AgentWorkspaceLayout.self)
        guard token == generation, revision == permissionRevision, permission != .off else {
            throw AgentControlFailure(message: "Connection or read permission changed. Reload workspace tabs.")
        }
        return value
    }
    /// A saved workspace by its ID, for one holding no agent (browser tabs only, PHBR-12).
    func workspaceLayout(machine: String, project: String, workspaceId: String) async throws -> AgentWorkspaceLayout {
        guard connected, browserSupported, permission != .off, let request else {
            throw AgentControlFailure(message: PhoneBrowserDriver.updateNeeded)
        }
        let token = generation, revision = permissionRevision
        let value = try await request("workspace.layout", ["machine": machine, "projectId": project, "workspaceId": workspaceId])
            .decode(AgentWorkspaceLayout.self)
        guard token == generation, revision == permissionRevision, permission != .off else {
            throw AgentControlFailure(message: "Connection or read permission changed. Reload workspace tabs.")
        }
        return value
    }

    /// One browser operation on this connection. A stream opened here reports to `stream`
    /// until it closes or the connection changes.
    func browserRequest(
        _ operation: String, _ fields: [String: Any], opening stream: (any PhoneBrowserStream)? = nil
    ) async throws -> JSONValue {
        guard connected, browserSupported, permission != .off, let request else {
            throw AgentControlFailure(message: !connected ? "Not connected to that computer."
                : !browserSupported ? PhoneBrowserDriver.updateNeeded
                : "Browsers need Agents and terminals: View or Control on this device.")
        }
        let token = generation
        let value = try await request(operation, fields)
        guard token == generation else { throw AgentControlFailure(message: "Connection changed. Reopen the browser.") }
        if let stream, let id = value["streamId"].text {
            let reference = BrowserReference(); reference.stream = stream
            browserStreams[id] = reference
        }
        return value
    }
    func forgetBrowser(streamId: String) { browserStreams[streamId] = nil }

    func workspaceRequest(_ operation: String, fields: [String: Any]) async throws -> WorkspaceOperation {
        guard canManage, let request else { throw AgentControlFailure(message: "Workspace management requires control and the separate workspace management grant in Connect Phone.") }
        let token = generation, revision = permissionRevision
        let value = try await request(operation, fields).decode(WorkspaceOperation.self)
        guard token == generation, revision == permissionRevision, canManage else { throw AgentControlFailure(message: "Connection or permission changed. Outcome uncertain; inspect Projects before launching again.") }
        if operation == "workspace.removeProject", value.state == "succeeded",
           let machine = fields["machine"] as? String, let project = fields["projectId"] as? String {
            applyProjectRemoval(machine: machine, project: project)
        }
        await refresh()
        guard token == generation, revision == permissionRevision, canManage else { throw AgentControlFailure(message: "Connection or permission changed while refreshing. Operation may already have committed; check status.") }
        return value
    }

    func selectWorkspaceTab(
        scope: AgentScope, project: String, workspace: String, selection: AgentWorkspaceLayout.Selection
    ) async throws {
        guard canManage, workspaceLayoutSelectionSupported, scope.host == host, let request else {
            throw AgentControlFailure(message: "Saving workspace selection needs Full access and an updated bridge.")
        }
        let token = generation, revision = permissionRevision
        let result = try await request("workspace.selectTab", [
            "machine": scope.machine, "projectId": project, "anchorAgentId": scope.agent,
            "workspaceId": workspace, "leafId": selection.leafId, "surfaceId": selection.surfaceId,
        ])
        guard token == generation, revision == permissionRevision, canManage,
              (try? result["selected"].decode(Bool.self)) == true
        else { throw AgentControlFailure(message: "Workspace selection could not be confirmed.") }
    }

    private func applyProjectRemoval(machine: String, project: String) {
        projectsRemovedDuringRefresh[machine, default: []].insert(project)
        if let destination = workspaceSelection, destination.host == host,
           destination.machine == machine && destination.project == project {
            rememberWorkspaceSelection(nil)
        }
        guard let index = machines.firstIndex(where: { $0.id == machine }) else { return }
        if let selected, selected.machine == machine,
           machines[index].agents.contains(where: { $0.id == selected.agent && $0.projectRoot == project }) {
            closeScreen()
        }
        if let scope = resumeScope, scope.machine == machine,
           machines[index].agents.contains(where: { $0.id == scope.agent && $0.projectRoot == project }) {
            resumeScope = nil
        }
        machines[index] = Self.withoutProjects([project], in: machines[index])
        storeInventoryCache()
    }

    private static func withoutProjects(_ projects: Set<String>, in machine: AgentMachine) -> AgentMachine {
        var result = machine
        result.registeredProjects?.removeAll { projects.contains($0.id) }
        result.worktrees?.removeAll { projects.contains($0.projectId) }
        result.agents.removeAll { $0.projectRoot.map { projects.contains($0) } ?? false }
        return result
    }

    private func storeInventoryCache() {
        if let data = try? JSONEncoder().encode(AgentInventory(machines: machines)) {
            defaults.set(data, forKey: inventoryCacheKey)
        }
    }

    var canReorderProjects: Bool { canManage && projectOrderSupported }
    /// Saves a machine's project order on that machine, so every device lists it the same way.
    func reorderProjects(machine: String, projectIds: [String]) async throws {
        guard canReorderProjects else { throw AgentControlFailure(message: "Reordering projects requires workspace management and an updated bridge.") }
        projectOrderRevision += 1
        projectOrdersPending += 1
        defer { projectOrdersPending -= 1 }
        applyProjectOrder(projectIds, machine: machine)
        let receipt = try await workspaceRequest(
            "workspace.reorderProjects",
            fields: ["operationId": UUID().uuidString, "machine": machine, "projectIds": projectIds])
        guard receipt.state == "succeeded" else {
            throw AgentControlFailure(message: receipt.message ?? "Project order wasn't saved. Refresh and try again.")
        }
        // The machine's saved order, in case a refresh that predates the move was skipped.
        if let saved = receipt.detail?.projectIds { applyProjectOrder(saved, machine: machine) }
    }
    private func applyProjectOrder(_ projectIds: [String], machine: String) {
        guard let index = machines.firstIndex(where: { $0.id == machine }),
              let projects = machines[index].registeredProjects else { return }
        machines[index].registeredProjects = Self.ordered(projects, by: projectIds)
    }
    /// `projects` in the order of `ids`; projects not listed keep their order after them.
    static func ordered(_ projects: [WorkspaceProject], by ids: [String]) -> [WorkspaceProject] {
        projects.enumerated().sorted { left, right in
            let l = ids.firstIndex(of: left.element.id) ?? Int.max, r = ids.firstIndex(of: right.element.id) ?? Int.max
            return l != r ? l < r : left.offset < right.offset
        }.map(\.element)
    }
    func refreshWorkspaceForReview(machine: String, project: String) async -> Bool {
        let token = generation, revision = permissionRevision
        guard canManage, let request, await refresh(), token == generation, revision == permissionRevision, canManage,
              let index = machines.firstIndex(where: { $0.id == machine }),
              machines[index].online,
              let projects = machines[index].registeredProjects,
              (machines[index].machineHome?.id == project && machines[index].machineHome?.available == true
                || projects.contains(where: { $0.id == project && $0.available })) else { return false }
        let status = machines[index].metadataStatus
        if machines[index].machineHome?.id == project { return true }
        if machines[index].complete, status == "complete" { return true }
        guard scopedWorkspaceInventorySupported, status == "partial" || status == "complete",
              !inventoryInFlight else { return false }

        inventoryInFlight = true
        defer { if token == generation { inventoryInFlight = false } }
        guard let scoped = try? await request("workspace.inventory", ["machine": machine, "projectId": project]).decode(WorkspaceInventory.self),
              token == generation, revision == permissionRevision, canManage,
              scoped.machine == machine, scoped.project.id == project, scoped.project.available,
              scoped.agents.allSatisfy({ $0.projectRoot == project }),
              scoped.worktrees.allSatisfy({ $0.projectId == project }) else { return false }

        // Preserve the fleet's partial status and merge only the reviewed project.
        // Resolve its position again in case a reorder finished during the scoped read.
        var current = machines[index]
        guard let currentProjectIndex = current.registeredProjects?.firstIndex(where: { $0.id == project }) else { return false }
        var reviewed = WorkspaceProject.keepingIdentities([scoped.project], previous: current.registeredProjects)[0]
        // The scoped reply carries no saved layout; keep the fleet's until the next refresh.
        if reviewed.workspaces == nil { reviewed.workspaces = current.registeredProjects?[currentProjectIndex].workspaces }
        current.registeredProjects?[currentProjectIndex] = reviewed
        let scopedAgentIds = Set(scoped.agents.map(\.id))
        current.agents.removeAll { $0.projectRoot == project || scopedAgentIds.contains($0.id) }
        current.agents.append(contentsOf: scoped.agents)
        current.worktrees = (current.worktrees ?? []).filter { $0.projectId != project } + scoped.worktrees
        machines[index] = current
        return true
    }
    func operationStatus(
        _ id: String, projectRemoval: (machine: String, project: String)? = nil
    ) async throws -> WorkspaceOperation {
        guard connected, permission != .off, let request else { throw AgentControlFailure(message: "Reconnect with terminal access to check status.") }
        let token = generation, revision = permissionRevision
        let value = try await request("workspace.operation", ["operationId": id]).decode(WorkspaceOperation.self)
        guard token == generation, revision == permissionRevision, permission != .off else {
            throw AgentControlFailure(message: "Connection or read permission changed. Check status again.")
        }
        if let projectRemoval, value.operationId == id, value.state == "succeeded" {
            applyProjectRemoval(machine: projectRemoval.machine, project: projectRemoval.project)
        }
        return value
    }
    private var inventoryCacheKey: String { "pi.workspaceInventory.v1." + Data(host.utf8).base64EncodedString() }

    private func applyPermission(_ value: AgentTerminalPermission) {
        permissionRevision += 1
        let previous = permission
        if previous != value { terminalPermissionRevision += 1 }
        permission = value
        conversation?.setAccess(PhoneConversationAccess(value))
        restartVisibleInventory()
        if value != .control { rawTyping = false; rawText = "" }
        if value == .off {
            machines = []; defaults.removeObject(forKey: inventoryCacheKey); refreshRevision += 1
            if workspaceSelection?.host == host { rememberWorkspaceSelection(nil) }
            resumeScope = nil
            closeCurrentScreen()
        } else if previous != value, pendingOpen != nil {
            // An open begun under a different permission is never adopted.
            closeScreen()
        }
        if previous == .off && value != .off && machines.isEmpty, let cached = cachedMachines() { machines = cached }
        if previous == .off && value != .off && !discovering { Task { [weak self] in await self?.refresh() } }
    }

    /// The host's last-known inventory, every machine offline until a refresh answers.
    private func cachedMachines() -> [AgentMachine]? {
        guard let data = defaults.data(forKey: inventoryCacheKey),
              let cached = try? JSONDecoder().decode(AgentInventory.self, from: data) else { return nil }
        return cached.normalized.machines.map { machine in
            AgentMachine(id: machine.id, name: machine.name, online: false, protocolVersion: machine.protocolVersion, screenMayBeInexact: machine.screenMayBeInexact, error: "Cached context; refreshing availability", complete: false, agents: machine.agents, registeredProjects: machine.registeredProjects, worktrees: machine.worktrees, metadataStatus: "offline", metadataError: "Cached context; refresh required")
        }
    }

    /// Takes `host` before its session opens and shows its last-known inventory, offline.
    func restoreCachedInventory(host: String) {
        guard !connected else { return }
        self.host = host
        if machines.isEmpty, let cached = cachedMachines() { machines = cached }
    }

    @discardableResult func refresh() async -> Bool {
        guard connected, permission != .off, let request else { return false }
        guard !inventoryInFlight else { return false }
        inventoryInFlight = true
        let owningGeneration = generation
        defer { if generation == owningGeneration { inventoryInFlight = false } }
        refreshRevision += 1; let revision = refreshRevision; let token = generation
        let orderRevision = projectOrderRevision
        projectsRemovedDuringRefresh = [:]
        loading = true
        do {
            let data = try await request("agents", [:])
            let inventory = try data.decode(AgentInventory.self).normalized
            guard token == generation, revision == refreshRevision, permission != .off else { return false }
            let prior = machines
            machines = inventory.machines.map { machine in
                guard let cached = prior.first(where: { $0.id == machine.id }) else { return machine }
                if !machine.online || machine.metadataStatus == "error" {
                    return AgentMachine(
                        id: machine.id, name: machine.name, online: machine.online, protocolVersion: machine.protocolVersion,
                        screenMayBeInexact: machine.screenMayBeInexact, error: machine.error, complete: false,
                        agents: cached.agents, registeredProjects: cached.registeredProjects, machineHome: cached.machineHome, worktrees: cached.worktrees,
                        metadataStatus: machine.metadataStatus ?? "offline", metadataError: machine.metadataError ?? machine.error)

                }
                var result = machine
                let registered = Set(result.registeredProjects?.map(\.id) ?? [])
                if machine.projectListAuthoritative ?? (machine.metadataStatus == "complete") {
                    let disappeared = Set(cached.registeredProjects?.map(\.id) ?? []).subtracting(registered)
                    result = Self.withoutProjects(disappeared, in: result)
                } else if machine.metadataStatus == "partial", let projects = cached.registeredProjects {
                    // Partial metadata can update known rows but cannot prove that a project left.
                    result.registeredProjects = (result.registeredProjects ?? []) + projects.filter { !registered.contains($0.id) }
                }
                if machine.metadataStatus == "partial", let worktrees = cached.worktrees {
                    let retainedRoots = Set(result.registeredProjects?.map(\.id) ?? [])
                    let observed = Set(result.worktrees?.map { WorkspaceLocation.key([$0.projectId, $0.id]) } ?? [])
                    result.worktrees = (result.worktrees ?? []) + worktrees.filter {
                        retainedRoots.contains($0.projectId) && !observed.contains(WorkspaceLocation.key([$0.projectId, $0.id]))
                    }
                }
                return result
            }.map { machine in
                var machine = filterHome(Self.withoutProjects(projectsRemovedDuringRefresh[machine.id] ?? [], in: machine))
                // A failed identity read keeps the checkout's last-known identity (C1 Rev 2.1.2).
                if let projects = machine.registeredProjects {
                    machine.registeredProjects = WorkspaceProject.keepingIdentities(
                        projects, previous: prior.first(where: { $0.id == machine.id })?.registeredProjects)
                }
                // Fetched across a reorder: its project order may predate it, so keep the one on screen.
                guard orderRevision != projectOrderRevision || projectOrdersPending > 0,
                      let shown = prior.first(where: { $0.id == machine.id })?.registeredProjects?.map(\.id),
                      let projects = machine.registeredProjects else { return machine }
                var kept = machine
                kept.registeredProjects = Self.ordered(projects, by: shown)
                return kept
            }.sorted {
                let left = $0.agents.contains { $0.phase == "dialog" },
                    right = $1.agents.contains { $0.phase == "dialog" }
                return left != right ? left : $0.name.localizedStandardCompare($1.name) == .orderedAscending
            }
            storeInventoryCache()
            loading = false
            resumeAfterReconnect(in: inventory)
            return true
        } catch {
            guard token == generation, revision == refreshRevision else { return false }
            loading = false; self.error = error.localizedDescription
            machines = machines.map { machine in
                AgentMachine(id: machine.id, name: machine.name, online: false, protocolVersion: machine.protocolVersion, screenMayBeInexact: machine.screenMayBeInexact, error: "Cached inventory unavailable. Refresh to retry.", complete: false, agents: machine.agents, registeredProjects: machine.registeredProjects, worktrees: machine.worktrees, metadataStatus: "error", metadataError: "Inventory refresh failed")
            }
            return false
        }
    }

    func open(machine: AgentMachine, agent: ControlledAgent, context token: Int, interactive: Bool = true) {
        guard token == generation, connected, permission != .off, machine.online, machine.metadataStatus != "error", let request else { return }
        resumeScope = nil
        let scope = AgentScope(host: host, machine: machine.id, agent: agent.id)
        // Replacing a chat can happen during restoration while its destination is appearing.
        // Publish a single selection change so the screen never interprets a tab switch as closing.
        closeCurrentScreen(nextSelection: scope)
        // A lifecycle reopen is not a navigation choice, so it never touches Recents or hidden entries.
        if interactive {
            recordInteraction(scope)
            let project = machine.registeredProjects?.first { $0.id == agent.projectRoot && $0.available }
            rememberWorkspaceSelection(project.map {
                WorkspaceAgentDestination(host: host, machine: machine.id, project: $0.id, worktree: agent.worktreeId, agent: agent.id)
            })
        }
        if agent.isChat {
            // Chat agents open as conversations over the bridge relay, under the same grant.
            guard conversationsSupported else {
                error = "This computer's PurePoint doesn't serve chat agents to devices yet. Update it."
                return
            }
            error = nil
            let conversation = PhoneConversation(
                scope: scope, access: PhoneConversationAccess(permission), draft: drafts[scope.storageKey] ?? "",
                request: request,
                onDraftChange: { [weak self] text in self?.saveConversationDraft(text, scope: scope) })
            self.conversation = conversation
            conversation.setForeground(inventoryForeground)
            conversation.start()
            return
        }
        composer = composers[scope] ?? AgentComposer(text: drafts[scope.storageKey] ?? "")
        recoveries = savedRecoveries[scope.storageKey] ?? []
        screenMayBeInexact = machine.screenMayBeInexact
        let token = generation, visible = screen
        pendingOpen = AgentPendingOpen(); error = nil
        Task { [weak self] in
            do {
                guard let self, token == self.generation, visible == self.screen, self.permission != .off else {
                    return
                }
                let result = try await request("terminal.open", ["machine": scope.machine, "agentId": scope.agent])
                    .decode(AgentTerminalOpen.self)
                guard token == self.generation, visible == self.screen, self.selected == scope, self.permission != .off
                else {
                    _ = try? await request("terminal.close", ["streamId": result.streamId]); return
                }
                guard result.machine == scope.machine, result.agentId == scope.agent,
                    self.pendingOpen?.overflowed == false
                else {
                    self.pendingOpen = nil
                    _ = try? await request("terminal.close", ["streamId": result.streamId])
                    guard token == self.generation, visible == self.screen else { return }
                    self.error = "Terminal opening could not retain a complete snapshot. Close and reopen the agent."
                    return
                }
                let events = self.pendingOpen?.events ?? []; self.pendingOpen = nil
                self.streamId = result.streamId; self.screenMayBeInexact = result.screenMayBeInexact
                for event in events where event.streamId == result.streamId { self.apply(event) }
            } catch {
                guard let self, token == self.generation, visible == self.screen else { return }
                self.pendingOpen = nil; self.error = error.localizedDescription
            }
        }
    }

    func openSignInTerminal(agentId: String, from scope: AgentScope) async {
        for attempt in 0..<4 {
            guard selected == scope, permission == .control else { return }
            await refresh()
            guard selected == scope, permission == .control else { return }
            if let machine = machines.first(where: { $0.id == scope.machine }),
                let agent = machine.agents.first(where: { $0.id == agentId && !$0.isChat })
            {
                open(machine: machine, agent: agent, context: generation)
                return
            }
            if attempt < 3 { try? await Task.sleep(for: .milliseconds(250)) }
        }
    }

    /// A tapped push: open its agent now, or once the computer's inventory lists it.
    func openFromPush(host: String, machine: String, agent: String) {
        pushScope = AgentScope(host: host, machine: machine, agent: agent)
        openPushScopeIfListed()
    }

    private func openPushScopeIfListed() {
        guard let scope = pushScope, scope.host == host, connected, permission != .off,
            let machine = machines.first(where: { $0.id == scope.machine && $0.online && $0.metadataStatus != "error" }),
            let agent = machine.agents.first(where: { $0.id == scope.agent })
        else { return }
        pushScope = nil
        open(machine: machine, agent: agent, context: generation)
        if selected == scope { pushOpenRevision += 1 }
    }

    private func resumeAfterReconnect(in inventory: AgentInventory) {
        if pushScope != nil { openPushScopeIfListed(); if pushScope == nil { return } }
        guard selected == nil else { return }
        if let destination = workspaceSelection {
            guard projectsRemovedDuringRefresh[destination.machine]?.contains(destination.project) != true,
                  let (machine, agent) = destination.resolve(host: host, machines: inventory.machines) else { return }
            open(machine: machine, agent: agent, context: generation, interactive: false)
            return
        }
        guard let scope = resumeScope else { return }
        resumeScope = nil
        guard scope.host == host,
            let machine = machines.first(where: { $0.id == scope.machine && $0.online && $0.metadataStatus != "error" }),
            let agent = machine.agents.first(where: { $0.id == scope.agent })
        else { return }
        open(machine: machine, agent: agent, context: generation, interactive: false)
    }

    private func rememberWorkspaceSelection(_ destination: WorkspaceAgentDestination?) {
        store.rememberWorkspaceSelection(destination)
    }

    func cancelPendingAgentRestore() {
        resumeScope = nil
        rememberWorkspaceSelection(nil)
    }

    func closeScreen() {
        cancelPendingAgentRestore()
        closeCurrentScreen()
    }

    private func closeCurrentScreen(nextSelection: AgentScope? = nil) {
        if let submission = composer.pending {
            if let selected {
                settleRecovery(
                    submission.id, scope: selected, status: "Delivery uncertain",
                    reason: "Agent screen closed before confirmation. Inspect the terminal before sending again.")
            }
            composer.finish(
                submission, outcome: .failed,
                reason: "Agent screen closed before confirmation. Inspect the terminal before sending again.")
        }
        saveComposer(); screen += 1; pendingOpen = nil
        conversation?.stop(); conversation = nil
        if let id = streamId, let request { Task { _ = try? await request("terminal.close", ["streamId": id]) } }
        streamId = nil; claimedSize = nil; rawTyping = false; rawText = ""; composer = AgentComposer(); recoveries = []
        attachUpload = nil; attachState = .idle
        cols = 80; rows = 24; hasSize = false; resetTerminal()
        selected = nextSelection
    }

    private func saveConversationDraft(_ text: String, scope: AgentScope) {
        drafts[scope.storageKey] = text
        store.saveDrafts()
    }

    private func saveComposer() {
        // A chat agent's draft lives in its conversation and is saved as it changes.
        guard let selected, conversation == nil else { return }
        composers[selected] = composer
        drafts[selected.storageKey] = composer.text
        store.saveDrafts()
    }

    private func persistRecovery() {
        guard !recoveryUnavailable else { return }
        do { try store.saveRecoveries() } catch {
            recoveryUnavailable = true;
            self.error = "Could not save prompt recovery. Text remains on this phone; resolve storage before sending."
        }
    }
    private func settleRecovery(_ id: UUID, scope: AgentScope, status: String?, reason: String?) {
        guard var items = savedRecoveries[scope.storageKey], let index = items.firstIndex(where: { $0.id == id }) else {
            return
        }
        if let status { items[index].status = status; items[index].reason = reason } else { items.remove(at: index) }
        savedRecoveries[scope.storageKey] = items
        if selected == scope { recoveries = items }
        persistRecovery()
    }
    func restoreRecovery(_ id: UUID, screen token: Int) {
        guard token == screen, let item = recoveries.first(where: { $0.id == id }) else { return }
        if draft.isEmpty { draft = item.text } else if draft != item.text { draft += "\n\n" + item.text }
    }
    func dismissRecovery(_ id: UUID, screen token: Int) {
        guard token == screen, composer.pending?.id != id, let selected else { return }
        settleRecovery(id, scope: selected, status: nil, reason: nil)
    }

    func sendPrompt(screen token: Int) {
        guard token == screen, canSend, let scope = selected, let request, let submission = composer.begin() else {
            return
        }
        savedRecoveries[scope.storageKey, default: []].append(
            AgentPromptRecovery(
                id: submission.id, text: submission.text, status: "Delivery uncertain",
                reason: "Awaiting confirmation. This prompt will never resend automatically."))
        recoveries = savedRecoveries[scope.storageKey] ?? []
        persistRecovery(); saveComposer()
        guard !recoveryUnavailable else {
            composer.finish(
                submission, outcome: .failed, reason: "Prompt recovery could not be saved. Text kept on this phone.")
            saveComposer(); return
        }
        recordInteraction(scope)
        let token = generation, visible = screen, permissionToken = terminalPermissionRevision
        Task { [weak self] in
            let result: AgentPromptResult
            var deliveryUncertain = false
            do {
                guard let self, token == self.generation, visible == self.screen,
                    permissionToken == self.terminalPermissionRevision, self.permission == .control
                else {
                    throw AgentControlFailure(
                        message: "Agent selection or permission changed before sending. Text kept on this phone.")
                }
                result = try await request(
                    "agent.prompt", ["machine": scope.machine, "agentId": scope.agent, "text": submission.text]
                ).decode(AgentPromptResult.self)
            } catch { deliveryUncertain = true; result = AgentPromptResult(outcome: .failed, reason: "Delivery uncertain: " + error.localizedDescription) }
            guard let self else { return }
            let valid = token == self.generation && permissionToken == self.terminalPermissionRevision
            let outcome =
                valid
                ? result
                : AgentPromptResult(
                    outcome: .failed,
                    reason:
                        "Connection or permission changed. Delivery may be uncertain. Inspect the terminal before sending again."
                )
            var origin = self.composers[scope] ?? AgentComposer(text: submission.text)
            if visible == self.screen && self.selected == scope { origin = self.composer }
            if valid && origin.pending?.id == submission.id
                && (outcome.outcome == .confirmed || outcome.outcome == .sent)
            {
                self.settleRecovery(submission.id, scope: scope, status: nil, reason: nil)
            } else if outcome.outcome == .failed || outcome.outcome == .blocked {
                self.settleRecovery(
                    submission.id, scope: scope, status: valid && !deliveryUncertain ? outcome.outcome.label : "Delivery uncertain",
                    reason: outcome.reason)
            }
            origin.finish(submission, outcome: outcome.outcome, reason: outcome.reason, uncertain: deliveryUncertain || !valid)
            self.composers[scope] = origin; self.drafts[scope.storageKey] = origin.text
            self.store.saveDrafts()
            if visible == self.screen && self.selected == scope {
                self.composer = origin
                if valid { await self.refresh() }
            }
        }
    }

    /// Uploads files to the open agent's machine in order, then adds their paths to that agent's
    /// draft without sending it, so the user writes the prompt around them.
    func attach(_ files: [AgentAttachment], screen token: Int) {
        guard token == screen, controlEnabled, !files.isEmpty, let scope = selected, let request else { return }
        if case .uploading = attachState { return }
        if let large = files.first(where: { $0.data.count > AgentAttachment.maxBytes }) {
            attachState = .failed("\(large.name) is larger than 20 MB.")
            return
        }
        attachState = .uploading(files.count == 1 ? "Attaching \(files[0].name)…" : "Attaching \(files.count) files…")
        let generationToken = generation, permissionToken = terminalPermissionRevision, upload = UUID()
        attachUpload = upload
        Task { [weak self] in
            var paths: [String] = []
            var failure: String?
            do {
                for file in files {
                    let uploadId = UUID().uuidString.lowercased()
                    var path: String?
                    for chunk in file.chunks {
                        guard let self, generationToken == self.generation,
                            permissionToken == self.terminalPermissionRevision, self.permission == .control
                        else { throw AgentControlFailure(message: "Connection or permission changed while attaching. Attach again.") }
                        let reply = try await request(
                            "agent.attach",
                            [
                                "machine": scope.machine, "agentId": scope.agent, "uploadId": uploadId, "name": AgentAttachment.fittedName(file.name),
                                "offset": chunk.offset, "data": chunk.data.base64EncodedString(), "done": chunk.done,
                            ]
                        ).decode(AgentAttachReply.self)
                        path = reply.path
                    }
                    guard let path else { throw AgentControlFailure(message: "The agent's machine did not accept \(file.name).") }
                    paths.append(path)
                }
            } catch {
                failure = error.localizedDescription
            }
            guard let self else { return }
            // Files that did upload are on the agent's machine, so their paths still go in the draft.
            if !paths.isEmpty {
                if self.selected == scope {
                    self.draft = AgentAttachment.draft(self.draft, adding: paths)
                } else {
                    var origin = self.composers[scope] ?? AgentComposer(text: self.drafts[scope.storageKey] ?? "")
                    origin.text = AgentAttachment.draft(origin.text, adding: paths)
                    self.composers[scope] = origin; self.drafts[scope.storageKey] = origin.text
                    self.store.saveDrafts()
                }
            }
            guard self.attachUpload == upload else { return }
            self.attachUpload = nil
            self.attachState = failure.map { .failed($0) } ?? .idle
        }
    }
    func dismissAttachError() { if case .failed = attachState { attachState = .idle } }

    func sendKey(_ key: AgentQuickKey, screen token: Int) {
        guard token == screen else { return }; input("terminal.keys", fields: ["key": key.rawValue])
    }
    /// Edits the agent's own input box, so drafts typed earlier (on any device) can be fixed.
    func sendEditKey(_ key: AgentEditKey, screen token: Int) {
        guard token == screen else { return }; input("terminal.raw", fields: ["data": key.text])
    }
    // Called only while the terminal synthesizes a deliberate mouse-wheel event.
    func sendScroll(_ data: ArraySlice<UInt8>, screen token: Int) {
        guard token == screen, controlEnabled, !data.isEmpty else { return }
        input("terminal.raw", fields: ["data": Data(data).base64EncodedString(), "encoding": "base64"])
    }
    func sendRaw(screen token: Int) {
        guard token == screen, rawTyping, !rawText.isEmpty, rawText.utf8.count <= 65536 else { return }
        input("terminal.raw", fields: ["data": rawText])
    }
    /// Ask the agent's PTY to take the phone's geometry while this screen views it (Control only).
    /// Closing the stream releases the claim and the daemon restores the previous owner's size.
    func claimSize(cols: Int, rows: Int, screen token: Int) {
        guard token == screen, controlEnabled, !screenMayBeInexact, let streamId, let request else { return }
        let cols = min(max(cols, 20), 500), rows = min(max(rows, 8), 300)
        if let claimed = claimedSize, claimed.cols == cols, claimed.rows == rows, claimed.stream == streamId { return }
        claimedSize = (cols, rows, streamId)
        let generationToken = generation, visible = screen
        Task { [weak self] in
            do {
                _ = try await request("terminal.size", ["streamId": streamId, "cols": cols, "rows": rows])
            } catch {
                guard let self, generationToken == self.generation, visible == self.screen else { return }
                if self.claimedSize?.stream == streamId { self.claimedSize = nil }
                // A daemon without phone sizing keeps the Mac's geometry; zoom still works.
                if !error.localizedDescription.contains("does not support") { self.error = error.localizedDescription }
            }
        }
    }
    private func scheduleInputRefresh() {
        guard inventoryVisible, inventoryForeground else { return }
        inputRefreshTask?.cancel()
        let token = generation
        inputRefreshTask = Task { [weak self] in
            try? await Task.sleep(nanoseconds: 250_000_000)
            guard !Task.isCancelled, let self, token == self.generation else { return }
            await self.refresh()
        }
    }
    private func input(_ op: String, fields: [String: Any]) {
        guard controlEnabled, let streamId, let request else { return }
        let token = generation, visible = screen, permissionToken = terminalPermissionRevision
        var fields = fields; fields["streamId"] = streamId
        Task { [weak self] in
            do {
                guard let self, token == self.generation, visible == self.screen,
                    permissionToken == self.terminalPermissionRevision, self.controlEnabled
                else { return }
                _ = try await request(op, fields)
                guard token == self.generation, visible == self.screen, permissionToken == self.terminalPermissionRevision
                else { return }
                if op == "terminal.raw", self.rawText == fields["data"] as? String { self.rawText = "" }
                self.scheduleInputRefresh()
            } catch {
                guard let self, token == self.generation, visible == self.screen else { return }
                self.error = error.localizedDescription
            }
        }
    }

    private func resetTerminal() {
        terminalChunks = []; terminalBytes = 0; terminalBaseCols = cols; terminalBaseRows = rows
        terminalEpoch = UUID(); terminalRevision += 1
    }
    private func apply(_ event: AgentTerminalEvent) {
        switch event.type {
        case "terminal.output":
            guard let data = event.data else { return }
            // Never discard part of a terminal stream then continue with corrupt state.
            // Close this viewer if SwiftUI cannot drain it; the agent keeps running.
            guard terminalBytes + data.utf8.count <= 1024 * 1024 else {
                self.error = "Terminal display fell behind. Close and reopen the agent for a fresh snapshot."
                if let streamId, let request {
                    Task { _ = try? await request("terminal.close", ["streamId": streamId]) }
                }
                streamId = nil; resetTerminal(); return
            }
            terminalRevision += 1; terminalChunks.append(.output(data)); terminalBytes += data.utf8.count
        case "terminal.size":
            guard let cols = event.cols, let rows = event.rows, (1...2000).contains(cols), (1...1000).contains(rows)
            else { return }
            terminalChunks.append(.size(cols, rows)); terminalRevision += 1
            self.cols = cols; self.rows = rows; hasSize = true
        case "terminal.reset": resetTerminal()
        case "terminal.closed":
            streamId = nil; rawTyping = false; rawText = ""; error = event.reason ?? "Terminal closed."
        default: break
        }
    }
    func drainTerminal() -> [AgentTerminalUpdate] {
        let chunks = terminalChunks; terminalChunks = []; terminalBytes = 0; return chunks
    }
}

/// What agent models keep on the device beyond one computer's inventory: drafts, prompt
/// recoveries, navigation and the workspace to reopen, each one dictionary under a fixed key.
/// Models on the same defaults share one store, so one model's save never drops another's entries.
@MainActor final class AgentControlStore {
    let defaults: UserDefaults
    var drafts: [String: String]
    var savedRecoveries: [String: [AgentPromptRecovery]] = [:]
    /// The saved recoveries could not be read; nothing is saved over them.
    let recoveryUnreadable: Bool
    var navigation = AgentNavigationPreferences()
    var workspaceSelection: WorkspaceAgentDestination?
    private static let workspaceSelectionKey = "pi.workspaceAgentSelection.v1"

    init(defaults: UserDefaults) {
        self.defaults = defaults
        if let data = defaults.data(forKey: Self.workspaceSelectionKey) {
            workspaceSelection = try? JSONDecoder().decode(WorkspaceAgentDestination.self, from: data)
        }
        if let data = defaults.data(forKey: "pi.agentNavigation.v1"), let saved = try? JSONDecoder().decode(AgentNavigationPreferences.self, from: data) { navigation = saved }
        drafts = defaults.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String] ?? [:]
        var unreadable = false
        if let data = defaults.data(forKey: "pi.agentRecovery.v1") {
            do { savedRecoveries = try JSONDecoder().decode([String: [AgentPromptRecovery]].self, from: data) } catch { unreadable = true }
        }
        recoveryUnreadable = unreadable
    }

    func saveDrafts() { defaults.set(drafts, forKey: "pi.agentDrafts.v1") }
    func saveRecoveries() throws { defaults.set(try JSONEncoder().encode(savedRecoveries), forKey: "pi.agentRecovery.v1") }
    func saveNavigation() {
        if let data = try? JSONEncoder().encode(navigation) { defaults.set(data, forKey: "pi.agentNavigation.v1") }
    }
    func rememberWorkspaceSelection(_ destination: WorkspaceAgentDestination?) {
        workspaceSelection = destination
        if let destination, let data = try? JSONEncoder().encode(destination) {
            defaults.set(data, forKey: Self.workspaceSelectionKey)
        } else {
            defaults.removeObject(forKey: Self.workspaceSelectionKey)
        }
    }
}
