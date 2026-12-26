import Foundation

// What the Agents & skills page's list holds, worked out from what is loaded and what Find says.

/// The page's sections, in order.
nonisolated enum LibraryKind: String, CaseIterable, Identifiable, Sendable {
    case skills, tools, prompts, agents, swarms, presets

    var id: String { rawValue }

    var title: String {
        switch self {
        case .skills: "Skills"
        case .tools: "Tools"
        case .prompts: "Prompts"
        case .agents: "Agents"
        case .swarms: "Swarms"
        case .presets: "Trigger presets"
        }
    }

    /// One of them, as the New menu and a new one's sheet name it.
    var singular: String {
        switch self {
        case .skills: "Skill"
        case .tools: "Tool"
        case .prompts: "Prompt"
        case .agents: "Agent"
        case .swarms: "Swarm"
        case .presets: "Trigger preset"
        }
    }
}

/// Names one row for as long as its item exists.
nonisolated enum LibraryItemID: Hashable, Sendable {
    /// A skill's folder: its `SKILL.md`.
    case skill(String)
    /// Another file of a skill, by its path in the folder.
    case skillFile(String, path: String)
    /// One of the person's own tools, by its computer and name.
    case tool(ListedTool.ID)
    case prompt(String)
    case agent(String)
    case swarm(String)
    case preset(String)

    var kind: LibraryKind {
        switch self {
        case .skill, .skillFile: .skills
        case .tool: .tools
        case .prompt: .prompts
        case .agent: .agents
        case .swarm: .swarms
        case .preset: .presets
        }
    }
}

nonisolated struct LibraryRow: Identifiable, Equatable {
    let id: LibraryItemID
    let title: String
    var description = ""
    /// At the right: its project, or Global.
    var note = ""
    /// Its file can't be used; the right side says why.
    var isInvalid = false
    /// It waits for the person: its note says for what.
    var needsPerson = false

    /// A skill's other file, under it.
    var isFile: Bool {
        if case .skillFile = id { return true }
        return false
    }

    func matches(_ query: String) -> Bool {
        title.localizedCaseInsensitiveContains(query) || description.localizedCaseInsensitiveContains(query)
    }
}

/// Rows under a heading of their own, which only Skills and Tools have.
nonisolated struct LibraryGroup: Identifiable, Equatable {
    let id: String
    var title: String?
    var note: String?
    /// The first-run help stands in for its rows.
    var isFirstRun = false
    /// Why its rows could not be read again.
    var error: String?
    var rows: [LibraryRow]
}

nonisolated struct LibrarySection: Identifiable, Equatable {
    let kind: LibraryKind
    var isLoaded = true
    /// Why it couldn't load, or not all of it.
    var error: String?
    var groups: [LibraryGroup]

    var id: LibraryKind { kind }
    var rows: [LibraryRow] { groups.flatMap(\.rows) }

    /// The section with only what `query` finds; nil when it finds nothing here. A skill's files stay
    /// with their skill. An empty query changes nothing.
    func finding(_ query: String) -> LibrarySection? {
        let query = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !query.isEmpty else { return self }
        var found = self
        found.error = nil
        found.groups = groups.compactMap { group in
            var group = group
            var ownerMatches = false
            group.isFirstRun = false
            group.error = nil
            group.rows = group.rows.filter { row in
                if !row.isFile { ownerMatches = row.matches(query) }
                return ownerMatches
            }
            return group.rows.isEmpty ? nil : group
        }
        return found.groups.isEmpty ? nil : found
    }
}

/// How the page divides its width: the column is 300 and shrinks to 220 so the right side keeps 360.
nonisolated enum LibraryLayout {
    static let column: CGFloat = 300
    static let columnMinimum: CGFloat = 220
    static let detailMinimum: CGFloat = 360
    static let headerHeight: CGFloat = 48

    static func columnWidth(in width: CGFloat) -> CGFloat { min(column, max(columnMinimum, width - detailMinimum)) }
}
