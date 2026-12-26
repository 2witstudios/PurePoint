import Foundation

// MARK: - CommandPaletteItem

/// A file that can be opened into a file pane.
struct PaletteFileEntry: Equatable, Sendable {
    let relativePath: String
    let absolutePath: String
}

enum CommandPaletteItem: Identifiable {
    case builtIn(AgentVariant)
    case agentDef(AgentDefinition)
    case swarm(SwarmDefinition)
    /// Opens the file navigator in a pane.
    case files
    case browser
    case simulator
    case addProject
    /// Opens a specific file in a pane. Only offered once the user types a query.
    case file(PaletteFileEntry)

    var id: String {
        switch self {
        case .builtIn(let v): "builtin:\(v.id):\(v.kind)"
        case .agentDef(let d): "agentdef:\(d.scope):\(d.name)"
        case .swarm(let s): "swarm:\(s.scope):\(s.name)"
        case .files: "files"
        case .browser: "browser"
        case .simulator: "simulator"
        case .addProject: "add-project"
        case .file(let f): "file:\(f.absolutePath)"
        }
    }

    /// Whether the palette shows its Location for this item (MESH-FOUNDATION): a new agent or a
    /// project-level worktree. A Child Worktree grows where its parent is.
    var startsAtLocation: Bool {
        switch self {
        case .builtIn(let v): v.kind != .childWorktree
        case .agentDef: true
        case .swarm, .files, .browser, .simulator, .addProject, .file: false
        }
    }

    var displayName: String {
        switch self {
        case .builtIn(let v): v.displayName
        case .agentDef(let d): d.name
        case .swarm(let s): s.name
        case .files: "Files"
        case .browser: "Browser"
        case .simulator: "Simulator"
        case .addProject: "Add Project…"
        case .file(let f): (f.relativePath as NSString).lastPathComponent
        }
    }

    var icon: String {
        switch self {
        case .builtIn(let v): v.icon
        case .agentDef(let d): d.icon ?? "cpu"
        case .swarm: "person.3"
        case .files: "folder"
        case .browser: "globe"
        case .simulator: "iphone"
        case .addProject: "folder"
        case .file(let f): EditorLanguage.detect(from: (f.relativePath as NSString).lastPathComponent).icon
        }
    }

    var subtitle: String {
        switch self {
        case .builtIn(let v): v.subtitle
        case .agentDef(let d):
            if let tmpl = d.template {
                "Template: \(tmpl)"
            } else if d.inlinePrompt != nil {
                "Inline prompt"
            } else {
                d.agentType
            }
        case .swarm(let s):
            "\(s.totalAgents) agent\(s.totalAgents == 1 ? "" : "s") across \(s.worktreeCount) worktree\(s.worktreeCount == 1 ? "" : "s")"
        case .files: "Browse and edit files"
        case .browser: "Browse the web"
        case .simulator: "Run apps on an iPhone or Android simulator"
        case .addProject: "Choose a folder on this machine"
        case .file(let f): f.relativePath
        }
    }

    var promptPlaceholder: String {
        switch self {
        case .builtIn(let v): v.promptPlaceholder
        case .agentDef(let d):
            if d.template != nil { "Override prompt (optional)..." } else { "Enter prompt..." }
        case .swarm, .files, .browser, .simulator, .file, .addProject: ""
        }
    }

    var categoryLabel: String? {
        switch self {
        case .builtIn, .files, .browser, .simulator, .addProject: nil
        case .agentDef: "Agent"
        case .swarm: "Swarm"
        case .file: "File"
        }
    }

    /// Text blob used for fuzzy-filtering in the palette.
    var searchableText: String {
        switch self {
        case .builtIn(let v):
            return "\(v.id) \(v.displayName) \(v.subtitle)"
        case .agentDef(let d):
            return "\(d.name) \(d.agentType) \(d.tags.joined(separator: " "))"
        case .swarm(let s):
            return s.name
        case .files:
            return "files file browser explorer navigator editor markdown"
        case .browser:
            return "browser web url page site"
        case .simulator:
            return "simulator emulator ios iphone ipad android phone mobile app"
        case .addProject:
            return "add project folder git initialize"
        case .file(let f):
            return f.relativePath
        }
    }

    /// Whether selecting this item should skip the prompt phase and execute immediately.
    var skipsPromptPhase: Bool {
        switch self {
        case .builtIn: false
        // A saved prompt is what it runs, and can be typed over.
        case .agentDef(let d): d.template == nil && d.inlinePrompt != nil
        case .swarm, .files, .browser, .simulator, .file, .addProject: true
        }
    }

