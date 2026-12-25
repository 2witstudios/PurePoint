import Foundation

// MARK: - Workspace commands (crates/pu-core/src/protocol/workspace.rs)

/// Which side of a pane a new pane goes on.
nonisolated enum PaneSide: String, Codable, Equatable, Sendable {
    case right
    case below

    /// "to the right" / "below", as the answer messages say it.
    var phrase: String { self == .right ? "to the right" : "below" }
}

/// `focus_pane`'s direction.
nonisolated enum FocusDirection: String, Codable, Sendable {
    case up, down, left, right
}

/// A workspace command from an agent (`pu workspace`, `pu pane`, `pu tab`, `pu browser show`).
/// Pane ids are leaf ids, tab ids are surface ids, both within the workspace the command
/// resolves to. A `nil` pane means the pane holding the caller's chat (or the focused pane).
nonisolated enum WorkspaceCommand: Codable, Equatable, Sendable {
    case snapshot(all: Bool)
    case splitPane(pane: Int?, side: PaneSide)
    case closePane(pane: Int)
    case focusPane(pane: Int?, direction: FocusDirection?)
    case openTab(pane: Int?, newPane: PaneSide?, agentId: String?)
    case selectTab(tab: Int)
    case moveTab(tab: Int, toPane: Int?, index: Int?, newPane: PaneSide?)
    case closeTab(tab: Int)
    case showPage(browserTab: String)
    case showSim(simId: String)

    private enum CodingKeys: String, CodingKey {
        case action, all, pane, side, direction, tab, index
        case newPane = "new_pane"
        case agentId = "agent_id"
        case toPane = "to_pane"
        case browserTab = "browser_tab"
        case simId = "sim_id"
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let action = try c.decode(String.self, forKey: .action)
        switch action {
        case "snapshot":
            self = .snapshot(all: try c.decodeIfPresent(Bool.self, forKey: .all) ?? false)
        case "split_pane":
            self = .splitPane(
                pane: try c.decodeIfPresent(Int.self, forKey: .pane),
                side: try c.decodeIfPresent(PaneSide.self, forKey: .side) ?? .right)
        case "close_pane":
            self = .closePane(pane: try c.decode(Int.self, forKey: .pane))
        case "focus_pane":
            self = .focusPane(
                pane: try c.decodeIfPresent(Int.self, forKey: .pane),
                direction: try c.decodeIfPresent(FocusDirection.self, forKey: .direction))
        case "open_tab":
            self = .openTab(
                pane: try c.decodeIfPresent(Int.self, forKey: .pane),
                newPane: try c.decodeIfPresent(PaneSide.self, forKey: .newPane),
                agentId: try c.decodeIfPresent(String.self, forKey: .agentId))
        case "select_tab":
            self = .selectTab(tab: try c.decode(Int.self, forKey: .tab))
        case "move_tab":
            self = .moveTab(
                tab: try c.decode(Int.self, forKey: .tab),
                toPane: try c.decodeIfPresent(Int.self, forKey: .toPane),
                index: try c.decodeIfPresent(Int.self, forKey: .index),
                newPane: try c.decodeIfPresent(PaneSide.self, forKey: .newPane))
        case "close_tab":
            self = .closeTab(tab: try c.decode(Int.self, forKey: .tab))
        case "show_page":
            self = .showPage(browserTab: try c.decode(String.self, forKey: .browserTab))
        case "show_sim":
            self = .showSim(simId: try c.decode(String.self, forKey: .simId))
        default:
            throw DecodingError.dataCorruptedError(
                forKey: .action, in: c, debugDescription: "unknown workspace action \(action)")
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case .snapshot(let all):
            try c.encode("snapshot", forKey: .action)
            if all { try c.encode(true, forKey: .all) }
        case .splitPane(let pane, let side):
            try c.encode("split_pane", forKey: .action)
            try c.encodeIfPresent(pane, forKey: .pane)
            try c.encode(side, forKey: .side)
        case .closePane(let pane):
            try c.encode("close_pane", forKey: .action)
            try c.encode(pane, forKey: .pane)
        case .focusPane(let pane, let direction):
            try c.encode("focus_pane", forKey: .action)
            try c.encodeIfPresent(pane, forKey: .pane)
            try c.encodeIfPresent(direction, forKey: .direction)
        case .openTab(let pane, let newPane, let agentId):
            try c.encode("open_tab", forKey: .action)
            try c.encodeIfPresent(pane, forKey: .pane)
            try c.encodeIfPresent(newPane, forKey: .newPane)
            try c.encodeIfPresent(agentId, forKey: .agentId)
        case .selectTab(let tab):
            try c.encode("select_tab", forKey: .action)
            try c.encode(tab, forKey: .tab)
        case .moveTab(let tab, let toPane, let index, let newPane):
            try c.encode("move_tab", forKey: .action)
            try c.encode(tab, forKey: .tab)
            try c.encodeIfPresent(toPane, forKey: .toPane)
            try c.encodeIfPresent(index, forKey: .index)
            try c.encodeIfPresent(newPane, forKey: .newPane)
        case .closeTab(let tab):
            try c.encode("close_tab", forKey: .action)
            try c.encode(tab, forKey: .tab)
        case .showPage(let browserTab):
            try c.encode("show_page", forKey: .action)
            try c.encode(browserTab, forKey: .browserTab)
        case .showSim(let simId):
            try c.encode("show_sim", forKey: .action)
            try c.encode(simId, forKey: .simId)
        }
    }
}

