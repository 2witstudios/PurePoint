import Foundation

/// The agents PurePoint knows: what people call each, and the command that signs it in, run in a
/// terminal. Kept equal to the daemon's catalog by a pu-core test
/// (`given_the_apps_agent_lists_should_match_the_catalog`).
nonisolated struct KnownAgent: Equatable, Sendable {
    let name: String
    /// Nil where it depends on the person's provider.
    let login: String?

    static let all: [String: KnownAgent] = [
        "claude": .init(name: "Claude", login: "claude auth login"),
        "codex": .init(name: "Codex", login: "codex login"),
        "opencode": .init(name: "OpenCode", login: "opencode auth login"),
        "pi": .init(name: "pi", login: nil),
        "antigravity": .init(name: "Antigravity", login: "agy acp --login"),
        "minimax": .init(name: "MiniMax Code", login: "mcode login"),
        "cursor": .init(name: "Cursor", login: "cursor-agent login"),
        "copilot": .init(name: "GitHub Copilot", login: "copilot login"),
        "grok": .init(name: "Grok Build", login: "grok login"),
        "gemini": .init(name: "Gemini CLI", login: "gemini"),
        "kimi": .init(name: "Kimi Code", login: "kimi login"),
        "qwen": .init(name: "Qwen Code", login: "qwen"),
        "droid": .init(name: "Droid", login: "droid"),
        "kilo": .init(name: "Kilo Code", login: "kilo auth login"),
        "qoder": .init(name: "Qoder", login: "qodercli"),
        "auggie": .init(name: "Auggie", login: "auggie auth login"),
        "goose": .init(name: "Goose", login: "goose configure"),
        "kiro": .init(name: "Kiro", login: "kiro-cli login"),
        "cline": .init(name: "Cline", login: "cline auth"),
        "devin": .init(name: "Devin", login: "devin auth login"),
        "vibe": .init(name: "Mistral Vibe", login: "vibe --setup"),
    ]

    /// The agent's name, else `fallback`, else its type with a capital.
    static func name(_ agentType: String, fallback: String = "") -> String {
        if let known = all[agentType] { return known.name }
        if !fallback.isEmpty { return fallback }
        return agentType.isEmpty ? "Agent" : agentType.capitalized
    }
}
