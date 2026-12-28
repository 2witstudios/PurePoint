import Foundation
import Observation

/// The saved prompts, agents and swarms of the open projects, on one daemon: what the Agents & skills
/// page lists and the palettes offer. Each list loads and fails on its own.
@Observable
@MainActor
final class DefinitionsState {
    enum List: CaseIterable, Hashable { case prompts, agents, swarms }

    var prompts: [SavedPrompt] = []
    var agents: [AgentDefinition] = []
    var swarms: [SwarmDefinition] = []

    /// Why the last load of a list failed, for a project or altogether.
    private(set) var errors: [List: String] = [:]
    /// The lists a load has answered for, successfully or not.
    private(set) var loaded: Set<List> = []

    @ObservationIgnored private let client: DaemonClient
    /// Counts each list's loads, so only the newest one's answer shows.
    @ObservationIgnored private var loads: [List: Int] = [:]

    init(client: DaemonClient = DaemonEndpoint.local.makeClient()) {
        self.client = client
    }

    // MARK: - Loading

    func loadAll(projectRoots: [String]) async {
        async let t: () = loadTemplates(projectRoots: projectRoots)
        async let a: () = loadAgentDefs(projectRoots: projectRoots)
        async let s: () = loadSwarmDefs(projectRoots: projectRoots)
        _ = await (t, a, s)
    }

    func loadTemplates(projectRoots: [String]) async {
        let found = await load(.prompts, from: projectRoots, current: prompts, root: \.root) {
            try await self.listPrompts(root: $0)
        }
        if let found { prompts = found.sorted { $0.name < $1.name } }
    }

    func loadAgentDefs(projectRoots: [String]) async {
        let found = await load(.agents, from: projectRoots, current: agents, root: \.root) {
            try await self.listAgents(root: $0)
        }
        if let found { agents = found.sorted { $0.name < $1.name } }
    }

    func loadSwarmDefs(projectRoots: [String]) async {
        let found = await load(.swarms, from: projectRoots, current: swarms, root: \.root) {
            try await self.listSwarms(root: $0)
        }
        if let found { swarms = found.sorted { $0.name < $1.name } }
    }

    /// Asked for in place of a project where there is none: the items of every project.
    nonisolated static let noProject = ""

    nonisolated static func asked(_ projectRoots: [String]) -> [String] {
        projectRoots.isEmpty ? [noProject] : projectRoots
    }

    /// Every project's items, one of every project once. A project that can't be read keeps what it
    /// listed before and doesn't hide the others. Nil when a newer load has begun.
    private func load<Item: Identifiable>(
        _ list: List, from roots: [String], current: [Item], root: KeyPath<Item, String?>,
        read: (String) async throws -> [Item]
    ) async -> [Item]? where Item.ID == String {
        loads[list, default: 0] += 1
        let load = loads[list]
        var found: [Item] = []
        var failure: String?
        for project in Self.asked(roots) {
            let items: [Item]
            do {
                items = try await read(project)
            } catch {
                failure = error.localizedDescription
                items = current.filter { $0[keyPath: root] == project }
            }
            found += items.filter { item in !found.contains { $0.id == item.id } }
        }
        guard load == loads[list] else { return nil }
        if errors[list] != failure { errors[list] = failure }
        loaded.insert(list)
        return found
    }

    func listPrompts(root: String) async throws -> [SavedPrompt] {
        let response = try await client.send(.listTemplates(projectRoot: root))
        guard case .templateList(let templates) = response else { throw AgentControlFailure(response) }
        return templates.map { info in
            var prompt = SavedPrompt(from: info)
            prompt.root = root
            if info.source != "global" { (prompt.projectRoot, prompt.projectName) = (root, Self.projectName(root)) }
            return prompt
        }
    }

    func listAgents(root: String) async throws -> [AgentDefinition] {
        let response = try await client.send(.listAgentDefs(projectRoot: root))
        guard case .agentDefList(let defs) = response else { throw AgentControlFailure(response) }
        return defs.map { info in
            var def = AgentDefinition(from: info)
            def.root = root
            if info.scope != "global" { (def.projectRoot, def.projectName) = (root, Self.projectName(root)) }
            return def
        }
    }

    func listSwarms(root: String) async throws -> [SwarmDefinition] {
        let response = try await client.send(.listSwarmDefs(projectRoot: root))
        guard case .swarmDefList(let defs) = response else { throw AgentControlFailure(response) }
        return defs.map { info in
            var def = SwarmDefinition(from: info)
            def.root = root
            if info.scope != "global" { (def.projectRoot, def.projectName) = (root, Self.projectName(root)) }
            return def
        }
    }

    // MARK: - One item, as the daemon holds it now

    /// The prompt with its text; nil when it is gone.
    func stored(_ prompt: SavedPrompt) async throws -> SavedPrompt? {
        guard let root = prompt.root,
            let listed = try await listPrompts(root: root).first(where: { $0.id == prompt.id })
        else { return nil }
        let response = try await client.send(.getTemplate(projectRoot: root, name: prompt.name))
        guard case .templateDetail(_, let description, let agent, let body, _, let variables, let command) = response
        else { throw AgentControlFailure(response) }
        var stored = listed
        (stored.description, stored.agent, stored.body) = (description, agent, body)
        (stored.variables, stored.command) = (variables, command)
        return stored
    }

