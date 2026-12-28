import Foundation
import Observation

/// What the Agents & skills page shows of one daemon: its lists, the item open beside them, and the
/// edits not yet saved. It lives as long as the app, so closing the page loses nothing.
@Observable
@MainActor
final class LibraryState {
    let definitions: DefinitionsState
    let triggers: TriggerSettingsState
    let skills: SkillsState
    let tools: ToolsState

    private(set) var selection: LibraryItemID?
    var query = ""
    /// Markdown opens as text, and as the person left it after that.
    var showPreview = false
    /// A section asked for by name, until the list has scrolled to it.
    var revealing: LibraryKind?

    /// Items opened, by ID: the one shown, and the ones with unsaved edits.
    private(set) var drafts: [LibraryItemID: DefinitionSession] = [:]
    /// The section whose first item is selected once it has loaded.
    @ObservationIgnored private var selecting: LibraryKind?

    init(
        definitions: DefinitionsState, triggers: TriggerSettingsState, skills: SkillsState, tools: ToolsState
    ) {
        (self.definitions, self.triggers, self.skills, self.tools) = (definitions, triggers, skills, tools)
        tools.onChange = { [weak self] in
            await self?.reconcile(.tools)
            if self?.selection == nil { self?.selectDefault() }
        }
    }

    // MARK: - Loading

    /// Loads every section at once; each shows as it arrives, and fails on its own.
    func load(projectRoots: [String]) async {
        await withTaskGroup(of: Void.self) { group in
            for kind in LibraryKind.allCases { group.addTask { await self.load(kind, projectRoots: projectRoots) } }
        }
        if selection == nil { selectDefault() }
    }

    func load(_ kind: LibraryKind, projectRoots: [String]) async {
        switch kind {
        case .skills: await skills.load(projectRoots: projectRoots)
        case .tools: break  // Followed while the page is open.
        case .prompts: await definitions.loadTemplates(projectRoots: projectRoots)
        case .agents: await definitions.loadAgentDefs(projectRoots: projectRoots)
        case .swarms: await definitions.loadSwarmDefs(projectRoots: projectRoots)
        case .presets: await triggers.load(projectRoots: projectRoots)
        }
        await reconcile(kind)
    }

    /// Lets go of the drafts without edits, and of those whose item is gone. Edits keep theirs listed.
    private func reconcile(_ kind: LibraryKind) async {
        for (id, draft) in drafts where id.kind == kind && (item(id) == nil || (id != selection && !draft.isDirty)) {
            draft.close()
            drafts[id] = nil
        }
        if let selection, selection.kind == kind {
            if !exists(selection) { select(owner(of: selection)) } else { open(selection) }
        }
        if selecting == kind, isLoaded(kind) {
            selecting = nil
            if let first = rows(kind).first { select(first.id) }
        }
        if let selection, selection.kind == kind, let draft = drafts[selection] {
            // A tool's computer may be away for long, and the lists of the others don't wait for it.
            if kind == .tools { Task { await draft.refresh() } } else { await draft.refresh() }
        }
    }

    // MARK: - Selecting

    func select(_ id: LibraryItemID?) {
        guard let id, exists(id) else {
            selection = nil
            selectDefault()
            return
        }
        selecting = nil
        let previous = selection
        if selection != id { selection = id }
        open(id)
        if let previous, previous != id, let draft = drafts[previous], !draft.isDirty, !draft.isSaving {
            draft.close()
            drafts[previous] = nil
        }
    }

    /// Scrolls to a section and opens its first item, now or once it has loaded.
    func reveal(_ kind: LibraryKind) {
        query = ""
        revealing = kind
        if let first = rows(kind).first, isLoaded(kind) { select(first.id) } else { selecting = kind }
    }

