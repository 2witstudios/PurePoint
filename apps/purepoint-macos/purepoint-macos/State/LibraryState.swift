import Foundation
import Observation

/// What the Agents & skills page shows of one daemon: its lists, the item open beside them, and the
/// edits not yet saved. It lives as long as the app, so closing the page loses nothing.
@Observable
@MainActor
final class LibraryState {
    let hub: AgentsHubState
    let triggers: TriggerSettingsState
    #if os(macOS)
        let skills: SkillsState
    #endif

    private(set) var selection: LibraryItemID?
    var query = ""
    /// Markdown opens as text, and as the person left it after that.
    var showPreview = false
    /// A section asked for by name, until the list has scrolled to it.
    var revealing: LibraryKind?

    /// Items opened, by ID: the one shown, and the ones with unsaved edits.
    private(set) var drafts: [LibraryItemID: LibraryDraft] = [:]
    @ObservationIgnored private let hostIdentity: String
    /// The section whose first item is selected once it has loaded.
    @ObservationIgnored private var selecting: LibraryKind?

    #if os(macOS)
        init(hub: AgentsHubState, triggers: TriggerSettingsState, skills: SkillsState) {
            (self.hub, self.triggers, self.skills) = (hub, triggers, skills)
            hostIdentity = LocalProjectHost.shared.identity
        }
    #else
        init(hub: AgentsHubState, triggers: TriggerSettingsState, hostIdentity: String) {
            (self.hub, self.triggers, self.hostIdentity) = (hub, triggers, hostIdentity)
        }
    #endif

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
        #if os(macOS)
            case .skills: await skills.load(projectRoots: projectRoots)
        #endif
        case .prompts: await hub.loadTemplates(projectRoots: projectRoots)
        case .agents: await hub.loadAgentDefs(projectRoots: projectRoots)
        case .swarms: await hub.loadSwarmDefs(projectRoots: projectRoots)
        case .presets: await triggers.load(projectRoots: projectRoots)
        }
        await reconcile(kind)
    }

    /// Drafts keep their edits while their item is listed. An item that is gone takes its draft with it.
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
        if let selection, selection.kind == kind { await drafts[selection]?.refresh() }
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
        #if os(macOS)
            if let own = skills.groups.flatMap(\.skills).first(where: { !$0.readOnly }) {
                return select(.skill(own.id))
            }
        #endif
        if let first = LibraryKind.allCases.lazy.compactMap({ self.rows($0).first }).first { select(first.id) }
    }

    private func open(_ id: LibraryItemID) {
        #if os(macOS)
            if let (skill, path) = skillFile(id) {
                if skills.editor(for: skill, path: path) == nil { skills.open(skill, path: path) }
                return
            }
        #endif
        guard drafts[id] == nil, let item = item(id) else { return }
        drafts[id] = LibraryDraft(item, store: store(for: item))
    }

    private func exists(_ id: LibraryItemID) -> Bool {
        #if os(macOS)
            if id.kind == .skills { return skillFile(id) != nil }
        #endif
        return item(id) != nil
    }

    /// What is selected when `id` is gone: a file's skill; otherwise nothing.
    private func owner(of id: LibraryItemID) -> LibraryItemID? {
        #if os(macOS)
            if case .skillFile(let skill, _) = id { return .skill(skill) }
        #endif
        return nil
    }

    // MARK: - Items

    func item(_ id: LibraryItemID) -> LibraryItem? {
        switch id {
        #if os(macOS)
            case .skill, .skillFile: nil
        #endif
        case .prompt(let id): hub.prompts.first { $0.id == id }.map(LibraryItem.prompt)
        case .agent(let id): hub.agents.first { $0.id == id }.map(LibraryItem.agent)
        case .swarm(let id): hub.swarms.first { $0.id == id }.map(LibraryItem.swarm)
        case .preset(let id): triggers.presets.first { $0.id == id }.map(LibraryItem.preset)
        }
    }

    #if os(macOS)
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
            return skills.files[skill.id]?.contains(path) == true ? (skill, "\(skill.dir)/\(path)") : nil
        }

        /// The selected skill, whose files are listed under it.
        var openSkill: SkillInfo? { selection.flatMap(skill) }

        /// Follows the open skill's folder. A file that goes while it is shown gives way to its skill.
        func filesChanged() {
            if let selection, case .skillFile = selection, !exists(selection) { select(owner(of: selection)) }
        }
    #endif

    func hasUnsavedEdits(_ id: LibraryItemID) -> Bool {
        #if os(macOS)
            if let (skill, path) = skillFile(id) {
                // A skill's other files are listed only while it is open; closed, its row speaks for them.
                if case .skill = id, openSkill?.id != skill.id { return skills.hasUnsavedEdits(skill) }
                return skills.editor(for: skill, path: path)?.hasUnsavedChanges == true
            }
        #endif
        return drafts[id]?.isDirty == true
    }

    private func store(for item: LibraryItem) -> LibraryDraft.Store {
        let (hub, triggers) = (hub, triggers)
        switch item {
        case .prompt(let prompt):
            return .init(
                read: { try await hub.stored(prompt).map(LibraryItem.prompt) }, write: write, hostIdentity: hostIdentity
            )
        case .agent(let def):
            return .init(
                read: { try await hub.stored(def).map(LibraryItem.agent) }, write: write,
                prompt: { await hub.template(root: def.root ?? "", name: $0) }, hostIdentity: hostIdentity)
        case .swarm(let def):
            return .init(read: { try await hub.stored(def).map(LibraryItem.swarm) }, write: write)
        case .preset(let saved):
            return .init(read: { try await triggers.stored(saved).map(LibraryItem.preset) }, write: write)
        }
    }

    private func write(_ item: LibraryItem) async throws {
        switch item {
        case .prompt(let prompt): try await hub.save(prompt)
        case .agent(let def): try await hub.save(def)
        case .swarm(let def): try await hub.save(def)
        case .preset(let saved): try await triggers.save(saved.preset, root: saved.root)
        }
    }

    // MARK: - Creating and deleting

    /// Who a new item is for: one project, or every one. It is saved through `root` either way.
    struct Reach: Hashable {
        let root: String
        var isGlobal = false
    }

    /// Whether `name` is in use where the item would go.
    func isTaken(_ name: String, kind: LibraryKind, reach: Reach) -> Bool {
        let root = reach.isGlobal ? nil : reach.root
        switch kind {
        #if os(macOS)
            case .skills: return skills.skills.contains { $0.name == name && $0.projectRoot == root }
        #endif
        case .prompts: return hub.prompts.contains { $0.name == name && $0.projectRoot == root }
        case .agents: return hub.agents.contains { $0.name == name && $0.projectRoot == root }
        case .swarms: return hub.swarms.contains { $0.name == name && $0.projectRoot == root }
        case .presets:
            return triggers.presets.contains {
                $0.preset.name == name && ($0.projectName == nil ? nil : $0.root) == root
            }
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

    /// A new item as it is first saved; nil for a skill, which `SkillsState` makes.
    static func new(_ kind: LibraryKind, name: String, reach: Reach) -> LibraryItem? {
        let scope = reach.isGlobal ? "global" : "local"
        switch kind {
        #if os(macOS)
            case .skills: return nil
        #endif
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

    func delete(_ id: LibraryItemID, projectRoots: [String]) async throws {
        #if os(macOS)
            if let skill = skill(id) {
                await skills.delete(skill, projectRoots: projectRoots)
                await reconcile(.skills)
                return
            }
        #endif
        guard let item = item(id) else { return }
        switch item {
        case .prompt(let prompt): try await hub.delete(prompt)
        case .agent(let def): try await hub.delete(def)
        case .swarm(let def): try await hub.delete(def)
        case .preset(let saved): try await triggers.delete(saved)
        }
        // Dropped with its item, even when the list can't be read again.
        drafts[id]?.close()
        drafts[id] = nil
        await load(id.kind, projectRoots: projectRoots)
    }

    // MARK: - What an item can name

    /// The saved prompts an agent can run: its project's and every project's, a project's own first.
    func prompts(for def: AgentDefinition) -> [SavedPrompt] {
        reachable(hub.prompts, from: def.projectRoot, \.projectRoot, \.name)
    }

    /// The agents a swarm can start, by name.
    func agents(for def: SwarmDefinition) -> [String] {
        reachable(hub.agents, from: def.projectRoot, \.projectRoot, \.name).map(\.name)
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
        #if os(macOS)
            case .skills: skills.hasLoaded
        #endif
        case .prompts: hub.loaded.contains(.prompts)
        case .agents: hub.loaded.contains(.agents)
        case .swarms: hub.loaded.contains(.swarms)
        case .presets: triggers.hasLoaded
        }
    }

    private func rows(_ kind: LibraryKind) -> [LibraryRow] { section(kind).rows }

    /// The sections as Find leaves them.
    var sections: [LibrarySection] { LibraryKind.allCases.compactMap { section($0).finding(query) } }

    func section(_ kind: LibraryKind) -> LibrarySection {
        var section = LibrarySection(kind: kind, isLoaded: isLoaded(kind), groups: [])
        switch kind {
        #if os(macOS)
            case .skills:
                section.error = skills.loadFailed ? skills.error : nil
                section.groups = !skills.hasLoaded ? [] : skills.groups.map(skillGroup)
                return section
        #endif
        case .prompts:
            section.error = hub.errors[.prompts]
            section.groups = [
                .init(
                    id: kind.id,
                    rows: hub.prompts.map {
                        .init(
                            id: .prompt($0.id), title: $0.name, description: $0.description,
                            note: $0.projectName ?? "Global")
                    })
            ]
        case .agents:
            section.error = hub.errors[.agents]
            section.groups = [
                .init(
                    id: kind.id,
                    rows: hub.agents.map {
                        .init(id: .agent($0.id), title: $0.name, note: $0.projectName ?? "Global")
                    })
            ]
        case .swarms:
            section.error = hub.errors[.swarms]
            section.groups = [
                .init(
                    id: kind.id,
                    rows: hub.swarms.map { .init(id: .swarm($0.id), title: $0.name, note: $0.projectName ?? "Global") })
            ]
        case .presets:
            section.error = triggers.error
            section.groups = [
                .init(
                    id: kind.id,
                    rows: triggers.presets.map {
                        .init(
                            id: .preset($0.id), title: $0.preset.name, description: $0.preset.description,
                            note: $0.projectName ?? "Global", isInvalid: $0.preset.error != nil)
                    })
            ]
        }
        section.groups.removeAll(where: \.rows.isEmpty)
        return section
    }

    #if os(macOS)
        private func skillGroup(_ group: SkillGroup) -> LibraryGroup {
            let rows = group.skills.flatMap { skill -> [LibraryRow] in
                let row = LibraryRow(
                    id: .skill(skill.id), title: skill.name, description: skill.description,
                    note: skill.readOnly ? "built in" : "")
                guard openSkill?.id == skill.id else { return [row] }
                return [row]
                    + (skills.files[skill.id] ?? []).map { .init(id: .skillFile(skill.id, path: $0), title: $0) }
            }
            switch group.kind {
            case .builtin: return .init(id: group.id, title: group.title, note: "updates with the app", rows: rows)
            case .user: return .init(id: group.id, title: group.title, isFirstRun: skills.showsFirstRun, rows: rows)
            case .project: return .init(id: group.id, title: "Project · \(group.title)", rows: rows)
            }
        }
    #endif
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
            }
        return "\(noun) for \(projectName ?? "every project")"
    }
}