    func stored(_ def: AgentDefinition) async throws -> AgentDefinition? {
        guard let root = def.root else { return nil }
        return try await listAgents(root: root).first { $0.id == def.id }
    }

    func stored(_ def: SwarmDefinition) async throws -> SwarmDefinition? {
        guard let root = def.root else { return nil }
        return try await listSwarms(root: root).first { $0.id == def.id }
    }

    /// Templates as listed from one root, without touching the lists here.
    /// Nil when the daemon can't be reached.
    func listTemplates(root: String) async -> [SavedPrompt]? { try? await listPrompts(root: root) }

    /// One template with its body, as resolved from `root`, without touching the lists here.
    func template(root: String, name: String) async -> SavedPrompt? {
        guard
            case .templateDetail(
                let name, let description, let agent, let body, let source, let variables, let command)? =
                try? await client.send(.getTemplate(projectRoot: root, name: name))
        else { return nil }
        return SavedPrompt(
            name: name, description: description, agent: agent, body: body, source: source, variables: variables,
            command: command)
    }

    // MARK: - Changes, which throw the daemon's reason when it refuses

    func save(_ prompt: SavedPrompt) async throws {
        try await change(
            .saveTemplate(
                projectRoot: prompt.root ?? "", name: prompt.name, description: prompt.description, agent: prompt.agent,
                body: prompt.body, scope: prompt.source, command: prompt.command))
    }

    func save(_ def: AgentDefinition) async throws {
        try await change(
            .saveAgentDef(
                projectRoot: def.root ?? "", name: def.name, agentType: def.agentType, template: def.template,
                inlinePrompt: def.inlinePrompt, tags: def.tags, scope: def.scope,
                availableInCommandDialog: def.availableInCommandDialog, icon: def.icon, command: def.command,
                role: def.role))
    }

    func save(_ def: SwarmDefinition) async throws {
        try await change(
            .saveSwarmDef(
                projectRoot: def.root ?? "", name: def.name, worktreeCount: def.worktreeCount,
                worktreeTemplate: def.worktreeTemplate,
                roster: def.roster.map {
                    SwarmRosterEntryPayload(agentDef: $0.agentDef, role: $0.role, quantity: $0.quantity)
                },
                includeTerminal: def.includeTerminal, scope: def.scope))
    }

    func delete(_ prompt: SavedPrompt) async throws {
        try await change(.deleteTemplate(projectRoot: prompt.root ?? "", name: prompt.name, scope: prompt.source))
    }

    func delete(_ def: AgentDefinition) async throws {
        try await change(.deleteAgentDef(projectRoot: def.root ?? "", name: def.name, scope: def.scope))
    }

    func delete(_ def: SwarmDefinition) async throws {
        try await change(.deleteSwarmDef(projectRoot: def.root ?? "", name: def.name, scope: def.scope))
    }

    private func change(_ request: DaemonRequest) async throws {
        let response = try await client.send(request)
        guard case .ok = response else { throw AgentControlFailure(response) }
    }

    // MARK: - Starting them

    /// What starting an agent sends to the daemon.
    struct Launch: Equatable {
        var agent: String
        var prompt: String
        var command: String?
        /// Nil for Full.
        var role: String? = nil
    }

    /// Starts `def` with what the person typed, else its saved prompt, else its own text: the order the
    /// daemon uses for swarms. The saved prompt is read first, `start` is called once it is here, and an
    /// agent whose saved prompt is gone doesn't start. `root` stands in for a definition not listed
    /// from a project.
    func launch(
        _ def: AgentDefinition, typed: String?, root: String, failed: @escaping (String) -> Void,
        start: @escaping (Launch) -> Void
    ) {
        guard let template = def.template, !template.isEmpty else {
            return start(Launch(agent: def.agentType, prompt: typed ?? def.inlinePrompt ?? "", command: def.command, role: def.role))
        }
        Task {
            let listed = def.root.flatMap { $0 == Self.noProject ? nil : $0 }
            guard let saved = await self.template(root: listed ?? root, name: template) else {
                return failed("Could not start \(def.name): its saved prompt \(template) was not found.")
            }
            start(Launch(agent: def.agentType, prompt: typed ?? saved.body, command: def.command ?? saved.command,
                    role: def.role))
        }
    }

    /// Starts an agent from a saved prompt; Claude when the prompt names no agent.
    static func launch(_ prompt: SavedPrompt) -> Launch {
        Launch(agent: prompt.agent.isEmpty ? "claude" : prompt.agent, prompt: prompt.body, command: prompt.command)
    }

    /// Runs the swarm in the project at `projectRoot` and answers the agents it started.
    @discardableResult
    func runSwarm(projectRoot: String, name: String, vars: [String: String] = [:]) async throws -> [String] {
        let response = try await client.send(.runSwarm(projectRoot: projectRoot, swarmName: name, vars: vars))
        guard case .runSwarmResult(let agents) = response else { throw AgentControlFailure(response) }
        return agents
    }

    // MARK: - Words

    private static func projectName(_ root: String) -> String { URL(fileURLWithPath: root).lastPathComponent }
}
