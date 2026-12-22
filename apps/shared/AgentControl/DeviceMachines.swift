import Foundation

/// The mesh's machines as this device knows them now, from its signed policy.
nonisolated final class MachineRoster: @unchecked Sendable {
    struct Machine: Equatable, Sendable {
        let id: String
        let name: String
    }
    private let lock = NSLock()
    private var current: [Machine]
    init(_ machines: [Machine] = []) { current = machines }
    var machines: [Machine] {
        get { lock.withLock { current } }
        set { lock.withLock { current = newValue } }
    }
}

/// The agent model's requests as the daemon's own, each to the machine it names: the one at the
/// session's other end, or any other through it. Machines authorize every request themselves.
nonisolated final class DeviceMachines: AgentService {
    /// Seconds a daemon has to answer.
    private enum Limit {
        static let read = 10.0
        static let layout = 5.0
        static let change = 65.0
        /// A launch and a prompt wait until the agent takes its input.
        static let delivery = 360.0
    }
    /// How many machines are asked for their inventory at once.
    private static let batch = 4
    private static let maxLayouts = 64
    /// How many saved layouts are read at once, over all machines. A device has 32 connections on its
    /// session, and terminals, prompts and launches need theirs while the tree refreshes.
    static let layoutReads = 8
    static let maxInput = 65_536

    let sessionMachine: String
    private let roster: MachineRoster
    private let clients: @Sendable (String) -> DaemonClient
    private let layoutSlots = Slots(layoutReads)

    init(sessionMachine: String, roster: MachineRoster, clients: @escaping @Sendable (String) -> DaemonClient) {
        self.sessionMachine = sessionMachine
        self.roster = roster
        self.clients = clients
    }

    func client(for machine: String) -> DaemonClient { clients(machine) }

    // MARK: Asking

    /// A daemon's answer. An `error` answer throws, and so does one that takes too long.
    private func ask(_ machine: String, _ request: DaemonRequest, within seconds: Double = Limit.read) async throws -> DaemonResponse {
        let client = clients(machine)
        var busy = [0.25, 0.5, 1, 2]
        while true {
            let reply = try await ReplyDeadline.within(seconds) { try await client.sendTracked(request) }
            guard case let .error(code, message, _) = reply else { return reply }
            // A machine at its limit ran nothing.
            guard code == "PEER_BUSY", !busy.isEmpty else { throw AgentControlFailure(message: message, code: code) }
            try await Task.sleep(for: .seconds(busy.removeFirst() * Double.random(in: 0.5...1)))
        }
    }

    private static func unexpected() -> AgentControlFailure {
        AgentControlFailure(message: "The machine answered in a way this app can't read. Update PurePoint on both.")
    }

    private func inventory(_ machine: String, _ kind: String, project: String? = nil) async throws -> InventoryReportPayload {
        guard case let .inventory(report) = try await ask(machine, .inventory(kind: kind, projectRoot: project)),
              report.projectRoot == project
        else { throw Self.unexpected() }
        return report
    }

    // MARK: The machines

    func grants() async throws -> DeviceGrants { try await grants(on: sessionMachine) }

    private func grants(on machine: String) async throws -> DeviceGrants {
        guard case let .deviceGrants(grants) = try await ask(machine, .deviceGrants(subscribe: false)) else { throw Self.unexpected() }
        return grants
    }

    @concurrent func inventory() async throws -> AgentInventory {
        let machines = roster.machines
        let read = await withTaskGroup(of: (Int, AgentMachine).self) { group in
            var next = 0, found: [(Int, AgentMachine)] = []
            func start() {
                guard next < machines.count else { return }
                let index = next
                next += 1
                group.addTask { (index, await self.read(machines[index])) }
            }
            for _ in 0..<Self.batch { start() }
            while let one = await group.next() {
                found.append(one)
                start()
            }
            return found
        }
        try Task.checkCancellation()
        return AgentInventory(machines: read.sorted { $0.0 < $1.0 }.map(\.1))
    }

    /// One machine: that it answers and what this device may do there, then its agents, then their
    /// projects, worktrees and saved layouts together. What fails is said on the machine.
    private func read(_ machine: MachineRoster.Machine) async -> AgentMachine {
        func unavailable(online: Bool, version: Int? = nil, grants: DeviceGrants? = nil, status: String, error: String) -> AgentMachine {
            AgentMachine(
                id: machine.id, name: machine.name, online: online, protocolVersion: version, error: error, complete: false,
                agents: [], registeredProjects: [], worktrees: [], metadataStatus: status, metadataError: error, grants: grants)
        }
        let version: Int, grants: DeviceGrants
        do {
            async let health = ask(machine.id, .health)
            async let allowed = self.grants(on: machine.id)
            guard case let .healthReport(_, _, protocolVersion, _) = try await health else { throw Self.unexpected() }
            (version, grants) = (protocolVersion, try await allowed)
        } catch {
            return unavailable(online: false, status: "offline", error: error.localizedDescription)
        }
        guard grants.permission != .off else {
            return AgentMachine(
                id: machine.id, name: machine.name, online: true, protocolVersion: version, error: nil, complete: true, agents: [],
                registeredProjects: [], worktrees: [], metadataStatus: "complete", metadataError: nil, projectListAuthoritative: true,
                grants: grants)
        }
        let agents: InventoryReportPayload
        do { agents = try await inventory(machine.id, "agents") } catch {
            return unavailable(
                online: true, version: version, grants: grants, status: "error", error: "Its agents couldn't be read. Refresh to retry.")
        }
        async let projects = try? inventory(machine.id, "projects")
        async let worktrees = try? inventory(machine.id, "worktrees")
        async let layouts = layouts(machine.id, agents, listsBrowsers: grants.permission == .control)
        async let home = home(machine.id, grants)
        let metadata = ProjectMetadata(projects: await projects, worktrees: await worktrees, agents: agents, layouts: await layouts)
        let homeFound = await home
        return AgentMachine(
            id: machine.id, name: machine.name, online: true, protocolVersion: version, error: nil, complete: agents.complete,
            agents: ((homeFound?.agents ?? []) + agents.agents).map(ControlledAgent.init), registeredProjects: metadata.projects,
            machineHome: homeFound?.project, worktrees: metadata.worktrees, metadataStatus: metadata.complete ? "complete" : "partial",
            metadataError: metadata.error, projectListAuthoritative: metadata.listAuthoritative, grants: grants)
    }

    /// The machine account's own workspace and the sessions in it, where this device may use it.
    private func home(_ machine: String, _ grants: DeviceGrants) async -> (project: WorkspaceProject, agents: [InventoryAgentPayload])? {
        guard grants.machineHome, case let .machineHome(home)? = try? await ask(machine, .openMachineHome),
              let report = try? await inventory(machine, "agents", project: home.scope), report.complete
        else { return nil }
        return (WorkspaceProject(id: home.scope, name: "Home", available: home.available, error: nil),
                report.agents.filter { $0.id.hasPrefix("ag-home-") && $0.projectRoot == home.scope })
    }

    /// Each available project's saved workspaces. One that can't be read is left out, and its
    /// agents are listed instead.
    private func layouts(
        _ machine: String, _ report: InventoryReportPayload, listsBrowsers: Bool
    ) async -> [String: [SavedWorkspace]] {
        let agents = Set(report.agents.map(\.id))
        return await withTaskGroup(of: (String, [SavedWorkspace])?.self) { group in
            for project in report.projects.filter(\.available).prefix(Self.maxLayouts) {
                group.addTask {
                    await self.layoutSlots.take()
                    var saved = Task.isCancelled ? nil : try? await self.layoutFile(machine, project.projectRoot).file.summaries
                    if listsBrowsers, let all = saved {
                        saved = await self.withOpenBrowsers(all, machine: machine, project: project.projectRoot, agents: agents)
                    }
                    await self.layoutSlots.give()
                    return saved.map { (project.projectRoot, $0) }
                }
            }
            return await group.reduce(into: [:]) { found, one in if let one { found[one.0] = one.1 } }
        }
    }

    /// `saved` with only the browser tabs the machine still has open: a saved tab outlives its
    /// browser. Asked only when a workspace has nothing else to show, and as saved if it can't be
    /// told (listing needs Control).
    private func withOpenBrowsers(
        _ saved: [SavedWorkspace], machine: String, project: String, agents: Set<String>
    ) async -> [SavedWorkspace] {
        let browserOnly = saved.contains { workspace in
            workspace.browserTabs?.isEmpty == false
                && !workspace.panes.joined().contains { $0.map(agents.contains) ?? false }
        }
        guard browserOnly,
              case let .browserTabs(tabs)? = try? await ask(machine, .browser(projectRoot: project, op: .list), within: Limit.layout)
        else { return saved }
        let open = Set(tabs.map(\.tabId))
        return saved.map { workspace in
            var workspace = workspace
            workspace.browserTabs = workspace.browserTabs?.filter(open.contains)
            return workspace
        }
    }

    // MARK: One project

    /// Its worktrees, or its agents, all of them, from a machine that has it open.
    private func scoped(_ machine: String, _ kind: String, project: String) async throws -> InventoryReportPayload {
        let report = try await inventory(machine, kind, project: project)
        guard report.complete, report.projects.count == 1, let found = report.projects.first, found.projectRoot == project, found.available,
              report.agents.allSatisfy({ $0.projectRoot == project }), report.worktrees.allSatisfy({ $0.projectRoot == project })
        else { throw AgentControlFailure(message: "This project couldn't be read whole. Refresh and try again.") }
        return report
    }

    /// Its registration on the machine. An unavailable project can only be removed or converted.
    private func registered(_ machine: String, project: String, available: Bool = true) async throws -> InventoryProjectPayload {
        guard let found = try await inventory(machine, "projects").projects.first(where: { $0.projectRoot == project }),
              found.available || !available
        else { throw AgentControlFailure(message: "That project isn't open on the machine any more. Refresh and try again.") }
        return found
    }

    func project(machine: String, project: String) async throws -> WorkspaceInventory {
        async let registration = registered(machine, project: project)
        async let agents = scoped(machine, "agents", project: project)
        async let worktrees = scoped(machine, "worktrees", project: project)
        return WorkspaceInventory(
            machine: machine, project: WorkspaceProject(try await registration), agents: try await agents.agents.map(ControlledAgent.init),
            worktrees: try await worktrees.worktrees.map(WorkspaceWorktree.init))
    }

    func catalog(machine: String, project: String, home: Bool) async throws -> WorkspaceCatalog {
        // Home's configuration is the machine's own.
        guard case let .configReport(_, configured, terminalAvailable) = try await ask(machine, .getConfig(projectRoot: project)) else {
            throw Self.unexpected()
        }
        let agents = configured.map { WorkspaceCatalog.Agent(id: $0.agentType, name: $0.name, available: $0.available ?? false) }
        guard !home else { return WorkspaceCatalog(agents: agents, presets: [], terminalAvailable: terminalAvailable, complete: true) }
        guard case let .agentDefList(defs)? = try? await ask(machine, .listAgentDefs(projectRoot: project)) else {
            return WorkspaceCatalog(agents: agents, presets: [], terminalAvailable: terminalAvailable, complete: false)
        }
        // Presets that run a command or fill in a template need the desktop's form.
        let presets = defs.compactMap { def -> WorkspaceCatalog.Preset? in
            guard (def.command ?? "").isEmpty, (def.template ?? "").isEmpty, let prompt = def.inlinePrompt,
                  !prompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, prompt.utf8.count <= Self.maxInput,
                  agents.contains(where: { $0.id == def.agentType && $0.available })
            else { return nil }
            return .init(id: def.name, name: def.name, agentType: def.agentType, prompt: prompt)
        }
        return WorkspaceCatalog(agents: agents, presets: presets, terminalAvailable: terminalAvailable, complete: true)
    }

    // MARK: Layouts

    /// The saved layout and when it was written: -1 when there is none.
    private func layoutFile(_ machine: String, _ project: String) async throws -> (file: WorkspaceLayoutFile, modifiedMs: Int64) {
        do {
            let request = DaemonRequest.fsRead(path: WorkspaceLayoutFile.path(project: project), maxBytes: WorkspaceLayoutFile.maxReadBytes)
            guard case let .fsReadResult(_, data, _, modifiedMs, truncated) = try await ask(machine, request, within: Limit.layout), !truncated
            else { throw AgentControlFailure(message: "The saved workspaces couldn't be read whole.") }
            return (try WorkspaceLayoutFile(data), modifiedMs)
        } catch let error as AgentControlFailure where error.code == "not_found" {
            return (try WorkspaceLayoutFile(nil), -1)
        }
    }

    /// Writes `change`, over again when the desktop wrote first. A change that finds nothing to do
    /// writes nothing.
    private func updateLayout(_ machine: String, _ project: String, _ change: (WorkspaceLayoutFile) throws -> Bool) async throws {
        let path = WorkspaceLayoutFile.path(project: project)
        for _ in 0..<3 {
            let (file, modifiedMs) = try await layoutFile(machine, project)
            guard try change(file) else { return }
            if modifiedMs == -1 {
                guard case let .fsStatResult(stat) = try await ask(machine, .fsStat(path: path), within: Limit.layout),
                      stat.supportsExclusiveCreate == true
                else { throw AgentControlFailure(message: "Update PurePoint on that machine to save its workspaces.") }
                if stat.exists { continue }
            }
            do {
                let write = DaemonRequest.fsWrite(path: path, data: try file.encoded(), expectedModifiedMs: modifiedMs, createDirs: true)
                guard case .fsWriteResult = try await ask(machine, write, within: Limit.layout) else { throw Self.unexpected() }
                return
            } catch let error as AgentControlFailure where error.code == "conflict" {}
        }
        throw AgentControlFailure(message: "The workspace kept changing on that machine. Refresh and try again.")
    }

    /// An agent of the project, whose worktree says which workspaces it can be in.
    private func anchor(_ machine: String, _ project: String, _ agent: String) async throws -> InventoryAgentPayload {
        guard let found = try await scoped(machine, "agents", project: project).agents.first(where: { $0.id == agent }) else {
            throw AgentControlFailure(message: "That agent is no longer in this project. Refresh and try again.")
        }
        return found
    }

    func layout(machine: String, project: String, agent: String) async throws -> AgentWorkspaceLayout {
        async let anchor = anchor(machine, project, agent)
        async let layout = layoutFile(machine, project)
        return try await layout.file.layout(agent: agent, worktree: anchor.worktreeId)
    }

    func layout(machine: String, project: String, workspace: String) async throws -> AgentWorkspaceLayout {
        async let registration = registered(machine, project: project)
        async let layout = layoutFile(machine, project)
        _ = try await registration
        return try await layout.file.layout(workspace: workspace)
    }

    func selectTab(
        machine: String, project: String, workspace: String, anchor: String, selection: AgentWorkspaceLayout.Selection
    ) async throws {
        let worktree = try await self.anchor(machine, project, anchor).worktreeId
        try await updateLayout(machine, project) {
            try $0.select(selection, workspace: workspace, anchor: anchor, worktree: worktree)
        }
    }

    // MARK: Changes

    /// A change ready to send, checked against the machine's inventory first.
    private struct Prepared {
        let request: DaemonRequest
        var limit = Limit.change
        var placement: (AgentWorkspacePlacement, worktree: String?, saved: Bool)?
    }

    func perform(_ request: WorkspaceRequest) async -> WorkspaceOperation {
        func result(_ state: String, _ message: String?, _ detail: WorkspaceOperation.Detail? = nil) -> WorkspaceOperation {
            WorkspaceOperation(operationId: request.id, state: state, message: message, detail: detail)
        }
        let prepared: Prepared
        do { prepared = try await prepare(request) } catch { return result("failed", error.localizedDescription) }
        let reply: DaemonResponse
        do { reply = try await ask(request.machine, prepared.request, within: prepared.limit) } catch {
            if Self.neverRan(error, request) { return result("failed", error.localizedDescription) }
            return result("uncertain", "\(error.localizedDescription) The change may still have been made. Refresh the workspace before trying again.")
        }
        switch reply {
        case let .spawnResult(worktree, agent, _):
            let detail = WorkspaceOperation.Detail(agentId: agent, worktreeId: worktree)
            guard let placement = prepared.placement else { return result("succeeded", nil, detail) }
            do {
                try await place(agent, in: worktree, request, placement)
                return result("succeeded", nil, detail)
            } catch {
                return result("succeeded", "Agent started. Could not confirm its pane placement. \(error.localizedDescription)", detail)
            }
        case let .createWorktreeResult(worktree):
            return result("succeeded", nil, .init(agentId: nil, worktreeId: worktree))
        case let .worktreeFetchFailed(failure):
            // Nothing was created. Starting from the local tip instead is the person's choice.
            return result("failed", "Could not fetch \(failure.base) from the remote: \(failure.reason)", .init(
                agentId: nil, worktreeId: nil,
                fetchFailed: .init(base: failure.base, reason: failure.reason, localTip: failure.localTip)))
        case let .renameResult(agent, _):
            return result("succeeded", nil, .init(agentId: agent, worktreeId: nil))
        case .killResult:
            return result("succeeded", nil)
        case let .projectRemoved(_, _, _, killed):
            let stopped = killed.count
            return result("succeeded", stopped == 0 ? nil
                : "Stopped \(stopped) session\(stopped == 1 ? "" : "s") that could not be saved for resume.")
        case let .worktreeMigration(migration):
            return result("succeeded", nil, .init(agentId: nil, worktreeId: nil, migration: .init(
                applied: migration.report.applied, alreadyMigrated: migration.report.alreadyMigrated, backup: migration.report.backup,
                worktrees: migration.report.worktrees.map { .init(worktreeId: $0.worktreeId, branch: $0.branch) },
                recoveryNeeded: migration.recoveryNeeded)))
        case let .deleteWorktreeResult(_, _, directoryRemoved, branchDeleted, error):
            guard directoryRemoved, error == nil else {
                return result("failed", error ?? "The daemon could not remove the worktree directory.")
            }
            return result("succeeded", branchDeleted ? nil : "The worktree directory was removed, but its local branch remains.")
        case let .projectOrder(roots):
            return result("succeeded", nil, .init(agentId: nil, worktreeId: nil, projectIds: roots))
        default:
            return result("uncertain", "\(Self.unexpected().message) The change may still have been made.")
        }
    }

    /// Codes a machine answers before it runs anything.
    private static let refusals: Set<String> = [
        "not_granted", "NOT_IN_MESH", "PARSE_ERROR", "PEER_BUSY", "PEER_IDENTITY", "PEER_UNREACHABLE", "PEER_VERSION",
    ]
    private static func neverRan(_ error: Error, _ request: WorkspaceRequest) -> Bool {
        if let failure = error as? DaemonSendFailure { return !failure.mayHaveReachedDaemon }
        guard let code = (error as? AgentControlFailure)?.code else { return false }
        // A refused conversion changed nothing, and converting again is safe.
        if case .migrateWorktrees = request.action { return !MeshErrors.sessionCodes.contains(code) }
        return refusals.contains(code)
    }

    private func prepare(_ request: WorkspaceRequest) async throws -> Prepared {
        let (machine, project) = (request.machine, request.project)
        switch request.action {
        case let .reorderProjects(roots):
            return Prepared(request: .reorderProjects(projectRoots: roots))
        case .removeProject:
            _ = try await registered(machine, project: project, available: false)
            // Agents that can resume are kept; the machine says which sessions it had to stop.
            return Prepared(request: .removeProject(projectRoot: project, suspendAgents: true))
        case let .migrateWorktrees(apply):
            _ = try await registered(machine, project: project, available: false)
            return Prepared(request: .migrateWorktrees(projectRoot: project, apply: apply))
        case let .rename(agent, name):
            try await belongs(agent, request)
            return Prepared(request: .rename(projectRoot: project, agentId: agent, name: name))
        case let .stop(agent):
            try await belongs(agent, request)
            return Prepared(request: .kill(projectRoot: project, target: .agent(agent)))
        case let .removeWorktreeLocal(worktree):
            guard try await scoped(machine, "worktrees", project: project).worktrees.contains(where: { $0.id == worktree }) else {
                throw Self.worktreeGone
            }
            return Prepared(request: .deleteWorktree(projectRoot: project, worktreeId: worktree, localOnly: true))
        case let .createWorktree(name, parent, base):
            _ = try await registered(machine, project: project)
            guard let parent else {
                return Prepared(request: .createWorktree(
                    projectRoot: project, name: name, fetchBase: base == .fetched, allowLocalBase: base == .localTip))
            }
            try await active(parent, request)
            return Prepared(request: .nestedWorktree(
                projectRoot: project, parentWorktreeId: parent, request: .createWorktree(projectRoot: project, name: name)))
        case let .terminal(worktree, placement):
            guard try await catalog(machine: machine, project: project, home: request.home).terminalAvailable else {
                throw AgentControlFailure(message: "That machine can't open a terminal here.")
            }
            return try await launch(request, agent: "terminal", prompt: "", worktree, placement)
        case let .spawn(agentType, preset, worktree, placement):
            let catalog = try await catalog(machine: machine, project: project, home: request.home)
            guard catalog.agents.contains(where: { $0.id == agentType && $0.available }) else {
                throw AgentControlFailure(message: "That agent isn't available on the machine any more.")
            }
            let chosen = catalog.presets.first { $0.id == preset && $0.agentType == agentType }
            guard preset == nil || chosen != nil else {
                throw AgentControlFailure(message: "That preset isn't available on the machine any more.")
            }
            return try await launch(request, agent: agentType, prompt: chosen?.prompt ?? "", worktree, placement)
        }
    }

    private func launch(
        _ request: WorkspaceRequest, agent: String, prompt: String, _ worktree: String?, _ placement: AgentWorkspacePlacement?
    ) async throws -> Prepared {
        if request.home {
            guard worktree == nil, placement == nil, let id = UUID(uuidString: request.id) else {
                throw AgentControlFailure(message: "Home launches start at the machine account's root.")
            }
            let launch = DaemonRequest.spawn(projectRoot: "", prompt: prompt, agent: agent, root: true)
            return Prepared(request: .spawnMachineHome(scope: request.project, requestId: id, launch: launch), limit: Limit.delivery)
        }
        if let worktree { try await active(worktree, request) } else { _ = try await registered(request.machine, project: request.project) }
        var placed: (AgentWorkspacePlacement, worktree: String?, saved: Bool)?
        if let placement {
            guard try await anchor(request.machine, request.project, placement.anchorAgentId).worktreeId == worktree else {
                throw AgentControlFailure(message: "The target pane is in another worktree.")
            }
            let saved = try await layoutFile(request.machine, request.project).file.validate(placement, worktree: worktree)
            placed = (placement, worktree, saved)
        }
        let spawn = DaemonRequest.spawn(
            projectRoot: request.project, prompt: prompt, agent: agent, root: worktree == nil, worktree: worktree)
        return Prepared(request: spawn, limit: Limit.delivery, placement: placed)
    }

    private func place(
        _ agent: String, in started: String?, _ request: WorkspaceRequest, _ target: (AgentWorkspacePlacement, worktree: String?, saved: Bool)
    ) async throws {
        guard started == target.worktree else { throw AgentControlFailure(message: "The agent started in another worktree.") }
        // A workspace nobody saved exists only while its agent does.
        if !target.saved {
            let anchor = try await anchor(request.machine, request.project, target.0.anchorAgentId)
            guard anchor.state == "running", anchor.worktreeId == target.worktree else {
                throw AgentControlFailure(message: "The agent anchoring this workspace is no longer there.")
            }
        }
        try await updateLayout(request.machine, request.project) {
            try $0.place(agent, target.0, worktree: target.worktree, requireSaved: target.saved)
        }
    }

    private static let worktreeGone = AgentControlFailure(message: "That worktree is no longer active. Refresh and try again.")

    private func active(_ worktree: String, _ request: WorkspaceRequest) async throws {
        let worktrees = try await scoped(request.machine, "worktrees", project: request.project).worktrees
        guard worktrees.contains(where: { $0.id == worktree && $0.status == "active" }) else { throw Self.worktreeGone }
    }

    private func belongs(_ agent: String, _ request: WorkspaceRequest) async throws {
        let agents = request.home
            ? try await inventory(request.machine, "agents", project: request.project).agents
            : try await scoped(request.machine, "agents", project: request.project).agents
        guard agents.contains(where: { $0.id == agent }) else {
            throw AgentControlFailure(message: "That agent is no longer in this project. Refresh and try again.")
        }
    }

    // MARK: Agents

    /// Home's agents are listed apart from the projects'.
    private func find(_ agent: String, on machine: String) async throws -> InventoryAgentPayload {
        var scope: String?
        if agent.hasPrefix("ag-home-") {
            guard case let .machineHome(home) = try await ask(machine, .openMachineHome) else { throw Self.unexpected() }
            scope = home.scope
        }
        guard let found = try await inventory(machine, "agents", project: scope).agents.first(where: { $0.id == agent }) else {
            throw AgentControlFailure(message: "That agent is no longer on the machine. Refresh and try again.")
        }
        return found
    }

    func prompt(machine: String, agent: String, text: String) async throws -> AgentPromptResult {
        guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty, text.utf8.count <= Self.maxInput else {
            return AgentPromptResult(outcome: .blocked, reason: "A prompt is 1 to 65,536 bytes.")
        }
        let screenAware: Bool
        do {
            let found = try await find(agent, on: machine)
            screenAware = found.screenAware == true
            if screenAware, found.phase != "input_ready" {
                return AgentPromptResult(
                    outcome: .blocked,
                    reason: found.phase == "dialog" ? "Agent is waiting on a prompt. Use the keys."
                        : "Agent input is \(found.phase?.replacingOccurrences(of: "_", with: " ") ?? "not ready"). Use the keys or wait.")
            }
        } catch { return AgentPromptResult(outcome: .blocked, reason: error.localizedDescription) }
        do {
            let reply = try await ask(machine, .input(agentId: agent, data: Data(text.utf8), submit: true), within: Limit.delivery)
            guard case .ok = reply else { throw Self.unexpected() }
            return AgentPromptResult(outcome: screenAware ? .confirmed : .sent, reason: nil)
        } catch let error as DaemonSendFailure where !error.mayHaveReachedDaemon {
            return AgentPromptResult(outcome: .blocked, reason: error.localizedDescription)
        } catch let error as AgentControlFailure {
            switch error.code {
            case nil: throw error
            case let code? where Self.refusals.contains(code):
                return AgentPromptResult(outcome: .blocked, reason: error.message)
            // Enter emptied the input box: the agent took the turn and only its echo wasn't seen.
            case "DELIVERY_UNCONFIRMED":
                return AgentPromptResult(outcome: .sent, reason: "Submitted, but the agent's screen did not echo it. Check the terminal before sending again.")
            case "DELIVERY_UNKNOWN":
                return AgentPromptResult(outcome: .failed, reason: "Delivery unknown: the agent's input box could not be checked after Enter. Check the terminal: the prompt may have been submitted or may still be in its input box.")
            default:
                return AgentPromptResult(outcome: .failed, reason: error.message)
            }
        }
    }

    func attach(machine: String, upload: String, name: String, offset: Int, data: Data, done: Bool) async throws -> AgentAttachReply {
        let request = DaemonRequest.attachFile(uploadId: upload, name: name, offset: offset, data: data, done: done)
        guard case let .attachFileResult(received, path) = try await ask(machine, request, within: Limit.change) else { throw Self.unexpected() }
        return AgentAttachReply(received: Int(received), path: path)
    }

    func openTerminal(machine: String, agent: String) async throws -> any AgentTerminalStream {
        let id = UUID().uuidString.lowercased()
        let (connection, first) = try await open(machine, .attach(agentId: agent, clientId: id))
        return DeviceTerminalStream(id: id, agent: agent, connection: connection, first: first)
    }

    func openBrowser(machine: String, project: String, tab: String) async throws -> (tab: BrowserTabInfo, stream: any AgentBrowserStream) {
        let (connection, first) = try await open(machine, .browserAttach(projectRoot: project, tabId: tab))
        guard case let .browserAttached(info) = first else {
            connection.close()
            throw Self.unexpected()
        }
        return (info, DeviceBrowserStream(project: project, connection: connection))
    }

    /// Starts a stream and reads its first answer; a refusal throws.
    private func open(_ machine: String, _ request: DaemonRequest) async throws -> (DeviceStream, DaemonResponse) {
        let client = clients(machine)
        var busy = [0.25, 0.5, 1, 2]
        while true {
            let (stream, reader) = try await client.connect()
            let connection = DeviceStream(stream: stream, reader: reader)
            do {
                // Closing the stream is what ends a read under way.
                let first = try await withTaskCancellationHandler {
                    try await ReplyDeadline.within(Limit.read) {
                        try await withTaskCancellationHandler {
                            try await DaemonClient.write(request, to: stream)
                            return DaemonClient.parse(try await reader.readLine())
                        } onCancel: { connection.close() }
                    }
                } onCancel: { connection.close() }
                guard case let .error(code, message, _) = first else { return (connection, first) }
                throw AgentControlFailure(message: message, code: code)
            } catch let error as AgentControlFailure where error.code == "PEER_BUSY" && !busy.isEmpty {
                connection.close()
                try await Task.sleep(for: .seconds(busy.removeFirst() * Double.random(in: 0.5...1)))
            } catch {
                connection.close()
                throw error
            }
        }
    }
}

