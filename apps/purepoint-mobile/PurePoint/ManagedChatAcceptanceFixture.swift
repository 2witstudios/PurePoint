#if DEBUG
import SwiftUI

/// Disposable machines for the native header acceptance tests. Never dials a host.
@MainActor struct ManagedChatAcceptanceFixture: View {
    let width: CGFloat?
    @StateObject private var control: AgentControlModel
    @StateObject private var actions: WorkspaceActions
    @State private var fixture: ManagedChatFixtureMachine
    @State private var path: [MobileRoute] = []

    init(mode: String, width: CGFloat?, session: UUID) {
        self.width = width
        let defaults = UserDefaults(suiteName: "managed-chat-acceptance-" + session.uuidString)!
        _control = StateObject(wrappedValue: AgentControlModel(defaults: defaults))
        _actions = StateObject(wrappedValue: WorkspaceActions(defaults: defaults))
        _fixture = State(initialValue: ManagedChatFixtureMachine(mode: mode, defaults: defaults))
    }

    var body: some View {
        NavigationStack(path: $path) {
            Button("Open fixture workspace", action: openWorkspace)
                .disabled(!ready)
                .navigationDestination(for: MobileRoute.self) { _ in
                    AgentScreen(model: control, actions: actions, open: open)
                        .frame(width: width)
                }
        }
        // Enter through the same fixture route once the disposable machine is ready.
        .onChange(of: ready) { _, isReady in
            if isReady { openWorkspace() }
        }
        .task {
            control.transport(host: "fixture-only", connected: true, service: fixture)
        }
    }

    /// The machine has answered. After a relaunch it is listed from the cache first, offline, and
    /// its agents can't open yet.
    private var ready: Bool {
        control.machines.first.map { $0.online && control.permission(on: $0.id) != .off } ?? false
    }

    private func openWorkspace() {
        guard let machine = control.machines.first,
              let agent = machine.agents.first(where: { $0.id == "ag-first" }) else { return }
        open(machine, agent)
        if control.selected?.agent == agent.id { path = [.agent] }
    }

    private func open(_ machine: AgentMachine, _ agent: ControlledAgent) {
        control.open(machine: machine, agent: agent, context: control.contextToken)
    }
}

@MainActor private final class ManagedChatFixtureMachine: AgentService {
    private struct SavedLayout: Codable {
        let names: [String: String]
        let tabs: [[Int]]
        let active: [Int]
        let focused: Int
        let agents: [Int: String]
        let next: Int
    }

    private let mode: String
    private let defaults: UserDefaults
    private var project: String { mode == "home" ? "/fixture/home" : "/fixture/PurePoint" }
    private var names: [(String, String)] = [("ag-first", "Review diff"), ("ag-separate", "Separate agent")]
    private var tabs: [[Int]] = [[0]]
    private var active: [Int] = [0]
    private var focused = 0
    private var agents: [Int: String] = [0: "ag-first"]
    private var next = 10
    private var deferredStandaloneRead: String?
    private var omitNotesInFirstInventory: Bool
    nonisolated let sessionMachine = "studio"
    nonisolated private let daemon: ScriptedDaemon

    init(mode: String, defaults: UserDefaults) {
        self.mode = mode
        self.defaults = defaults
        daemon = ScriptedDaemon { request, connection in Self.answer(request, on: connection, mode: mode) }
        omitNotesInFirstInventory = mode == "inventory-gap"
        if let data = defaults.data(forKey: "fixture-layout"), let saved = try? JSONDecoder().decode(SavedLayout.self, from: data) {
            names = saved.names.sorted { $0.key < $1.key }.map { ($0.key, $0.value) }
            tabs = saved.tabs
            active = saved.active
            focused = saved.focused
            agents = saved.agents
            next = saved.next
        } else if mode != "fresh" {
            names += [
                ("ag-second", "Notes"), ("ag-third", "Check desktop"), ("ag-fourth", "Check iPad"),
                ("ag-fifth", "Prepare regression evidence"), ("ag-sixth", "Review branch parity"),
                ("ag-seventh", "Reopen fixture"), ("ag-eighth", "Write the handoff"),
            ]
            tabs = [[0, 1, 2, 3], [4, 5, 6, 7]]
            active = [0, 4]
            for (surface, agent) in names.filter({ $0.0 != "ag-separate" }).enumerated() {
                agents[surface] = agent.0
            }
        }
    }

    private var granted: DeviceGrants {
        let access: DeviceGrants.Access = mode == "view" ? .view : .control
        return DeviceGrants(
            terminals: access, machineTerminals: access, workspaceManagement: mode != "view",
            machineHome: mode == "home", push: false)
    }

    @MainActor func grants() async throws -> DeviceGrants { granted }

