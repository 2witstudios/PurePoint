import Foundation

struct AgentVariant: Identifiable {
    let id: String
    let displayName: String
    let icon: String  // SF Symbol
    let subtitle: String
    let promptPlaceholder: String
    let kind: Kind

    enum Kind { case agent, terminal, worktree, childWorktree }

    /// The item creates a worktree instead of launching something into the selected one.
    var createsWorktree: Bool { kind == .worktree || kind == .childWorktree }

    /// The same item, saying where it will create.
    func withSubtitle(_ subtitle: String) -> AgentVariant {
        AgentVariant(
            id: id, displayName: displayName, icon: icon, subtitle: subtitle,
            promptPlaceholder: promptPlaceholder, kind: kind)
    }

    // MARK: - Built-in Variants

    static let claude = AgentVariant(
        id: "claude",
        displayName: "Claude",
        icon: "circle.fill",
        subtitle: "AI coding agent",
        promptPlaceholder: "Enter prompt...",
        kind: .agent
    )

    static let codex = AgentVariant(
        id: "codex",
        displayName: "Codex",
        icon: "diamond",
        subtitle: "OpenAI coding CLI",
        promptPlaceholder: "Enter prompt...",
        kind: .agent
    )

    static let opencode = AgentVariant(
        id: "opencode",
        displayName: "OpenCode",
        icon: "diamond",
        subtitle: "Open-source agent",
        promptPlaceholder: "Enter prompt...",
        kind: .agent
    )

    static let terminal = AgentVariant(
        id: "terminal",
        displayName: "Terminal",
        icon: "terminal",
        subtitle: "Shell session",
        promptPlaceholder: "Enter initial command (optional)...",
        kind: .terminal
    )

    // id matches claude variant — it's passed to the daemon as the agent type to spawn
    static let worktree = AgentVariant(
        id: "claude",
        displayName: "Worktree",
        icon: "arrow.triangle.branch",
        subtitle: "Isolated branch",
        promptPlaceholder: "Enter prompt...",
        kind: .worktree
    )

    /// A child of the selected worktree. The palette offers it only while a worktree is selected;
    /// like `worktree` it creates a checkout and never spawns, so its id is never sent.
    static let childWorktree = AgentVariant(
        id: "claude",
        displayName: "Child Worktree",
        icon: "arrow.triangle.branch",
        subtitle: "Child of the selected worktree",
        promptPlaceholder: "Enter prompt...",
        kind: .childWorktree
    )

    /// The known agents installed here and those the user added in Settings › Agents;
    /// `AgentConfigState` keeps this current.
    static var addedAgents: [AgentVariant] = []

    /// A known agent, or one the user added: its type is its name, and it runs `command`.
    static func added(name: String, command: String) -> AgentVariant {
        AgentVariant(
            id: name, displayName: KnownAgent.all[name]?.name ?? name, icon: "chevron.left.forwardslash.chevron.right", subtitle: command,
            promptPlaceholder: "Enter prompt...", kind: .agent)
    }

    static var allVariants: [AgentVariant] { [claude, codex, opencode] + addedAgents + [terminal] }
    /// Both worktree actions. `Worktree` always creates at the project level; `Child Worktree`
    /// needs a selected worktree, so `CommandPaletteItem.buildItems` offers it only with one.
    static var variantsWithWorktree: [AgentVariant] { allVariants + [worktree, childWorktree] }
}