    /// The person's first item, then any.
    private func selectDefault() {
        guard selecting == nil else { return }
        if let own = skills.groups.flatMap(\.skills).first(where: { !$0.readOnly }) {
            return select(.skill(own.id))
        }
        if let first = LibraryKind.allCases.lazy.compactMap({ self.rows($0).first }).first { select(first.id) }
    }

    private func open(_ id: LibraryItemID) {
        if let (skill, path) = skillFile(id) {
            if skills.editor(for: skill, path: path) == nil { skills.open(skill, path: path) }
            return
        }
        guard drafts[id] == nil, let item = item(id) else { return }
        drafts[id] = DefinitionSession(item, store: store(for: item))
    }

    private func exists(_ id: LibraryItemID) -> Bool {
        if id.kind == .skills { return skillFile(id) != nil }
        return item(id) != nil
    }

    /// What is selected when `id` is gone: a file's skill; otherwise nothing.
    private func owner(of id: LibraryItemID) -> LibraryItemID? {
        if case .skillFile(let skill, _) = id { return .skill(skill) }
        return nil
    }

    // MARK: - Items

    /// An item, also one that went from the list while it had unsaved edits: it stays until they are
    /// saved or it is deleted.
    func item(_ id: LibraryItemID) -> LibraryItem? { listed(id) ?? drafts[id].flatMap { $0.isDirty ? $0.saved : nil } }

    private func listed(_ id: LibraryItemID) -> LibraryItem? {
        switch id {
        case .skill, .skillFile: nil
        case .tool(let id): tools.tool(id).map(Self.item)
        case .prompt(let id): definitions.prompts.first { $0.id == id }.map(LibraryItem.prompt)
        case .agent(let id): definitions.agents.first { $0.id == id }.map(LibraryItem.agent)
        case .swarm(let id): definitions.swarms.first { $0.id == id }.map(LibraryItem.swarm)
        case .preset(let id): triggers.presets.first { $0.id == id }.map(LibraryItem.preset)
        }
    }

    private static func item(_ tool: ListedTool) -> LibraryItem {
        .tool(ToolDraft(tool.info.tool, on: tool.place.machineId))
    }

    /// A section's items by name, with those only their unsaved edits keep.
    private func items(_ kind: LibraryKind) -> [LibraryItem] {
        let listed: [LibraryItem] =
            switch kind {
            case .skills: []
            case .tools: tools.tools.map(Self.item)
            case .prompts: definitions.prompts.map(LibraryItem.prompt)
            case .agents: definitions.agents.map(LibraryItem.agent)
            case .swarms: definitions.swarms.map(LibraryItem.swarm)
            case .presets: triggers.presets.map(LibraryItem.preset)
            }
        let kept = drafts.filter { id, draft in id.kind == kind && self.listed(id) == nil && draft.isDirty }
        guard !kept.isEmpty else { return listed }
        return (listed + kept.values.map(\.saved)).sorted {
            $0.name.localizedStandardCompare($1.name) == .orderedAscending
        }
    }

    func skill(_ id: LibraryItemID) -> SkillInfo? {
        switch id {
        case .skill(let id), .skillFile(let id, _): skills.skills.first { $0.id == id }
        default: nil
        }
    }

    /// The skill and the full path of the file a row stands for; nil once either is gone.
    func skillFile(_ id: LibraryItemID) -> (skill: SkillInfo, path: String)? {
        guard let skill = skill(id) else { return nil }
        guard case .skillFile(_, let path) = id else { return (skill, skill.path) }
        return skills.otherFiles(of: skill).contains(path) ? (skill, "\(skill.dir)/\(path)") : nil
    }

    /// The selected skill, whose files are listed under it.
    var openSkill: SkillInfo? { selection.flatMap(skill) }

    /// Follows the open skill's folder. A file that goes while it is shown gives way to its skill.
    func filesChanged() {
        if let selection, case .skillFile = selection, !exists(selection) { select(owner(of: selection)) }
    }