    nonisolated func inventory(skipping: Set<String>) -> AsyncThrowingStream<AgentMachine, Error> { .answers { await self.inventory() } }

    private func inventory() -> AgentInventory {
        let root = mode == "fresh" || mode == "home"
        let visible = omitNotesInFirstInventory ? names.filter { $0.0 != "ag-second" } : names
        omitNotesInFirstInventory = false
        let agents = visible.map { id, name in
            ControlledAgent(
                id: id, name: name, agentType: mode == "terminal" ? "terminal" : "codex", state: "running", projectRoot: project, worktreeId: root ? nil : "wt-chat",
                screenAware: false, phase: nil, idleSeconds: nil, startedAt: nil,
                mode: mode == "terminal" ? nil : "chat", cwd: project)
        }
        let worktree = WorkspaceWorktree(
            projectId: project, id: "wt-chat", name: "chat", path: project + "/chat", branch: "pu/chat", status: "active",
            agentIds: visible.map { $0.0 })
        // In "locations" a second machine holds the same project.
        let identity = mode == "locations" ? ProjectIdentity(projectId: "p-fixture") : nil
        func machine(_ id: String, _ name: String, _ agents: [ControlledAgent], _ worktrees: [WorkspaceWorktree]) -> AgentMachine {
            let place = WorkspaceProject(
                id: project, name: mode == "home" ? "Home" : "PurePoint", available: true, error: nil, identity: identity)
            return AgentMachine(
                id: id, name: name, online: true, protocolVersion: 24, error: nil, complete: true, agents: agents,
                registeredProjects: mode == "home" ? [] : [place], machineHome: mode == "home" ? place : nil,
                worktrees: worktrees, metadataStatus: "complete", metadataError: nil, grants: granted)
        }
        let studio = machine(sessionMachine, "Mac Studio", agents, root ? [] : [worktree])
        return AgentInventory(machines: mode == "locations" ? [studio, machine("macbook", "MacBook", [], [])] : [studio])
    }

    @MainActor func catalog(machine: String, project: String, home: Bool) async throws -> WorkspaceCatalog {
        WorkspaceCatalog(agents: [.init(id: "codex", name: "Codex", available: true)], presets: [], terminalAvailable: false, complete: true)
    }

    @MainActor func layout(machine: String, project: String, agent: String) async throws -> AgentWorkspaceLayout {
        // Home has no saved workspaces.
        guard mode != "home" else { throw unsupported }
        if deferredStandaloneRead == agent {
            deferredStandaloneRead = nil
            throw AgentControlFailure(message: "Standalone layout not ready")
        }
        func tab(_ surface: Int, _ agent: String) -> AgentWorkspaceLayout.Tab { .init(id: surface, kind: "agent", agentId: agent, path: nil) }
        guard agents.values.contains(agent) else {
            return AgentWorkspaceLayout(
                id: "ws-" + agent, focusedLeafId: 0, canSplit: true, panes: [.init(leafId: 0, activeTabId: 0, tabs: [tab(0, agent)])])
        }
        let panes = tabs.enumerated().map { leaf, surfaces in
            AgentWorkspaceLayout.Pane(
                leafId: leaf, activeTabId: active[leaf], tabs: surfaces.compactMap { surface in agents[surface].map { tab(surface, $0) } })
        }
        return AgentWorkspaceLayout(id: "ws-ag-first", focusedLeafId: focused, canSplit: tabs.count < 6, panes: panes)
    }

    @MainActor func layout(machine: String, project: String, workspace: String) async throws -> AgentWorkspaceLayout { throw unsupported }

    @MainActor func selectTab(
        machine: String, project: String, workspace: String, anchor: String, selection: AgentWorkspaceLayout.Selection
    ) async throws {
        guard mode != "view", tabs.indices.contains(selection.leafId), tabs[selection.leafId].contains(selection.surfaceId)
        else { throw AgentControlFailure(message: "Invalid fixture selection") }
        active[selection.leafId] = selection.surfaceId
        focused = selection.leafId
        try save()
    }

    @MainActor func project(machine: String, project: String) async throws -> WorkspaceInventory { throw unsupported }

    @MainActor func perform(_ request: WorkspaceRequest) async -> WorkspaceOperation {
        guard mode != "view", case let .spawn(_, _, _, placement) = request.action else {
            return WorkspaceOperation(operationId: request.id, state: "failed", message: "Unsupported fixture request", detail: nil)
        }
        let surface = next
        let agent = "ag-new-\(surface)"
        next += 1
        if let placement, tabs.indices.contains(placement.leafId) {
            let leaf = placement.leafId
            agents[surface] = agent
            if placement.action == .splitBelow {
                focused = leaf + 1
                tabs.insert([surface], at: focused)
                active.insert(surface, at: focused)
            } else {
                focused = leaf
                let index = tabs[leaf].firstIndex(of: active[leaf]) ?? tabs[leaf].count - 1
                tabs[leaf].insert(surface, at: index + 1)
                active[leaf] = surface
            }
        }
        if !agents.values.contains(agent) { deferredStandaloneRead = agent }
        names.append((agent, "Codex \(surface)"))
        try? save()
        return WorkspaceOperation(operationId: request.id, state: "succeeded", message: nil, detail: .init(agentId: agent, worktreeId: nil))
    }

