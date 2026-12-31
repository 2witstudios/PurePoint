import Combine
import Foundation
import SwiftUI
#if os(iOS)
import UserNotifications
#endif

@MainActor final class AgentControlModel: ObservableObject {
    /// What this device may do on each machine, as that machine last said.
    @Published private(set) var grants: [String: DeviceGrants] = [:]
    /// The most this device may do with agents on any machine.
    var permission: AgentTerminalPermission {
        let access = grants.values.map(\.permission)
        return access.contains(.control) ? .control : access.contains(.view) ? .view : .off
    }
    func permission(on machine: String) -> AgentTerminalPermission { grants[machine]?.permission ?? .off }
    @Published private(set) var machines: [AgentMachine] = []
    @Published private(set) var connected = false
    @Published private(set) var loading = false
    @Published private(set) var selected: AgentScope?
    @Published private(set) var streamId: String?
    @Published private(set) var terminalRevision = 0
    @Published private(set) var terminalEpoch = UUID()
    @Published private(set) var cols = 80
    @Published private(set) var rows = 24
    @Published private(set) var hasSize = false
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
    @Published private(set) var navigation = AgentNavigationPreferences()
    private var host = ""
    private var service: (any AgentService)?
    private var terminal: (any AgentTerminalStream)?
    private var opening = false
    /// Browser tabs that closed, and the tab that took their place. Kept because a device without Full
    /// access can't save that tab in the layout, and must not open another at each visit.
    private struct ReopenedBrowser {
        var gone: Set<String> = []
        var tab: String?
    }
    private var reopenedBrowsers: [BrowserPlace: ReopenedBrowser] = [:]
    /// What was typed last, which the next input waits for: keys arrive in order.
    private var lastInput: Task<Void, Never>?
    private var generation = 0
    private var screen = 0
    /// Bumped per machine whenever what this device may do there changes.
    private var grantRevisions: [String: Int] = [:]
    /// Bumped when the session's machine says the grants changed: the change is the mesh's, so
    /// whatever was being read is older than it.
    private var grantsRevision = 0
    /// Bumped per machine when agents there become more or less accessible, which other grants
    /// changing must not look like: a prompt's receipt stays good.
    private var accessRevisions: [String: Int] = [:]
    /// The mesh's machines (`setRoster`); nil when whoever drives this doesn't say, and the machines
    /// are whichever answer.
    private var roster: Set<String>?
    private var refreshRevision = 0
    /// The reads still waiting for a machine, the newest last.
    private var rounds: [InventoryRound] = []
    /// The read each machine last answered in; an older read's answer comes too late.
    private var answeredIn: [String: Int] = [:]
    /// Bumped by each project reorder; an inventory fetched across one keeps the order on screen.
    private var projectOrderRevision = 0
    /// Per machine, each project removed here and the last read begun before that.
    private var projectsRemoved: [String: [String: Int]] = [:]
    /// Project reorders sent but not yet answered.
    private var projectOrdersPending = 0
    // An agent may lack a registered project association.
    private var resumeScope: AgentScope?
    /// An agent a tapped push asked for, opened once its computer's inventory shows it (PUSH-4.2).
    private var pushScope: AgentScope?
    /// Goes to that machine directly, asked once when the session can't reach it.
    private var pushUnreached: (() -> Void)?
    /// Bumped whenever a tapped push opens its agent, so the screen shows it.
    @Published private(set) var pushOpenRevision = 0
    private var workspaceSelection: WorkspaceAgentDestination?
    private static let workspaceSelectionKey = "pi.workspaceAgentSelection.v1"
    private var refreshTask: Task<Void, Never>?
    private var discovering = false
    /// A read that no other may start beside.
    private var inventoryInFlight = false
    private var visibleRefreshTask: Task<Void, Never>?
    private var inventoryVisible = false
    private var inventoryForeground = true
    private let inventoryRefreshNanoseconds: UInt64
    /// How long a read waits for every machine. The slower ones are waited for beside the next reads.
    private let patience: Duration
    private var inputRefreshTask: Task<Void, Never>?
    private var terminalChunks: [AgentTerminalUpdate] = []
    private(set) var terminalBaseCols = 80
    private(set) var terminalBaseRows = 24
    private var terminalBytes = 0
    /// Undrained output past which reading waits, and with it the machine sending more.
    private static let maxUndrained = 512 * 1024
    // Last size this phone claimed for the open stream.
    private var claimedSize: (cols: Int, rows: Int, stream: String)?
    private var savedRecoveries: [String: [AgentPromptRecovery]] = [:]
    private var recoveryUnavailable = false
    private var drafts: [String: String]
    private var composers: [AgentScope: AgentComposer] = [:]
    private let defaults: UserDefaults