    func hasUnsavedEdits(_ id: LibraryItemID) -> Bool {
        if let (skill, path) = skillFile(id) {
            // A skill's other files are listed only while it is open; closed, its row speaks for them.
            if case .skill = id, openSkill?.id != skill.id { return skills.hasUnsavedEdits(skill) }
            return skills.editor(for: skill, path: path)?.hasUnsavedChanges == true
        }
        return drafts[id]?.isDirty == true
    }

    private func store(for item: LibraryItem) -> DefinitionSession.Store {
        let hostIdentity = skills.host.identity
        let (definitions, triggers) = (definitions, triggers)
        switch item {
        case .prompt(let prompt):
            return .init(
                read: { try await definitions.stored(prompt).map(LibraryItem.prompt) }, write: write,
                hostIdentity: hostIdentity
            )
        case .agent(let def):
            return .init(
                read: { try await definitions.stored(def).map(LibraryItem.agent) }, write: write,
                prompt: { await definitions.template(root: def.root ?? "", name: $0) }, hostIdentity: hostIdentity)
        case .swarm(let def):
            return .init(
                read: { try await definitions.stored(def).map(LibraryItem.swarm) }, write: write,
                hostIdentity: hostIdentity)
        case .tool(let draft):
            return .init(
                read: { [tools] in try await tools.stored(draft).map(LibraryItem.tool) }, write: write,
                hostIdentity: hostIdentity)
        case .preset(let saved):
            return .init(
                read: { try await triggers.stored(saved).map(LibraryItem.preset) }, write: write,
                hostIdentity: hostIdentity)
        }
    }

    private func write(_ item: LibraryItem) async throws {
        switch item {
        case .prompt(let prompt): try await definitions.save(prompt)
        case .agent(let def): try await definitions.save(def)
        case .swarm(let def): try await definitions.save(def)
        case .tool(let draft): try await tools.save(draft)
        case .preset(let saved): try await triggers.save(saved.preset, root: saved.root)
        }
    }

    // MARK: - Creating and deleting

    /// Who a new item is for: one project, or every one. It is saved through `root` either way.
    struct Reach: Hashable {
        let root: String
        var isGlobal = false
    }

    /// The computer a tool is on, also one that is gone.
    func place(of draft: ToolDraft) -> ToolPlace {
        tools.places.first { $0.place.machineId == draft.machineId }?.place
            ?? .init(machineId: draft.machineId, name: "That computer", isReachable: false)
    }

    /// Whether `name` is in use where the item would go, as far as the list knows.
    func isTaken(_ name: String, kind: LibraryKind, reach: Reach) -> Bool {
        let items: [Place] =
            switch kind {
            case .skills:
                // The person's skills and a project's may share a name.
                skills.skills.map { ($0.name, $0.projectRoot) }.filter {
                    $0.projectRoot == (reach.isGlobal ? nil : reach.root)
                }
            case .tools: []  // Its computer says, when it is added.
            case .prompts: definitions.prompts.map { ($0.name, $0.projectRoot) }
            case .agents: definitions.agents.map { ($0.name, $0.projectRoot) }
            case .swarms: definitions.swarms.map { ($0.name, $0.projectRoot) }
            case .presets: triggers.presets.map { ($0.preset.name, $0.projectName == nil ? nil : $0.root) }
            }
        return Self.isTaken(name, among: items, reach: reach)
    }

    private typealias Place = (name: String, projectRoot: String?)

    /// A project may have its own item of a name every project has; one for every project may share its
    /// name with none. Case doesn't count: Review.md and review.md are one file on a Mac.
    private static func isTaken(_ name: String, among items: [Place], reach: Reach) -> Bool {
        items.contains { item in
            item.name.lowercased() == name.lowercased() && (reach.isGlobal || item.projectRoot == reach.root)
        }
    }