    nonisolated private var unsupported: AgentControlFailure { AgentControlFailure(message: "Unsupported fixture request") }
    @MainActor func openTerminal(machine: String, agent: String) async throws -> any AgentTerminalStream { throw unsupported }
    @MainActor func prompt(machine: String, agent: String, text: String) async throws -> AgentPromptResult { throw unsupported }
    @MainActor func attach(machine: String, file: AgentAttachment) async throws -> String { throw unsupported }
    @MainActor func openBrowser(machine: String, project: String, tab: String) async throws -> (tab: BrowserTabInfo, stream: any AgentBrowserStream) {
        throw unsupported
    }
    @MainActor func replaceBrowser(at place: BrowserPlace, gone: Set<String>, opening: Bool, saving: Bool) async throws -> String? { throw unsupported }
    nonisolated func client(for machine: String) -> DaemonClient { daemon.client(machine) }

    /// The machine's daemon, for the chats.
    nonisolated private static func answer(_ request: [String: Any], on connection: ScriptedDaemon.Connection, mode: String) {
        let agent = request["agent_id"] as? String ?? ""
        switch request["type"] as? String {
        case "conversation_subscribe":
            let known = agent == "ag-first" && mode != "fresh"
            let fresh = mode == "fresh" || agent.hasPrefix("ag-new-")
            var items: [[String: Any]] = fresh ? [] : [
                ["id": "user", "turn_id": "turn", "status": "completed", "type": "user_message", "text": "Read the fixture and check the saved tabs."],
                ["id": "assistant", "turn_id": "turn", "status": "completed", "type": "assistant_message", "text": "The layout is ready for review."],
            ]
            var usage = known ? ["context_used": 76000, "context_window": 200000] : ["context_window": 200000]
            // As Claude does, it says where it compacts.
            if mode == "home" { usage["compact_at"] = 167000 }
            var capabilities: [String: Any] = ["streaming": true]
            var session: [String: Any] = ["usage": usage]
            if mode == "actions" {
                // A Codex chat that can rewind, fork at a message, review and break down its context.
                capabilities = ["streaming": true, "rewind": true, "fork": true, "review_targets": true, "context_breakdown": true]
                items.append(["id": "user-2", "turn_id": "turn-2", "status": "completed", "type": "user_message",
                              "text": "Try it with a cache", "rewind": ["conversation"]])
                session["rewind_options"] = [[
                    "id": "conversation", "label": "Rewind conversation",
                    "description": "Removes this message and everything after it from Codex's history. Files are not restored.",
                    "restores_files": false, "rewinds_conversation": true,
                ]]
            }
            connection.reply(["type": "conversation_subscribed", "snapshot": [
                "agent_id": agent, "revision": 1, "thread": ["driver": "codex", "model": "fixture"],
                "capabilities": capabilities, "items": items, "requests": [], "queued": [],
                "session": session,
            ]])
        case "conversation_action" where mode == "actions":
            let action = (request["action"] as? [String: Any])?["type"] as? String
            let result: [String: Any] = action == "context_breakdown"
                ? ["type": "context_breakdown", "total": 76000, "window": 200000, "categories": [
                    ["name": "System prompt", "tokens": 3100], ["name": "Messages", "tokens": 72900]]]
                : ["type": "ok"]
            connection.reply(["type": "conversation_action_result", "agent_id": agent, "result": result])
        case "conversation_review_sources" where mode == "actions":
            connection.reply(["type": "conversation_review_sources", "agent_id": agent,
                              "sources": [
                                "uncommitted": ["files": 2, "added": 10, "removed": 3], "base_branch": "main",
                                "branches": ["main", "origin/main"],
                                "commits": [["sha": "fb71e83d218b0a365c059d9f7c0daa7dba2c685c", "title": "Change add",
                                             "author": "Ada", "at_ms": 1796615396000]],
                              ]])
        default:
            connection.reply(["type": "error", "code": "PARSE_ERROR", "message": "Unsupported fixture request"])
        }
    }

    private func save() throws {
        let layout = SavedLayout(
            names: Dictionary(uniqueKeysWithValues: names), tabs: tabs, active: active,
            focused: focused, agents: agents, next: next)
        defaults.set(try JSONEncoder().encode(layout), forKey: "fixture-layout")
    }
}
#endif