    init(defaults: UserDefaults = .standard, inventoryRefreshNanoseconds: UInt64 = 5_000_000_000, patience: Duration = .seconds(2)) {
        self.inventoryRefreshNanoseconds = inventoryRefreshNanoseconds
        self.patience = patience
        self.defaults = defaults
        AgentStateMigration.run(defaults)
        if let data = defaults.data(forKey: Self.workspaceSelectionKey) {
            workspaceSelection = try? JSONDecoder().decode(WorkspaceAgentDestination.self, from: data)
        }
        if let data = defaults.data(forKey: "pi.agentNavigation.v1"), let saved = try? JSONDecoder().decode(AgentNavigationPreferences.self, from: data) { navigation = saved }
        drafts = defaults.dictionary(forKey: "pi.agentDrafts.v1") as? [String: String] ?? [:]
        if let data = defaults.data(forKey: "pi.agentRecovery.v1") {
            do { savedRecoveries = try JSONDecoder().decode([String: [AgentPromptRecovery]].self, from: data) } catch {
                recoveryUnavailable = true;
                self.error =
                    "Saved agent prompt recovery could not be read. Keep this phone's local data and resolve storage before sending."
            }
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
    /// Whether what needs attention here is counted on the app's icon, which iOS asks permission for.
    var badgesIcon = true
    func updateSignalBadge() {
        guard badgesIcon else { return }
        let count = signalAttentionCount
        guard lastSignalBadge != count else { return }
        lastSignalBadge = count
        #if os(iOS)
        Task { @MainActor [weak self] in
            let center = UNUserNotificationCenter.current()
            if count > 0 {
                guard (try? await center.requestAuthorization(options: [.badge])) == true else { return }
            }
            guard let self, self.signalAttentionCount == count else { return }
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
    private func saveNavigation() {
        if let data = try? JSONEncoder().encode(navigation) { defaults.set(data, forKey: "pi.agentNavigation.v1") }
    }
    var controlEnabled: Bool { connected && selectedPermission == .control && streamId != nil && agent != nil && machines.contains { $0.id == selected?.machine && $0.online && $0.metadataStatus != "error" } }
    /// What this device may do with the open agent.
    var selectedPermission: AgentTerminalPermission { selected.map { permission(on: $0.machine) } ?? .off }
    var sendExplanation: String? {
        if recoveryUnavailable {
            return "Saved prompt recovery is unavailable. Resolve this phone's storage before sending."
        }
        if recoveries.count >= 50 {
            return "Saved prompt recovery is full. Copy or recover and dismiss a saved prompt before sending."
        }
        if !connected { return "Not connected to your machines yet." }
        if selectedPermission != .control { return "Terminal access is view only. Change this device’s grants in Settings › Machines & devices on a machine in your mesh." }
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
        guard inventoryVisible, inventoryForeground, connected else { return }
        let token = generation
        visibleRefreshTask = Task { [weak self] in
            while !Task.isCancelled {
                guard let self, token == self.generation, self.inventoryVisible, self.inventoryForeground, self.connected else { return }
                await self.refresh()
                try? await Task.sleep(nanoseconds: self.inventoryRefreshNanoseconds)
            }
        }
    }
    /// This device was removed from the mesh.
    func revokeAccess() {
        for machine in Set(grants.keys).union(machines.map(\.id)) { apply(.denied, on: machine) }
        machines = []
        roster = nil
        defaults.removeObject(forKey: inventoryCacheKey)
    }

    /// The machines of the mesh `host` names, from its signed policy. Each has its row at once, with
    /// what was last known of it, and fills in as it answers.
    func setRoster(_ listed: [MachineRoster.Machine], host: String) {
        if self.host != host { adopt(host: host) }
        let ids = Set(listed.map(\.id))
        roster = ids
        machines = Self.sorted(listed.map { one in
            var machine = machines.first { $0.id == one.id } ?? .unread(id: one.id, name: one.name)
            machine.name = one.name
            return machine
        })
        grants = grants.filter { ids.contains($0.key) }
        if let selected, !ids.contains(selected.machine) { closeScreen() }
    }

    /// With no session: whether one is being opened, or no machine took one.
    func setReaching(_ reaching: Bool) {
        guard !connected, machines.contains(where: { $0.pending != reaching }) else { return }
        machines = machines.map { machine in
            var machine = machine
            machine.pending = reaching
            return machine
        }
    }

    /// Starts on another mesh, with what was last known of its machines.
    private func adopt(host: String) {
        self.host = host
        grants = [:]
        roster = nil
        let cached = defaults.data(forKey: inventoryCacheKey).flatMap { try? JSONDecoder().decode(AgentInventory.self, from: $0) }
        machines = (cached?.normalized.machines ?? []).map {
            $0.stale(error: "Cached context; refreshing availability", status: "offline", metadataError: "Cached context; refresh required")
                .awaitingAnswer()
        }
    }

    /// Every machine that answered refuses this device its agents.
    var accessRefused: Bool {
        connected && permission == .off && machines.contains(where: \.online) && !machines.contains(where: \.pending)
    }

    /// A connection to the mesh `host` names, or its end.
    func transport(host: String, connected: Bool, service: (any AgentService)? = nil) {
        visibleRefreshTask?.cancel(); visibleRefreshTask = nil
        generation += 1; endRounds(); inputRefreshTask?.cancel(); inputRefreshTask = nil; refreshRevision += 1; refreshTask?.cancel(); refreshTask = nil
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
        self.service = service; self.connected = connected
        if !sameHost { adopt(host: host) }
        // Another session, or none: which machines it reaches is to be seen.
        machines = machines.map { $0.awaitingAnswer() }
        for machine in grants.keys { accessRevisions[machine, default: 0] += 1 }
        loading = false; error = nil
        guard connected, let service else { discovering = false; return }
        discovering = true
        let token = generation
        refreshTask = Task { [weak self] in
            let revision = self?.grantRevisions[service.sessionMachine]
            do {
                let granted = try await service.grants()
                guard let self, token == self.generation else { return }
                // A change pushed meanwhile is newer.
                if revision == self.grantRevisions[service.sessionMachine] { self.pushed(granted, by: service.sessionMachine) }
                if !self.inventoryVisible || !self.inventoryForeground { await self.refresh() }
            } catch { if let self, token == self.generation { self.error = error.localizedDescription } }
            guard let self, token == self.generation else { return }
            self.discovering = false
            self.restartVisibleInventory()
        }
    }

    /// This device's grants changed on the session's machine.
    func grantsChanged(_ granted: DeviceGrants) {
        guard connected, let service, grants[service.sessionMachine] != granted else { return }
        pushed(granted, by: service.sessionMachine)
        // The change is the mesh's: the other machines' may have come with it.
        if !discovering { Task { await refresh() } }
    }

    private func pushed(_ granted: DeviceGrants, by machine: String) {
        guard grants[machine] != granted else { return }
        grantsRevision += 1
        apply(granted, on: machine)
    }

    /// One event of the terminal `stream`, which may have closed since.
    func receive(_ event: AgentTerminalEvent, from stream: String) {
        guard connected, stream == streamId, selectedPermission != .off else { return }
        apply(event)
    }

    /// Whether this device may launch, rename, stop and remove on `machine`.
    func canManage(_ machine: String) -> Bool {
        connected && permission(on: machine) == .control && grants[machine]?.workspaceManagement == true
    }
    /// Whether it may on any machine.
    var canManage: Bool { grants.keys.contains(where: canManage) }
    /// The mesh the agents belong to, which their saved state is kept under.
    var hostIdentity: String { host }

    /// A read of `machine`, refused when it no longer answers for what is on screen.
    private func read<T: Sendable>(_ machine: String, _ what: String, _ body: (any AgentService) async throws -> T) async throws -> T {
        guard connected, permission(on: machine) != .off, let service else {
            throw AgentControlFailure(message: "Connect with terminal access to load \(what).")
        }
        let token = generation, revision = grantRevisions[machine]
        let value = try await body(service)
        guard token == generation, revision == grantRevisions[machine] else {
            throw AgentControlFailure(message: "Connection or read permission changed. Reload \(what).")
        }
        return value
    }
    func catalog(machine: String, project: String, home: Bool) async throws -> WorkspaceCatalog {
        try await read(machine, "launch options") { try await $0.catalog(machine: machine, project: project, home: home) }
    }
    func workspaceLayout(machine: String, project: String, agentId: String) async throws -> AgentWorkspaceLayout {
        try await read(machine, "workspace tabs") { try await $0.layout(machine: machine, project: project, agent: agentId) }
    }
    /// A saved workspace by its ID, for one holding no agent (browser or simulator tabs only, PHBR-12).
    func workspaceLayout(machine: String, project: String, workspaceId: String) async throws -> AgentWorkspaceLayout {
        try await read(machine, "workspace tabs") { try await $0.layout(machine: machine, project: project, workspace: workspaceId) }
    }

    /// Whether the open session is to `machine` itself, and not through another one.
    func isConnected(to machine: String) -> Bool { connected && service?.sessionMachine == machine }

    /// A machine's daemon, for a simulator's own stream; the daemon says what this device may do.
    /// Good for this connection: a new `contextToken` needs a new one.
    func daemon(for machine: String) -> DaemonClient? { connected ? service?.client(for: machine) : nil }

    /// Shows the browser tab at `place`, which was last known to be `tab`. When the machine has closed
    /// it (its browser stops after a while unused), its page opens again if this device may do that.
    func openBrowser(at place: BrowserPlace, tab: String) async throws -> (tab: BrowserTabInfo, stream: any AgentBrowserStream) {
        var known = reopenedBrowsers[place] ?? ReopenedBrowser()
        var next = known.gone.contains(tab) ? known.tab : tab
        for _ in 0..<4 {
            if let current = next {
                do { return try await openBrowser(machine: place.machine, project: place.project, tab: current) }
                catch let error as AgentControlFailure where error.isMissingBrowserTab {
                    known.gone.insert(current)
                    known.tab = nil
                    reopenedBrowsers[place] = known
                }
            }
            guard connected, let service else { throw AgentControlFailure(message: "Not connected to that machine.") }
            let token = generation
            next = try await service.replaceBrowser(
                at: place, gone: known.gone, opening: permission(on: place.machine) == .control, saving: canManage(place.machine))
            guard token == generation else {
                throw AgentControlFailure(message: "Connection changed. Reopen the browser.", code: "PEER_CHANGED")
            }
            guard next != nil else {
                let name = machines.first { $0.id == place.machine }?.name ?? "that machine"
                throw AgentControlFailure(message: "This page was closed on \(name), usually to save memory. Open it there to see it here.")
            }
            known.tab = next
            reopenedBrowsers[place] = known
        }
        throw AgentControlFailure(message: "This page closed again as it opened. Try again.")
    }

    func openBrowser(machine: String, project: String, tab: String) async throws -> (tab: BrowserTabInfo, stream: any AgentBrowserStream) {
        guard connected, permission(on: machine) != .off, let service else {
            throw AgentControlFailure(message: connected ? "Browsers need Agents and terminals: View or Control on this device."
                : "Not connected to that machine.")
        }
        let token = generation
        let opened = try await service.openBrowser(machine: machine, project: project, tab: tab)
        guard token == generation else {
            opened.stream.close()
            throw AgentControlFailure(message: "Connection changed. Reopen the browser.", code: "PEER_CHANGED")
        }
        return opened
    }

    /// Makes one change and reads the machines again. The result says how it ended, uncertain when
    /// no answer came.
    func workspaceRequest(_ request: WorkspaceRequest) async throws -> WorkspaceOperation {
        guard canManage(request.machine), let service else {
            throw AgentControlFailure(message: "Managing workspaces needs Full access for this device, set in Settings › Machines & devices on a machine in your mesh.")
        }
        let token = generation
        let result = await service.perform(request)
        guard token == generation else { return result }
        if request.action == .removeProject, result.state == "succeeded" {
            applyProjectRemoval(machine: request.machine, project: request.project)
        }
        _ = await readMachines(until: request.machine)
        return result
    }

    func selectWorkspaceTab(
        scope: AgentScope, project: String, workspace: String, selection: AgentWorkspaceLayout.Selection
    ) async throws {
        guard canManage(scope.machine), scope.host == host, let service else {
            throw AgentControlFailure(message: "Saving workspace selection needs Full access.")
        }
        try await service.selectTab(
            machine: scope.machine, project: project, workspace: workspace, anchor: scope.agent, selection: selection)
    }

    private func applyProjectRemoval(machine: String, project: String) {
        projectsRemoved[machine, default: [:]][project] = refreshRevision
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

    /// Saves a machine's project order on that machine, so every device lists it the same way.
    func reorderProjects(machine: String, projectIds: [String]) async throws {
        projectOrderRevision += 1
        projectOrdersPending += 1
        defer { projectOrdersPending -= 1 }
        applyProjectOrder(projectIds, machine: machine)
        let receipt = try await workspaceRequest(
            WorkspaceRequest(id: UUID().uuidString, machine: machine, action: .reorderProjects(projectIds)))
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
    /// `removed`: the request was to remove the project, so its absence is an answer too.
    func refreshWorkspaceForReview(machine: String, project: String, removed: Bool = false) async -> Bool {
        let token = generation, revision = grantRevisions[machine]
        guard canManage(machine), let service, await readMachines(until: machine)?.contains(machine) == true,
              token == generation, revision == grantRevisions[machine],
              let index = machines.firstIndex(where: { $0.id == machine }),
              machines[index].online,
              let projects = machines[index].registeredProjects else { return false }
        if removed, !projects.contains(where: { $0.id == project }),
           machines[index].projectListAuthoritative ?? (machines[index].metadataStatus == "complete") { return true }
        guard (machines[index].machineHome?.id == project && machines[index].machineHome?.available == true
                || projects.contains(where: { $0.id == project && $0.available })) else { return false }
        let status = machines[index].metadataStatus
        if machines[index].machineHome?.id == project { return true }
        if machines[index].complete, status == "complete" { return true }
        guard status == "partial" || status == "complete",
              !inventoryInFlight else { return false }

        inventoryInFlight = true
        defer { if token == generation { inventoryInFlight = false } }
        guard let scoped = try? await service.project(machine: machine, project: project),
              token == generation, revision == grantRevisions[machine],
              // Another machine's answer may have moved this one.
              let index = machines.firstIndex(where: { $0.id == machine }),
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
    private var inventoryCacheKey: String { "pi.workspaceInventory.v1." + Data(host.utf8).base64EncodedString() }

    private func apply(_ granted: DeviceGrants, on machine: String) {
        let previous = permission(on: machine)
        guard grants[machine] != granted else { return }
        grants[machine] = granted
        grantRevisions[machine, default: 0] += 1
        let access = granted.permission
        if previous != access {
            accessRevisions[machine, default: 0] += 1
            if selected?.machine == machine {
                conversation?.setAccess(PhoneConversationAccess(access))
                if access != .control { rawTyping = false; rawText = "" }
                // An open begun under a different permission is never adopted.
                if access == .off || opening { closeScreen() }
            }
        }
        // What the cache kept from when it did allow this goes too.
        if access == .off { forget(machine) }
        if !granted.machineHome { filterHome(machine) }
    }

    /// Drops what was known of a machine this device may no longer see into.
    private func forget(_ machine: String) {
        if workspaceSelection?.host == host, workspaceSelection?.machine == machine { rememberWorkspaceSelection(nil) }
        if resumeScope?.machine == machine { resumeScope = nil }
        guard let index = machines.firstIndex(where: { $0.id == machine }) else { return }
        machines[index].agents = []
        machines[index].registeredProjects = []
        machines[index].worktrees = []
        machines[index].machineHome = nil
        storeInventoryCache()
    }

    private func filterHome(_ machine: String) {
        guard let index = machines.firstIndex(where: { $0.id == machine }), machines[index].machineHome != nil else { return }
        machines[index].agents.removeAll { $0.id.hasPrefix("ag-home-") }
        machines[index].machineHome = nil
        storeInventoryCache()
    }

    /// Reads every machine. False when that couldn't start, or what it read didn't count.
    @discardableResult func refresh() async -> Bool { await readMachines() != nil }

    /// Reads the machines, each shown as it answers, and says which did: once all have, or `machine`
    /// has, or the read has waited long enough for the slow ones. Those are still shown when they
    /// answer, and the next reads leave them out until then.
    private func readMachines(until machine: String? = nil) async -> Set<String>? {
        guard connected, let service, !inventoryInFlight else { return nil }
        inventoryInFlight = true
        loading = true
        refreshRevision += 1
        var skipping = roster == nil ? [] : rounds.reduce(into: Set<String>()) { $0.formUnion($1.unanswered) }
        if let machine { skipping.remove(machine) }
        let round = InventoryRound(
            number: refreshRevision, session: generation, grants: grantsRevision, projectOrder: projectOrderRevision,
            asked: (roster ?? []).subtracting(skipping), until: machine)
        rounds.append(round)
        let answers = service.inventory(skipping: skipping)
        return await withCheckedContinuation { waiting in
            round.waiting = waiting
            round.reader = Task {
                do {
                    for try await found in answers {
                        guard adopt(found, in: round) else { return }
                    }
                    try Task.checkCancellation()
                    finish(round)
                } catch { finish(round, failure: error) }
            }
            guard roster != nil else { return }
            Task { [patience] in
                try? await Task.sleep(for: patience)
                round.isPatient = false
                settle(round)
            }
        }
    }

    /// Lets the next read start when this one has waited long enough.
    private func settle(_ round: InventoryRound) {
        guard roster != nil, round.session == generation else { return }
        if let machine = round.until {
            if round.answered.contains(machine) { release(round, read: round.answered) }
        } else if !round.isPatient, !round.answered.isEmpty {
            release(round, read: round.answered)
        }
    }

    private func release(_ round: InventoryRound, read: Set<String>?) {
        guard let waiting = round.waiting else { return }
        round.waiting = nil
        loading = false
        inventoryInFlight = false
        storeInventoryCache()
        waiting.resume(returning: read)
    }

    /// The session changed: whatever its machines still answer counts for nothing.
    private func endRounds() {
        for round in rounds {
            round.reader?.cancel()
            round.waiting?.resume(returning: nil)
            round.waiting = nil
        }
        rounds = []
        projectsRemoved = [:]
        inventoryInFlight = false
    }

    private func finish(_ round: InventoryRound, failure: Error? = nil) {
        guard round.session == generation else { return }
        rounds.removeAll { $0 === round }
        if let failure {
            error = failure.localizedDescription
            machines = machines.map {
                round.answered.contains($0.id) ? $0
                    : $0.stale(error: "Cached inventory unavailable. Refresh to retry.", status: "error", metadataError: "Inventory refresh failed")
            }
        } else if roster == nil {
            machines.removeAll { !round.answered.contains($0.id) }
            grants = grants.filter { round.answered.contains($0.key) }
        }
        release(round, read: failure == nil ? round.answered : nil)
    }

    /// Shows one machine's answer. False when the whole read no longer counts.
    private func adopt(_ found: AgentMachine, in round: InventoryRound) -> Bool {
        guard round.session == generation else { return false }
        // Grants that changed while this was read are newer than what it says, and the rows may show
        // what this device can no longer see. Read again.
        guard round.grants == grantsRevision else {
            rounds.removeAll { $0 === round }
            release(round, read: nil)
            Task { await refresh() }
            return false
        }
        guard let found = AgentInventory(machines: [found]).normalized.machines.first, round.answered.insert(found.id).inserted,
              roster?.contains(found.id) != false, round.number > answeredIn[found.id] ?? 0
        else { settle(round); return true }
        answeredIn[found.id] = round.number
        if let granted = found.grants { apply(granted, on: found.id) }
        let shown = machines.first { $0.id == found.id }
        machines = Self.sorted(machines.filter { $0.id != found.id } + [merge(found, over: shown, in: round)])
        if selected?.machine == found.id, let agent { conversation?.triggers?.show(agent.triggers) }
        if round.waiting == nil { storeInventoryCache() }
        resume(on: found, in: round)
        settle(round)
        return true
    }

    /// The projects of `machine` removed since `round` began.
    private func removed(on machine: String, since round: InventoryRound) -> Set<String> {
        Set(projectsRemoved[machine, default: [:]].filter { $0.value >= round.number }.keys)
    }

    /// `machine` as it answered in `round`, with what it couldn't say kept from what is shown.
    private func merge(_ machine: AgentMachine, over shown: AgentMachine?, in round: InventoryRound) -> AgentMachine {
        var result = machine
        if let shown {
            if !machine.online || machine.metadataStatus == "error" {
                result = shown
                result.pending = false
                (result.online, result.protocolVersion, result.error, result.complete) =
                    (machine.online, machine.protocolVersion, machine.error, false)
                result.metadataStatus = machine.metadataStatus ?? "offline"
                result.metadataError = machine.metadataError ?? machine.error
            } else {
                let registered = Set(result.registeredProjects?.map(\.id) ?? [])
                if machine.projectListAuthoritative ?? (machine.metadataStatus == "complete") {
                    let disappeared = Set(shown.registeredProjects?.map(\.id) ?? []).subtracting(registered)
                    result = Self.withoutProjects(disappeared, in: result)
                } else if machine.metadataStatus == "partial", let projects = shown.registeredProjects {
                    // Partial metadata can update known rows but cannot prove that a project left.
                    result.registeredProjects = (result.registeredProjects ?? []) + projects.filter { !registered.contains($0.id) }
                }
                if machine.metadataStatus == "partial", let worktrees = shown.worktrees {
                    // Only a project whose worktrees weren't read keeps those shown before.
                    let retainedRoots = Set(result.registeredProjects?.map(\.id) ?? []).subtracting(machine.worktreesRead ?? [])
                    let observed = Set(result.worktrees?.map { WorkspaceLocation.key([$0.projectId, $0.id]) } ?? [])
                    result.worktrees = (result.worktrees ?? []) + worktrees.filter {
                        retainedRoots.contains($0.projectId) && !observed.contains(WorkspaceLocation.key([$0.projectId, $0.id]))
                    }
                }
            }
        }
        result = Self.withoutProjects(removed(on: machine.id, since: round), in: result)
        guard let projects = result.registeredProjects else { return result }
        // A failed identity read keeps the checkout's last-known identity (C1 Rev 2.1.2).
        result.registeredProjects = WorkspaceProject.keepingIdentities(projects, previous: shown?.registeredProjects)
        // Fetched across a reorder: its project order may predate it, so keep the one on screen.
        if round.projectOrder != projectOrderRevision || projectOrdersPending > 0,
           let order = shown?.registeredProjects?.map(\.id), let projects = result.registeredProjects {
            result.registeredProjects = Self.ordered(projects, by: order)
        }
        return result
    }

    private static func sorted(_ machines: [AgentMachine]) -> [AgentMachine] {
        machines.sorted {
            let left = $0.agents.contains { $0.phase == "dialog" },
                right = $1.agents.contains { $0.phase == "dialog" }
            return left != right ? left : $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    func open(machine: AgentMachine, agent: ControlledAgent, context token: Int, interactive: Bool = true) {
        guard token == generation, connected, permission(on: machine.id) != .off, machine.online, machine.metadataStatus != "error", let service else { return }
        resumeScope = nil
        let scope = AgentScope(host: host, machine: machine.id, agent: agent.id)
        // Replacing a chat can happen during restoration while its destination is appearing.
        // Publish a single selection change so the screen never interprets a tab switch as closing.
        closeCurrentScreen(nextSelection: scope)
        // A lifecycle reopen is not a navigation choice, so it never touches Recents or hidden entries.
        if interactive {
            // The newer choice wins: a tapped push still waiting must not end this session for another.
            pushScope = nil; pushUnreached = nil
            recordInteraction(scope)
            let project = machine.registeredProjects?.first { $0.id == agent.projectRoot && $0.available }
            rememberWorkspaceSelection(project.map {
                WorkspaceAgentDestination(host: host, machine: machine.id, project: $0.id, worktree: agent.worktreeId, agent: agent.id)
            })
        }
        if agent.isChat {
            error = nil
            let conversation = PhoneConversation(
                scope: scope, agent: agent, access: PhoneConversationAccess(selectedPermission), draft: drafts[scope.storageKey] ?? "",
                client: service.client(for: scope.machine),
                onDraftChange: { [weak self] text in self?.saveConversationDraft(text, scope: scope) })
            self.conversation = conversation
            conversation.setForeground(inventoryForeground)
            conversation.start()
            return
        }
        composer = composers[scope] ?? AgentComposer(text: drafts[scope.storageKey] ?? "")
        recoveries = savedRecoveries[scope.storageKey] ?? []
        let token = generation, visible = screen
        error = nil; opening = true
        Task { [weak self] in
            do {
                let opened = try await service.openTerminal(machine: scope.machine, agent: scope.agent)
                guard let self, token == self.generation, visible == self.screen, self.selected == scope,
                    self.permission(on: scope.machine) != .off
                else { opened.close(); return }
                self.opening = false
                self.terminal = opened
                self.streamId = opened.id
                self.read(opened)
            } catch {
                guard let self, token == self.generation, visible == self.screen else { return }
                self.opening = false
                self.error = error.localizedDescription
            }
        }
    }

    /// Shows a terminal as it is read, no faster than the screen draws it.
    private func read(_ stream: any AgentTerminalStream) {
        Task { [weak self] in
            while let event = await stream.next() {
                guard let self, self.streamId == stream.id else { stream.close(); return }
                self.receive(event, from: stream.id)
                while self.streamId == stream.id, self.terminalBytes > Self.maxUndrained {
                    try? await Task.sleep(for: .milliseconds(20))
                }
            }
        }
    }

    func openSignInTerminal(agentId: String, from scope: AgentScope) async {
        for attempt in 0..<4 {
            guard selected == scope, selectedPermission == .control else { return }
            await refresh()
            guard selected == scope, selectedPermission == .control else { return }
            if let machine = machines.first(where: { $0.id == scope.machine }),
                let agent = machine.agents.first(where: { $0.id == agentId && !$0.isChat })
            {
                open(machine: machine, agent: agent, context: generation)
                return
            }
            if attempt < 3 { try? await Task.sleep(for: .milliseconds(250)) }
        }
    }

    /// A tapped push: open its agent now, or once its machine lists it. `unreached` is asked, once,
    /// to go to that machine when there is no session, or the open one can't reach it.
    func openFromPush(host: String, machine: String, agent: String, unreached: @escaping () -> Void = {}) {
        pushScope = AgentScope(host: host, machine: machine, agent: agent)
        pushUnreached = unreached
        openPushScopeIfListed()
    }

    private func openPushScopeIfListed() {
        guard let scope = pushScope else { return }
        let machine = machines.first { $0.id == scope.machine }
        if !connected || machine.map({ !$0.online && !$0.pending }) == true {
            let unreached = pushUnreached
            pushUnreached = nil
            unreached?()
            return
        }
        guard scope.host == host, let machine, machine.online, machine.metadataStatus != "error",
            let agent = machine.agents.first(where: { $0.id == scope.agent })
        else { return }
        pushScope = nil
        pushUnreached = nil
        open(machine: machine, agent: agent, context: generation)
        if selected == scope { pushOpenRevision += 1 }
    }

    /// `answered` was read: opens the agent there that a tapped push, the last launch or a dropped
    /// session left to open.
    private func resume(on answered: AgentMachine, in round: InventoryRound) {
        if pushScope?.machine == answered.id { openPushScopeIfListed(); if pushScope == nil { return } }
        guard selected == nil else { return }
        if let destination = workspaceSelection {
            guard !removed(on: answered.id, since: round).contains(destination.project),
                  let (machine, agent) = destination.resolve(host: host, machines: [answered]) else { return }
            open(machine: machine, agent: agent, context: generation, interactive: false)
            return
        }
        guard let scope = resumeScope, scope.machine == answered.id else { return }
        resumeScope = nil
        guard scope.host == host,
            let machine = machines.first(where: { $0.id == scope.machine && $0.online && $0.metadataStatus != "error" }),
            let agent = machine.agents.first(where: { $0.id == scope.agent })
        else { return }
        open(machine: machine, agent: agent, context: generation, interactive: false)
    }

    private func rememberWorkspaceSelection(_ destination: WorkspaceAgentDestination?) {
        workspaceSelection = destination
        if let destination, let data = try? JSONEncoder().encode(destination) {
            defaults.set(data, forKey: Self.workspaceSelectionKey)
        } else {
            defaults.removeObject(forKey: Self.workspaceSelectionKey)
        }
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
        saveComposer(); screen += 1; opening = false
        conversation?.stop(); conversation = nil
        terminal?.close(); terminal = nil; lastInput = nil
        streamId = nil; claimedSize = nil; rawTyping = false; rawText = ""; composer = AgentComposer(); recoveries = []
        attachUpload = nil; attachState = .idle
        cols = 80; rows = 24; hasSize = false; resetTerminal()
        selected = nextSelection
    }

    private func saveConversationDraft(_ text: String, scope: AgentScope) {
        drafts[scope.storageKey] = text
        defaults.set(drafts, forKey: "pi.agentDrafts.v1")
    }

    /// The chat among a simulator's workspace's `agents` that an element goes to: the open one,
    /// which is the one used last, else the first.
    func simulatorChat(on machine: String, among agents: [String]) -> SimChat? {
        let known = machines.first { $0.id == machine }?.agents ?? []
        let chats = agents.compactMap { id in known.first { $0.id == id && $0.isChat } }
        let open = chats.first { selected?.machine == machine && selected?.agent == $0.id }
        guard let chat = open ?? chats.first else { return nil }
        let scope = AgentScope(host: host, machine: machine, agent: chat.id)
        return SimChat(name: chat.displayName) { [weak self] text in
            guard let self else { return }
            if let conversation, conversation.scope == scope {
                conversation.draft = SimPicked.draft(conversation.draft, adding: text)
            } else {
                saveConversationDraft(SimPicked.draft(drafts[scope.storageKey] ?? "", adding: text), scope: scope)
            }
        }
    }

    private func saveComposer() {
        // A chat agent's draft lives in its conversation and is saved as it changes.
        guard let selected, conversation == nil else { return }
        composers[selected] = composer
        drafts[selected.storageKey] = composer.text
        defaults.set(drafts, forKey: "pi.agentDrafts.v1")
    }

    private func persistRecovery() {
        guard !recoveryUnavailable else { return }
        do { defaults.set(try JSONEncoder().encode(savedRecoveries), forKey: "pi.agentRecovery.v1") } catch {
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
        guard token == screen, canSend, let scope = selected, let service, let submission = composer.begin() else {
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
        let token = generation, visible = screen, permissionToken = accessRevisions[scope.machine]
        Task { [weak self] in
            let result: AgentPromptResult
            var deliveryUncertain = false
            do {
                guard let self, token == self.generation, visible == self.screen,
                    permissionToken == self.accessRevisions[scope.machine], self.permission(on: scope.machine) == .control
                else {
                    throw AgentControlFailure(
                        message: "Agent selection or permission changed before sending. Text kept on this phone.")
                }
                result = try await service.prompt(machine: scope.machine, agent: scope.agent, text: submission.text)
            } catch { deliveryUncertain = true; result = AgentPromptResult(outcome: .failed, reason: "Delivery uncertain: " + error.localizedDescription) }
            guard let self else { return }
            let valid = token == self.generation && permissionToken == self.accessRevisions[scope.machine]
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
            self.defaults.set(self.drafts, forKey: "pi.agentDrafts.v1")
            if visible == self.screen && self.selected == scope {
                self.composer = origin
                if valid { await self.refresh() }
            }
        }
    }

    /// Uploads files to the open agent's machine in order, then adds their paths to that agent's
    /// draft without sending it, so the user writes the prompt around them.
    func attach(_ files: [AgentAttachment], screen token: Int) {
        guard token == screen, controlEnabled, !files.isEmpty, let scope = selected, let service else { return }
        if case .uploading = attachState { return }
        if let large = files.first(where: { $0.data.count > AgentAttachment.maxBytes }) {
            attachState = .failed("\(large.name) is larger than 20 MB.")
            return
        }
        attachState = .uploading(files.count == 1 ? "Attaching \(files[0].name)…" : "Attaching \(files.count) files…")
        let generationToken = generation, permissionToken = accessRevisions[scope.machine], upload = UUID()
        attachUpload = upload
        Task { [weak self] in
            var paths: [String] = []
            var failure: String?
            do {
                for file in files {
                    // The machine checks the permission itself, for every chunk.
                    guard let self, generationToken == self.generation,
                        permissionToken == self.accessRevisions[scope.machine], self.permission(on: scope.machine) == .control
                    else { throw AgentControlFailure(message: "Connection or permission changed while attaching. Attach again.") }
                    paths.append(try await service.attach(machine: scope.machine, file: file))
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
                    self.defaults.set(self.drafts, forKey: "pi.agentDrafts.v1")
                }
            }
            guard self.attachUpload == upload else { return }
            self.attachUpload = nil
            self.attachState = failure.map { .failed($0) } ?? .idle
        }
    }
    func dismissAttachError() { if case .failed = attachState { attachState = .idle } }

    func sendKey(_ key: AgentQuickKey, screen token: Int) {
        guard token == screen else { return }; input(Data(key.bytes))
    }
    /// Edits the agent's own input box, so drafts typed earlier (on any device) can be fixed.
    func sendEditKey(_ key: AgentEditKey, screen token: Int) {
        guard token == screen else { return }; input(Data(key.bytes))
    }
    // Called only while the terminal synthesizes a deliberate mouse-wheel event.
    func sendScroll(_ data: ArraySlice<UInt8>, screen token: Int) {
        guard token == screen, !data.isEmpty else { return }
        input(Data(data))
    }
    func sendRaw(screen token: Int) {
        guard token == screen, rawTyping, !rawText.isEmpty, rawText.utf8.count <= 65536 else { return }
        let text = rawText
        input(Data(text.utf8)) { [weak self] in if self?.rawText == text { self?.rawText = "" } }
    }
    /// Ask the agent's PTY to take the phone's geometry while this screen views it (Control only).
    /// Closing the stream releases the claim and the daemon restores the previous owner's size.
    func claimSize(cols: Int, rows: Int, screen token: Int) {
        guard token == screen, controlEnabled, let terminal else { return }
        let cols = min(max(cols, 20), 500), rows = min(max(rows, 8), 300)
        if let claimed = claimedSize, claimed.cols == cols, claimed.rows == rows, claimed.stream == terminal.id { return }
        claimedSize = (cols, rows, terminal.id)
        let visible = screen
        Task { [weak self] in
            do { try await terminal.claim(cols: cols, rows: rows) } catch {
                guard let self, visible == self.screen, self.streamId == terminal.id else { return }
                self.claimedSize = nil
                self.error = error.localizedDescription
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
    private func input(_ bytes: Data, sent: (@MainActor () -> Void)? = nil) {
        guard controlEnabled, let terminal, let scope = selected else { return }
        let visible = screen, permissionToken = accessRevisions[scope.machine], previous = lastInput
        lastInput = Task { [weak self] in
            await previous?.value
            do {
                guard let self, visible == self.screen, permissionToken == self.accessRevisions[scope.machine], self.controlEnabled
                else { return }
                try await terminal.input(bytes)
                guard visible == self.screen, permissionToken == self.accessRevisions[scope.machine] else { return }
                sent?()
                self.scheduleInputRefresh()
            } catch {
                guard let self, visible == self.screen else { return }
                self.error = error.localizedDescription
            }
        }
    }

    private func resetTerminal() {
        terminalChunks = []; terminalBytes = 0; terminalBaseCols = cols; terminalBaseRows = rows
        terminalEpoch = UUID(); terminalRevision += 1
    }
    private func apply(_ event: AgentTerminalEvent) {
        switch event {
        case .output(let data):
            terminalRevision += 1; terminalChunks.append(.output(data)); terminalBytes += data.count
        case .size(let cols, let rows):
            guard (1...2000).contains(cols), (1...1000).contains(rows) else { return }
            terminalChunks.append(.size(cols, rows)); terminalRevision += 1
            self.cols = cols; self.rows = rows; hasSize = true
        case .reset: resetTerminal()
        case .closed(let reason):
            streamId = nil; terminal = nil; rawTyping = false; rawText = ""; error = reason
        }
    }
    func drainTerminal() -> [AgentTerminalUpdate] {
        let chunks = terminalChunks; terminalChunks = []; terminalBytes = 0; return chunks
    }
}

/// One read of the machines, and what was so when it began.
@MainActor private final class InventoryRound {
    let number: Int
    let session: Int
    let grants: Int
    let projectOrder: Int
    /// The mesh's machines it asked.
    let asked: Set<String>
    /// The machine whose answer is enough for whoever is waiting.
    let until: String?
    var answered: Set<String> = []
    var isPatient = true
    var reader: Task<Void, Never>?
    /// Whoever asked for the read, until it is released.
    var waiting: CheckedContinuation<Set<String>?, Never>?

    init(number: Int, session: Int, grants: Int, projectOrder: Int, asked: Set<String>, until: String?) {
        (self.number, self.session, self.grants) = (number, session, grants)
        (self.projectOrder, self.asked, self.until) = (projectOrder, asked, until)
    }

    var unanswered: Set<String> { asked.subtracting(answered) }
}