    /// What the daemon holds now in one project, with what it has of every project.
    private func places(_ kind: LibraryKind, root: String) async throws -> [Place] {
        switch kind {
        case .skills, .tools: []
        case .prompts: try await definitions.listPrompts(root: root).map { ($0.name, $0.projectRoot) }
        case .agents: try await definitions.listAgents(root: root).map { ($0.name, $0.projectRoot) }
        case .swarms: try await definitions.listSwarms(root: root).map { ($0.name, $0.projectRoot) }
        case .presets:
            try await triggers.list(root).map { ($0.preset.name, $0.projectName == nil ? nil : $0.root) }
        }
    }

    /// The name a duplicate starts with: `<name>-copy`, then `-copy-2`, … until it is free.
    nonisolated static func duplicateName(for name: String, isTaken: (String) -> Bool) -> String {
        var candidate = "\(name)-copy"
        var number = 2
        while isTaken(candidate) {
            candidate = "\(name)-copy-\(number)"
            number += 1
        }
        return candidate
    }

    /// A new item as it is first saved; nil for a skill or a tool, which their own states make.
    static func new(_ kind: LibraryKind, name: String, reach: Reach) -> LibraryItem? {
        let scope = reach.isGlobal ? "global" : "local"
        switch kind {
        case .skills, .tools: return nil
        case .prompts:
            let prompt = SavedPrompt(name: name, description: "", agent: "", body: "", source: scope, variables: [])
            return LibraryItem.prompt(prompt).placed(name: name, reach: reach)
        case .agents:
            return LibraryItem.agent(AgentDefinition(name: name, scope: scope)).placed(name: name, reach: reach)
        case .swarms:
            return LibraryItem.swarm(SwarmDefinition(name: name, worktreeCount: 2, scope: scope))
                .placed(name: name, reach: reach)
        case .presets:
            let first = TriggerEditor(event: .turnFinished).draft(prompts: [])
            let preset = TriggerPreset(name: name, description: "", scope: .local, triggers: first.map { [$0] } ?? [])
            let saved = TriggerSettingsState.SavedPreset(preset: preset, root: reach.root, projectName: nil)
            return LibraryItem.preset(saved).placed(name: name, reach: reach)
        }
    }

    /// Saves a new item and opens it. Throws the daemon's reason when it refuses.
    func create(_ item: LibraryItem, projectRoots: [String]) async throws {
        // The daemon saves over an item of the same name, so look at what is there now.
        let reach = Reach(root: item.projectRoot ?? projectRoots.first ?? DefinitionsState.noProject,
            isGlobal: item.projectRoot == nil)
        for root in reach.isGlobal ? DefinitionsState.asked(projectRoots) : [reach.root] {
            if Self.isTaken(item.name, among: try await places(item.id.kind, root: root), reach: reach) {
                throw AgentControlFailure(message: "\(item.name) already exists.")
            }
        }
        try await write(item)
        await load(item.id.kind, projectRoots: projectRoots)
        select(item.id)
    }

    /// Saves a copy of what is stored for `id`, and opens it.
    func duplicate(_ id: LibraryItemID, name: String, reach: Reach, projectRoots: [String]) async throws {
        guard let listed = item(id), let stored = try await store(for: listed).read() else {
            throw HostError.notFound("It is no longer there.")
        }
        try await create(stored.placed(name: name, reach: reach), projectRoots: projectRoots)
    }

    /// Adds a tool to a computer, and opens it.
    func add(_ tool: OwnTool, to place: ToolPlace) async throws {
        try await tools.add(tool, to: place)
        select(.tool(ListedTool.id(place.machineId, tool.name)))
    }

    /// Brings in the servers of these names, and opens the first.
    func bringIn(_ names: [String], on place: ToolPlace) async throws {
        try await tools.bringIn(names, on: place)
        if let name = names.min(by: { $0.localizedStandardCompare($1) == .orderedAscending }) {
            select(.tool(ListedTool.id(place.machineId, name)))
        }
    }

