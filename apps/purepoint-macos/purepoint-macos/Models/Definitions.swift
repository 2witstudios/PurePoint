import SwiftUI

struct SavedPrompt: Identifiable, Equatable {
    /// A name repeats across projects, so a project's own item is named with its root.
    var id: String { "\(projectRoot ?? source):\(name)" }
    var name: String
    var description: String
    var agent: String
    var body: String
    var source: String
    var variables: [String]
    var command: String?
    /// The project whose folder holds it; nil for one of every project.
    var projectRoot: String?
    var projectName: String?
    /// The project it was listed for. One of every project is read and saved through it: another
    /// project may have its own item of the same name, which hides this one there.
    var root: String?

    /// What its text asks for, as the daemon finds them (`{{NAME}}`, in order, once each).
    static func variables(in text: String) -> [String] {
        var found: [String] = []
        var rest = text[...]
        while let start = rest.range(of: "{{"), let end = rest[start.upperBound...].range(of: "}}") {
            let name = rest[start.upperBound..<end.lowerBound].trimmingCharacters(in: .whitespacesAndNewlines)
            if !name.isEmpty, !found.contains(name) { found.append(name) }
            rest = rest[end.upperBound...]
        }
        return found
    }

    init(from info: TemplateInfo) {
        self.name = info.name
        self.description = info.description
        self.agent = info.agent
        self.body = ""  // TemplateInfo doesn't include body (list response)
        self.source = info.source
        self.variables = info.variables
        self.command = info.command
    }

    init(
        name: String, description: String, agent: String, body: String, source: String,
        variables: [String], command: String? = nil
    ) {
        self.name = name
        self.description = description
        self.agent = agent
        self.body = body
        self.source = source
        self.variables = variables
        self.command = command
    }
}

struct AgentDefinition: Identifiable, Equatable {
    /// A name repeats across projects, so a project's own item is named with its root.
    var id: String { "\(projectRoot ?? scope):\(name)" }
    var name: String
    var agentType: String
    var template: String?
    var inlinePrompt: String?
    var tags: [String]
    var scope: String
    var availableInCommandDialog: Bool
    var icon: String?
    var command: String?
    /// The role its agents start in; nil for Full.
    var role: String?
    /// The project whose folder holds it; nil for one of every project.
    var projectRoot: String?
    var projectName: String?
    /// The project it was listed for. One of every project is read and saved through it: another
    /// project may have its own item of the same name, which hides this one there.
    var root: String?

    init(from info: AgentDefInfo) {
        self.name = info.name
        self.agentType = info.agentType
        self.template = info.template
        self.inlinePrompt = info.inlinePrompt
        self.tags = info.tags
        self.scope = info.scope
        self.availableInCommandDialog = info.availableInCommandDialog
        self.icon = info.icon
        self.command = info.command
        self.role = info.role
    }

    init(
        name: String, agentType: String = "claude", template: String? = nil, inlinePrompt: String? = nil,
        tags: [String] = [], scope: String = "local", availableInCommandDialog: Bool = true, icon: String? = nil,
        command: String? = nil, role: String? = nil
    ) {
        self.name = name
        self.agentType = agentType
        self.template = template
        self.inlinePrompt = inlinePrompt
        self.tags = tags
        self.scope = scope
        self.availableInCommandDialog = availableInCommandDialog
        self.icon = icon
        self.command = command
        self.role = role
    }
}

extension AgentDefinition {
    /// Whether a role can be chosen for its agents: not for a terminal or a command of its own.
    var takesRole: Bool { agentType != "terminal" && (command ?? "").isEmpty }

    /// The role its agents start in. One it names is never left out, even where none can be chosen:
    /// the daemon then says why it can't be held to it.
    var startsInRole: String? { role ?? (takesRole ? Roles.full : nil) }
}

struct SwarmDefinition: Identifiable, Equatable {
    /// A name repeats across projects, so a project's own item is named with its root.
    var id: String { "\(projectRoot ?? scope):\(name)" }
    var name: String
    var worktreeCount: Int
    var worktreeTemplate: String
    var roster: [SwarmRosterItem]
    var includeTerminal: Bool
    var scope: String
    /// The project whose folder holds it; nil for one of every project.
    var projectRoot: String?
    var projectName: String?
    /// The project it was listed for. One of every project is read and saved through it: another
    /// project may have its own item of the same name, which hides this one there.
    var root: String?

    var totalAgents: Int {
        worktreeCount * roster.reduce(0) { $0 + $1.quantity }
    }

    /// The same swarm with the rows of `shown` in their places, so a field being typed in stays the same
    /// field when what is saved is read again.
    func keepingRows(of shown: SwarmDefinition) -> SwarmDefinition {
        var kept = self
        for (index, row) in zip(roster.indices, shown.roster) { kept.roster[index].id = row.id }
        return kept
    }

    init(from info: SwarmDefInfo) {
        self.name = info.name
        self.worktreeCount = info.worktreeCount
        self.worktreeTemplate = info.worktreeTemplate
        self.roster = info.roster.map { SwarmRosterItem(agentDef: $0.agentDef, role: $0.role, quantity: $0.quantity) }
        self.includeTerminal = info.includeTerminal
        self.scope = info.scope
    }

    init(
        name: String, worktreeCount: Int = 1, worktreeTemplate: String = "", roster: [SwarmRosterItem] = [],
        includeTerminal: Bool = false, scope: String = "local"
    ) {
        self.name = name
        self.worktreeCount = worktreeCount
        self.worktreeTemplate = worktreeTemplate
        self.roster = roster
        self.includeTerminal = includeTerminal
        self.scope = scope
    }
}

struct SwarmRosterItem: Identifiable, Equatable {
    fileprivate(set) var id = UUID()
    var agentDef: String
    var role: String
    var quantity: Int

    /// What it says; `id` only keeps a row's place while it is edited.
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.agentDef == rhs.agentDef && lhs.role == rhs.role && lhs.quantity == rhs.quantity
    }
}

enum AgentTypes {
    static var all: [String] { ["claude", "codex", "opencode"] + AgentVariant.addedAgents.map(\.id) + ["terminal"] }
    static var withAny: [String] { [""] + all }
}