/// Lets a number of tasks run at once; the rest wait their turn.
private actor Slots {
    private var free: Int
    private var waiting: [CheckedContinuation<Void, Never>] = []

    init(_ count: Int) { free = count }

    func take() async {
        if free > 0 { free -= 1 } else { await withCheckedContinuation { waiting.append($0) } }
    }

    func give() {
        if waiting.isEmpty { free += 1 } else { waiting.removeFirst().resume() }
    }
}

// MARK: - Streams

/// A daemon connection that stays open: read by one task, written by any, closed once.
private nonisolated final class DeviceStream: @unchecked Sendable {
    private let stream: any DaemonByteStream
    private let reader: DaemonLineReader
    private let lock = NSLock()
    private var closed = false

    init(stream: any DaemonByteStream, reader: DaemonLineReader) {
        self.stream = stream
        self.reader = reader
    }
    deinit { stream.close() }

    var isClosed: Bool { lock.withLock { closed } }

    @concurrent func read() async throws -> DaemonResponse { DaemonClient.parse(try await reader.readLine()) }
    @concurrent func send(_ request: DaemonRequest) async throws { try await DaemonClient.write(request, to: stream) }

    func close() {
        lock.withLock { closed = true }
        stream.close()
    }
}

private nonisolated final class DeviceTerminalStream: AgentTerminalStream, @unchecked Sendable {
    let id: String
    private let agent: String
    private let connection: DeviceStream
    /// Read only by the one task that calls `next`.
    private var first: DaemonResponse?
    private var over = false

    init(id: String, agent: String, connection: DeviceStream, first: DaemonResponse) {
        self.id = id
        self.agent = agent
        self.connection = connection
        self.first = first
    }

    func next() async -> AgentTerminalEvent? {
        while !over, !connection.isClosed {
            let frame: DaemonResponse
            if let first {
                self.first = nil
                frame = first
            } else {
                do { frame = try await connection.read() } catch {
                    over = true
                    guard !connection.isClosed else { return nil }
                    connection.close()
                    return .closed("Agent terminal ended.")
                }
            }
            switch frame {
            case let .output(_, data): return .output(data)
            case let .ptySize(cols, rows, _): return .size(cols: cols, rows: rows)
            case .resync: return .reset
            case let .error(_, message, _):
                over = true
                connection.close()
                return .closed(message)
            default: continue
            }
        }
        return nil
    }

    func input(_ bytes: Data) async throws {
        guard !bytes.isEmpty, bytes.count <= DeviceMachines.maxInput else {
            throw AgentControlFailure(message: "Terminal input is limited to 64 KiB.")
        }
        try await connection.send(.input(agentId: agent, data: bytes))
    }

    func claim(cols: Int, rows: Int) async throws { try await connection.send(.claimSize(cols: cols, rows: rows)) }
    func close() { connection.close() }
}

