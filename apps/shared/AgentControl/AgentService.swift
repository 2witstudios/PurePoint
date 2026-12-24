import Foundation

// What the agent model asks of the mesh's machines. `DeviceMachines` answers over a `pu-device/3`
// session, in the daemon's own protocol; the tests and the managed-chat fixture answer from memory.
// Every machine, the session's own included, is named by its mesh member ID.

nonisolated protocol AgentService: Sendable {
    /// The machine at the session's other end.
    var sessionMachine: String { get }
    /// This device's grants there.
    func grants() async throws -> DeviceGrants
    /// Every machine but `skipping`, each as it answers: its agents, projects, worktrees and this
    /// device's grants there. One that can't be read is answered for, offline.
    func inventory(skipping: Set<String>) -> AsyncThrowingStream<AgentMachine, Error>

    func catalog(machine: String, project: String, home: Bool) async throws -> WorkspaceCatalog
    /// The workspace holding `agent`, with its panes and tabs.
    func layout(machine: String, project: String, agent: String) async throws -> AgentWorkspaceLayout
    /// A saved workspace by its ID, for one holding no agent.
    func layout(machine: String, project: String, workspace: String) async throws -> AgentWorkspaceLayout
    func selectTab(
        machine: String, project: String, workspace: String, anchor: String, selection: AgentWorkspaceLayout.Selection) async throws
    /// One project, read whole.
    func project(machine: String, project: String) async throws -> WorkspaceInventory
    /// Makes a change. A refusal, and an answer that never came, are results: this throws nothing.
    func perform(_ request: WorkspaceRequest) async -> WorkspaceOperation

    /// Opens an agent's terminal; its screen comes first.
    func openTerminal(machine: String, agent: String) async throws -> any AgentTerminalStream
    /// Submits a prompt, answered when the agent took it.
    func prompt(machine: String, agent: String, text: String) async throws -> AgentPromptResult
    /// Sends a file to `machine`, answered with where it is there.
    func attach(machine: String, file: AgentAttachment) async throws -> String
    func openBrowser(machine: String, project: String, tab: String) async throws -> (tab: BrowserTabInfo, stream: any AgentBrowserStream)
    /// The tab to show at `place` now that those in `gone` have closed: the one its layout names by
    /// now, one already open on its page, or, when `opening`, a new one. `saving` puts it in the
    /// layout. Nil when there is none and this may not open one.
    func replaceBrowser(at place: BrowserPlace, gone: Set<String>, opening: Bool, saving: Bool) async throws -> String?
    /// The machine's daemon, for what speaks to it directly (a chat's conversation).
    func client(for machine: String) -> DaemonClient
}

/// An agent's terminal, read as fast as it is shown.
nonisolated protocol AgentTerminalStream: AnyObject, Sendable {
    var id: String { get }
    /// The next event; nil once `close` ended it.
    func next() async -> AgentTerminalEvent?
    func input(_ bytes: Data) async throws
    /// Asks for the phone's geometry for as long as this is open.
    func claim(cols: Int, rows: Int) async throws
    func close()
}

nonisolated enum AgentTerminalEvent: Equatable, Sendable {
    case output(Data)
    case size(cols: Int, rows: Int)
    /// What was shown is out of date; the screen follows from the start.
    case reset
    case closed(String)
}

/// A browser tab's page. Closing it hands nothing back; the machine does once nobody watches.
nonisolated protocol AgentBrowserStream: AnyObject, Sendable {
    /// The next event; nil once `close` ended it.
    func next() async -> AgentBrowserEvent?
    func send(_ op: BrowserOp) async throws
    func close()
}

nonisolated enum AgentBrowserEvent: Sendable {
    case frame(BrowserFramePayload)
    case state(BrowserTabInfo)
    case error(String)
    /// `lost` when the connection dropped rather than the tab closing.
    case closed(String, lost: Bool)
}

/// One change to a machine's projects, worktrees or agents.
nonisolated struct WorkspaceRequest: Equatable, Sendable {
    /// How a new top-level worktree gets its base.
    enum Base: Equatable, Sendable {
        /// The daemon's own choice, from what the checkout has.
        case local
        /// Fetched from the remote first.
        case fetched
        /// The person's choice after a failed fetch: the local tip, without fetching.
        case localTip
    }
    enum Action: Equatable, Sendable {
        case spawn(agentType: String, preset: String?, worktree: String?, placement: AgentWorkspacePlacement?)
        case terminal(worktree: String?, placement: AgentWorkspacePlacement?)
        /// `parent` makes it a child, which starts from its parent and never fetches.
        case createWorktree(name: String, parent: String?, base: Base)
        case rename(agent: String, name: String)
        case stop(agent: String)
        case removeProject
        /// Without `apply`, only what converting would do.
        case migrateWorktrees(apply: Bool)
        case removeWorktreeLocal(worktree: String)
        case reorderProjects([String])
    }

    let id: String
    let machine: String
    /// The project's root, or Home's scope; empty for the projects' order.
    var project = ""
    /// The machine's Home rather than a registered project.
    var home = false
    let action: Action
}

/// Work that has to finish in time: past `seconds` it is cancelled, and this throws.
nonisolated final class ReplyDeadline: @unchecked Sendable {
    struct Passed: LocalizedError {
        var errorDescription: String? { "The machine didn't answer in time." }
    }

    private let seconds: Double
    private let lock = NSLock()
    private var until: ContinuousClock.Instant

    private init(_ seconds: Double) {
        self.seconds = seconds
        until = .now + .seconds(seconds)
    }

    /// Starts the wait again: part of the answer came.
    @Sendable func extend() { lock.withLock { until = .now + .seconds(seconds) } }

    private func pass() async throws -> Never {
        while true {
            let until = lock.withLock { self.until }
            guard ContinuousClock.now < until else { throw Passed() }
            try await Task.sleep(until: until, clock: .continuous)
        }
    }

    static func within<T: Sendable>(_ seconds: Double, _ work: @escaping @Sendable () async throws -> T) async throws -> T {
        try await within(seconds) { _ in try await work() }
    }

    /// `seconds` without a sign of an answer, for one that comes in many parts.
    static func within<T: Sendable>(
        _ seconds: Double, _ work: @escaping @Sendable (ReplyDeadline) async throws -> T
    ) async throws -> T {
        let deadline = ReplyDeadline(seconds)
        return try await withThrowingTaskGroup(of: T.self) { group in
            group.addTask { try await work(deadline) }
            group.addTask { try await deadline.pass() }
            defer { group.cancelAll() }
            return try await group.next()!
        }
    }
}