    /// Only shown when the user has typed a query (one per file would flood the default list).
    var isQueryOnly: Bool {
        if case .file = self { return true }
        return false
    }

    /// The worktree-style name field should be shown in the prompt phase.
    var showsNameField: Bool {
        switch self {
        case .builtIn(let v): v.createsWorktree
        case .agentDef, .swarm, .files, .browser, .simulator, .file, .addProject: false
        }
    }

    /// Whether the prompt text field should be shown in the prompt phase.
    /// Worktree items only need a name, not a prompt.
    var showsPromptField: Bool {
        switch self {
        case .builtIn(let v): !v.createsWorktree
        case .agentDef: true
        case .swarm, .files, .browser, .simulator, .file, .addProject: false
        }
    }

    /// - Parameters:
    ///   - worktreeSubtitle: Where **Worktree** creates, which is always the project level.
    ///   - childWorktreeSubtitle: Where **Child Worktree** creates under. Nil means no worktree
    ///     is selected, so there is nothing to create a child under and the item is not offered.
    static func buildItems(
        builtInVariants: [AgentVariant],
        agents: [AgentDefinition],
        swarms: [SwarmDefinition],
        includeFiles: Bool = false,
        files: [PaletteFileEntry] = [],
        preferredOrder: [String] = [],
        worktreeSubtitle: String? = nil,
        childWorktreeSubtitle: String? = nil
    ) -> [CommandPaletteItem] {
        let builtIns = builtInVariants.compactMap { variant -> CommandPaletteItem? in
            switch variant.kind {
            case .childWorktree:
                return childWorktreeSubtitle.map { .builtIn(variant.withSubtitle($0)) }
            case .worktree:
                return .builtIn(worktreeSubtitle.map { variant.withSubtitle($0) } ?? variant)
            case .agent, .terminal:
                return .builtIn(variant)
            }
        }
        // Projects can each have one of the same name: the first listed is the one offered.
        var offered: Set<String> = []
        let agentItems =
            agents
            .filter(\.availableInCommandDialog)
            .map { CommandPaletteItem.agentDef($0) }
            .filter { offered.insert($0.id).inserted }
        let swarmItems = swarms.map { CommandPaletteItem.swarm($0) }.filter { offered.insert($0.id).inserted }
        let paneItems: [CommandPaletteItem] = includeFiles ? [.files, .browser, .simulator] + files.map { .file($0) } : []
        let items = builtIns + paneItems + agentItems + swarmItems
        var ranks: [String: Int] = [:]
        for (index, id) in preferredOrder.enumerated() where ranks[id] == nil {
            ranks[id] = index
        }
        return items.enumerated().sorted { lhs, rhs in
            let left = ranks[lhs.element.id] ?? Int.max
            let right = ranks[rhs.element.id] ?? Int.max
            return left == right ? lhs.offset < rhs.offset : left < right
        }.map(\.element)
    }
}

extension CommandPaletteItem {
    /// The agent this starts and the role it is set up with; nil when it has none.
    var startsInRole: (agent: String, role: String)? {
        switch self {
        case .builtIn(let variant): variant.kind == .agent ? (variant.id, Roles.full) : nil
        case .agentDef(let def): def.startsInRole.map { (def.agentType, $0) }
        case .swarm, .files, .browser, .simulator, .addProject, .file: nil
        }
    }
}

// MARK: - CommandPaletteResult

enum CommandPaletteResult {
    /// `role` is the one it starts in, here and below; nil for Full.
    case spawnBuiltIn(variant: AgentVariant, prompt: String?, role: String? = nil)
    case spawnAgentDef(def: AgentDefinition, prompt: String?, role: String? = nil)
    case runSwarm(def: SwarmDefinition)
    /// `nested` creates the worktree under the worktree the palette captured when it opened.
    /// Otherwise the worktree is created at the project level.
    case createWorktree(name: String?, nested: Bool)
    /// Show the file navigator in the pane, optionally opened on `path`.
    case openFilePane(path: String?)
    case openBrowserPane
    case openSimulatorPane
    case addProject

    /// Whether the palette's Location says where this starts (MESH-FOUNDATION): a new agent or
    /// a project-level worktree. A Child Worktree grows where its parent is.
    var startsAtLocation: Bool {
        switch self {
        case .spawnBuiltIn, .spawnAgentDef: true
        case .createWorktree(_, let nested): !nested
        case .runSwarm, .openFilePane, .openBrowserPane, .openSimulatorPane, .addProject: false
        }
    }
}