    func delete(_ id: LibraryItemID, projectRoots: [String]) async throws {
        if let skill = skill(id) {
            await skills.delete(skill, projectRoots: projectRoots)
            await reconcile(.skills)
            return
        }
        switch listed(id) {
        case .prompt(let prompt)?: try await definitions.delete(prompt)
        case .agent(let def)?: try await definitions.delete(def)
        case .swarm(let def)?: try await definitions.delete(def)
        case .preset(let saved)?: try await triggers.delete(saved)
        case .tool(let draft)?: if let tool = tools.tool(draft.id) { try await tools.remove(tool) }
        case nil: break  // Only its unsaved edits are left.
        }
        // Dropped with its item, even when the list can't be read again.
        drafts[id]?.close()
        drafts[id] = nil
        await load(id.kind, projectRoots: projectRoots)
    }

    // MARK: - What an item can name

    /// The saved prompts an agent can run: its project's and every project's, a project's own first.
    func prompts(for def: AgentDefinition) -> [SavedPrompt] {
        reachable(definitions.prompts, from: def.projectRoot, \.projectRoot, \.name)
    }

    /// The agents a swarm can start, by name.
    func agents(for def: SwarmDefinition) -> [String] {
        reachable(definitions.agents, from: def.projectRoot, \.projectRoot, \.name).map(\.name)
    }

    /// As the daemon finds a name: in the project first, then among those of every project.
    private func reachable<Item>(
        _ items: [Item], from project: String?, _ root: KeyPath<Item, String?>, _ name: KeyPath<Item, String>
    ) -> [Item] {
        let own = project == nil ? [] : items.filter { $0[keyPath: root] == project }
        let names = Set(own.map { $0[keyPath: name] })
        return (own + items.filter { $0[keyPath: root] == nil && !names.contains($0[keyPath: name]) })
            .sorted { $0[keyPath: name] < $1[keyPath: name] }
    }

    // MARK: - The list

    func isLoaded(_ kind: LibraryKind) -> Bool {
        switch kind {
        case .skills: skills.hasLoaded
        case .tools: tools.hasLoaded
        case .prompts: definitions.loaded.contains(.prompts)
        case .agents: definitions.loaded.contains(.agents)
        case .swarms: definitions.loaded.contains(.swarms)
        case .presets: triggers.hasLoaded
        }
    }

    private func rows(_ kind: LibraryKind) -> [LibraryRow] { section(kind).rows }

    /// The sections as Find leaves them.
    var sections: [LibrarySection] { LibraryKind.allCases.compactMap { section($0).finding(query) } }

    func section(_ kind: LibraryKind) -> LibrarySection {
        var section = LibrarySection(kind: kind, isLoaded: isLoaded(kind), groups: [])
        switch kind {
        case .skills:
            section.error = skills.loadFailed ? skills.error : nil
            section.groups = !skills.hasLoaded ? [] : skills.groups.map(skillGroup)
            return section
        case .tools:
            section.groups = section.isLoaded ? toolGroups : []
            return section
        case .prompts: section.error = failure(kind, definitions.errors[.prompts])
        case .agents: section.error = failure(kind, definitions.errors[.agents])
        case .swarms: section.error = failure(kind, definitions.errors[.swarms])
        case .presets: section.error = failure(kind, triggers.error)
        }
        let rows = items(kind).map(row)
        section.groups = rows.isEmpty ? [] : [.init(id: kind.id, rows: rows)]
        return section
    }

    private func row(_ item: LibraryItem) -> LibraryRow {
        var row = LibraryRow(id: item.id, title: item.name, note: item.projectName ?? "Global")
        switch item {
        case .prompt(let prompt): row.description = prompt.description
        case .preset(let saved):
            (row.description, row.isInvalid) = (saved.preset.description, saved.preset.error != nil)
        case .agent, .swarm, .tool: break
        }
        return row
    }