/// What the app did with a command.
nonisolated enum WorkspaceOutcome: String, Codable, Equatable, Sendable {
    case applied
    case unchanged
    case refused
    case notFound = "not_found"
}

/// The app's answer to one command, written back on the workspace stream.
nonisolated struct WorkspaceAnswer: Codable, Equatable, Sendable {
    var outcome: WorkspaceOutcome
    var message: String
    var snapshot: WorkspaceLayoutSnapshot?
    var others: [WorkspaceSummary]

    init(outcome: WorkspaceOutcome, message: String, snapshot: WorkspaceLayoutSnapshot? = nil, others: [WorkspaceSummary] = []) {
        self.outcome = outcome
        self.message = message
        self.snapshot = snapshot
        self.others = others
    }

    private enum CodingKeys: String, CodingKey { case outcome, message, snapshot, others }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        outcome = try c.decode(WorkspaceOutcome.self, forKey: .outcome)
        message = try c.decode(String.self, forKey: .message)
        snapshot = try c.decodeIfPresent(WorkspaceLayoutSnapshot.self, forKey: .snapshot)
        others = try c.decodeIfPresent([WorkspaceSummary].self, forKey: .others) ?? []
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(outcome, forKey: .outcome)
        try c.encode(message, forKey: .message)
        try c.encodeIfPresent(snapshot, forKey: .snapshot)
        if !others.isEmpty { try c.encode(others, forKey: .others) }
    }
}

nonisolated extension WorkspaceAnswer {
    /// The first protocol whose daemon knows a simulator tab.
    static let simulatorProtocol = 27

    var namesSimulator: Bool {
        snapshot?.panes.contains { $0.tabs.contains { $0.content == .simulator } } ?? false
    }

    /// The same answer without the one word an older daemon can't read, which would end the
    /// project's workspace stream. A simulator tab is a page to it, under its own name.
    var withoutSimulators: WorkspaceAnswer {
        var answer = self
        answer.snapshot?.panes = (snapshot?.panes ?? []).map { pane in
            var pane = pane
            pane.tabs = pane.tabs.map { tab in
                guard tab.content == .simulator else { return tab }
                var tab = tab
                (tab.content, tab.simId) = (.page, nil)
                return tab
            }
            return pane
        }
        return answer
    }
}

/// One workspace as an agent sees it (Rust `WorkspaceSnapshot`; this app already has a
/// `WorkspaceSnapshot`, the project status `WorkspaceService` loads).
nonisolated struct WorkspaceLayoutSnapshot: Codable, Equatable, Sendable {
    var id: String
    var name: String
    var onScreen: Bool
    /// The on-screen workspace's name, when the person is looking at another one.
    var personIn: String?
    /// Reading order: top to bottom, then left to right.
    var panes: [PaneSnapshot]

    private enum CodingKeys: String, CodingKey {
        case id, name, panes
        case onScreen = "on_screen"
        case personIn = "person_in"
    }
}

nonisolated struct PaneSnapshot: Codable, Equatable, Sendable {
    var id: Int
    /// The pane's region as fractions (0–1) of the workspace.
    var x: Double
    var y: Double
    var width: Double
    var height: Double
    var focused: Bool
    var tabs: [TabSnapshot]
}

nonisolated enum WorkspaceTabContent: String, Codable, Equatable, Sendable {
    case agent
    case page
    case file
    case simulator
    case empty
}

nonisolated struct TabSnapshot: Codable, Equatable, Sendable {
    var id: Int
    var shown: Bool
    var content: WorkspaceTabContent
    var title: String
    var agentId: String?
    var url: String?
    var path: String?
    var simId: String?
    var openedBy: String?
    var openedAtMs: Int64?

    private enum CodingKeys: String, CodingKey {
        case id, shown, content, title, url, path
        case agentId = "agent_id"
        case simId = "sim_id"
        case openedBy = "opened_by"
        case openedAtMs = "opened_at_ms"
    }
}

nonisolated struct WorkspaceSummary: Codable, Equatable, Sendable {
    var id: String
    var name: String
    var onScreen: Bool
    var panes: Int
    var tabs: Int

    private enum CodingKeys: String, CodingKey {
        case id, name, panes, tabs
        case onScreen = "on_screen"
    }
}

/// A command the daemon hands to this app (`workspace_event`). Every one must be answered.
nonisolated struct WorkspaceEvent: Decodable, Equatable, Sendable {
    let projectRoot: String
    let requestId: String
    /// The agent that sent it; commands act on that agent's workspace.
    let caller: String?
    /// A workspace the command names explicitly.
    let workspace: String?
    let command: WorkspaceCommand

    private enum CodingKeys: String, CodingKey {
        case caller, workspace, command
        case projectRoot = "project_root"
        case requestId = "request_id"
    }
}