private nonisolated final class DeviceBrowserStream: AgentBrowserStream, @unchecked Sendable {
    private let project: String
    private let connection: DeviceStream
    /// Set only by the one task that calls `next`.
    private var over = false

    init(project: String, connection: DeviceStream) {
        self.project = project
        self.connection = connection
    }

    func next() async -> AgentBrowserEvent? {
        while !over, !connection.isClosed {
            let frame: DaemonResponse
            do { frame = try await connection.read() } catch {
                over = true
                guard !connection.isClosed else { return nil }
                connection.close()
                return .closed("Browser connection lost.", lost: true)
            }
            switch frame {
            case let .browserFrame(frame): return .frame(frame)
            case let .browserTabState(tab): return .state(tab)
            case let .error(code, message, _):
                guard MeshErrors.sessionCodes.contains(code) else { return .error(message) }
                over = true
                connection.close()
                return .closed(message, lost: true)
            case .browserTabClosed:
                over = true
                connection.close()
                return .closed("Browser tab closed.", lost: false)
            default: continue
            }
        }
        return nil
    }

    func send(_ op: BrowserOp) async throws { try await connection.send(.browser(projectRoot: project, op: op)) }
    func close() { connection.close() }
}

// MARK: - Inventory as the screens read it

/// A machine's projects and worktrees, and how far they can be trusted: a registration changing
/// between the reads leaves reports that are each whole but don't agree.
private nonisolated struct ProjectMetadata {
    let projects: [WorkspaceProject]
    let worktrees: [WorkspaceWorktree]
    let complete: Bool
    /// Whether a project missing here has left the machine.
    let listAuthoritative: Bool
    let error: String?

    init(projects: InventoryReportPayload?, worktrees: InventoryReportPayload?, agents: InventoryReportPayload, layouts: [String: [SavedWorkspace]]) {
        let rows = projects?.projects ?? []
        let availability = Dictionary(rows.map { ($0.projectRoot, $0.available) }, uniquingKeysWith: { first, _ in first })
        func agree(_ others: [InventoryProjectPayload]) -> Bool {
            Dictionary(others.map { ($0.projectRoot, $0.available) }, uniquingKeysWith: { first, _ in first }) == availability
        }
        let agreed = projects != nil && worktrees.map { report in
            agree(report.projects) && report.worktrees.allSatisfy { availability[$0.projectRoot] == true }
        } == true && agree(agents.projects)
        complete = agreed && projects?.complete == true && worktrees?.complete == true
        let unavailable = rows.filter { !$0.available }
        let known = agreed && !unavailable.isEmpty && projects?.complete == false && worktrees?.complete == false
        listAuthoritative = complete || known
        error = complete ? nil
            : known ? "Unavailable projects: \(unavailable.map { $0.name.isEmpty ? $0.projectRoot : $0.name }.joined(separator: ", "))."
            : "Project metadata incomplete; refresh to retry"
        self.projects = rows.map { row in
            var project = WorkspaceProject(row)
            project.workspaces = layouts[row.projectRoot]
            return project
        }
        self.worktrees = (worktrees?.worktrees ?? []).map(WorkspaceWorktree.init)
    }
}

nonisolated extension WorkspaceProject {
    init(_ entry: InventoryProjectPayload) {
        self.init(id: entry.projectRoot, name: entry.name, available: entry.available, error: entry.error,
                  identity: entry.identity.isReported ? entry.identity : nil)
    }
}

nonisolated extension WorkspaceWorktree {
    init(_ entry: InventoryWorktreePayload) {
        self.init(projectId: entry.projectRoot, id: entry.id, name: entry.name, path: entry.path, branch: entry.branch,
                  parentWorktreeId: entry.parentWorktreeId, baseBranch: entry.baseBranch, status: entry.status,
                  agentIds: entry.agentIds, gitProjectId: entry.projectId)
    }
}

nonisolated extension ControlledAgent {
    init(_ entry: InventoryAgentPayload) {
        self.init(id: entry.id, name: entry.name, agentType: entry.agentType, state: entry.state, projectRoot: entry.projectRoot,
                  worktreeId: entry.worktreeId, screenAware: entry.screenAware == true, phase: entry.phase, idleSeconds: entry.idleSeconds,
                  startedAt: entry.startedAt, signal: entry.signal, mode: entry.mode, cwd: entry.cwd)
    }
}