    /// What a section says when its list can't be read. Skills words its own.
    private func failure(_ kind: LibraryKind, _ reason: String?) -> String? {
        reason.map { "Could not load \(kind.title.lowercased()): \($0)" }
    }

    /// The tools by the computer that runs them, under its name when there are several.
    private var toolGroups: [LibraryGroup] {
        let rows = Dictionary(
            grouping: items(.tools).compactMap { item in
                if case .tool(let draft) = item { draft } else { nil }
            }, by: \.machineId)
        let groups = tools.places.compactMap { of -> LibraryGroup? in
            let rows = (rows[of.place.machineId] ?? []).map(toolRow)
            guard !rows.isEmpty || of.failure != nil else { return nil }
            var group = LibraryGroup(id: "tools:\(of.id)", rows: rows)
            if tools.places.count > 1 { (group.title, group.note) = (of.place.name, of.place.note) }
            group.error = of.failure.map { "Could not load its tools: \($0)" }
            return group
        }
        return groups.isEmpty ? [.init(id: "tools", isFirstRun: true, rows: [])] : groups
    }

    private func toolRow(_ draft: ToolDraft) -> LibraryRow {
        var row = LibraryRow(id: .tool(draft.id), title: draft.tool.name, description: draft.tool.runs.text)
        if let listed = tools.tool(draft.id) { (row.note, row.needsPerson) = (listed.note, listed.needsPerson) }
        return row
    }

    private func skillGroup(_ group: SkillGroup) -> LibraryGroup {
        let rows = group.skills.flatMap { skill -> [LibraryRow] in
            let row = LibraryRow(
                id: .skill(skill.id), title: skill.name, description: skill.description,
                note: skill.readOnly ? "built in" : "")
            guard openSkill?.id == skill.id else { return [row] }
            return [row]
                + skills.otherFiles(of: skill).map { .init(id: .skillFile(skill.id, path: $0), title: $0) }
        }
        switch group.kind {
        case .builtin: return .init(id: group.id, title: group.title, note: "updates with the app", rows: rows)
        case .user: return .init(id: group.id, title: group.title, isFirstRun: skills.showsFirstRun, rows: rows)
        case .project: return .init(id: group.id, title: "Project · \(group.title)", rows: rows)
        }
    }
}

extension LibraryItem {
    /// A copy under `name`, for `reach`.
    func placed(name: String, reach: LibraryState.Reach) -> LibraryItem {
        let scope = reach.isGlobal ? "global" : "local"
        let projectRoot = reach.isGlobal ? nil : reach.root
        let projectName = projectRoot.map { URL(fileURLWithPath: $0).lastPathComponent }
        switch self {
        case .prompt(var prompt):
            (prompt.name, prompt.source, prompt.root) = (name, scope, reach.root)
            (prompt.projectRoot, prompt.projectName) = (projectRoot, projectName)
            return .prompt(prompt)
        case .agent(var def):
            (def.name, def.scope, def.root) = (name, scope, reach.root)
            (def.projectRoot, def.projectName) = (projectRoot, projectName)
            return .agent(def)
        case .swarm(var def):
            (def.name, def.scope, def.root) = (name, scope, reach.root)
            (def.projectRoot, def.projectName) = (projectRoot, projectName)
            return .swarm(def)
        case .preset(let saved):
            let preset = TriggerPreset(
                name: name, description: saved.preset.description, scope: reach.isGlobal ? .global : .local,
                triggers: saved.preset.triggers)
            return .preset(.init(preset: preset, root: reach.root, projectName: projectName))
        case .tool: return self  // It belongs to a computer, not to projects.
        }
    }

    /// One line about who can use it.
    var reachText: String {
        let noun =
            switch self {
            case .prompt: "Saved prompt"
            case .agent: "Agent"
            case .swarm: "Swarm"
            case .preset: "Trigger preset"
            case .tool: "Tool"
            }
        return "\(noun) for \(projectName ?? "every project")"
    }
}
