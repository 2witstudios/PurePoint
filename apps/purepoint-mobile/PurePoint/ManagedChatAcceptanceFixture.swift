#if DEBUG
import SwiftUI

/// A disposable bridge substitute for the native header acceptance tests. Never dials a host.
@MainActor struct ManagedChatAcceptanceFixture: View {
    let width: CGFloat?
    @StateObject private var control: AgentControlModel
    @StateObject private var actions: WorkspaceActions
    @State private var bridge: ManagedChatFixtureBridge
    @State private var path: [MobileRoute] = []

    init(mode: String, width: CGFloat?, session: UUID) {
        self.width = width
        let defaults = UserDefaults(suiteName: "managed-chat-acceptance-" + session.uuidString)!
        _control = StateObject(wrappedValue: AgentControlModel(defaults: defaults))
        _actions = StateObject(wrappedValue: WorkspaceActions(defaults: defaults))
        _bridge = State(initialValue: ManagedChatFixtureBridge(mode: mode, defaults: defaults))
    }

    var body: some View {
        NavigationStack(path: $path) {
            Button("Open fixture workspace", action: openWorkspace)
                .disabled(control.machines.isEmpty)
                .navigationDestination(for: MobileRoute.self) { _ in
                    AgentScreen(model: control, actions: actions, open: open)
                        .frame(width: width)
                }
        }
        // Enter through the same fixture route once the disposable bridge is ready.
        .onChange(of: control.machines.isEmpty) { _, isEmpty in
            if !isEmpty { openWorkspace() }
        }
        .task {
            control.transport(host: "fixture-only", connected: true, request: bridge.request)
        }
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

@MainActor private final class ManagedChatFixtureBridge {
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
    private let project = "/fixture/PurePoint"
    private var names: [(String, String)] = [("ag-first", "Review diff"), ("ag-separate", "Separate agent")]
    private var tabs: [[Int]] = [[0]]
    private var active: [Int] = [0]
    private var focused = 0
    private var agents: [Int: String] = [0: "ag-first"]
    private var next = 10
    private var deferredStandaloneRead: String?
    private var omitNotesInFirstInventory: Bool

    init(mode: String, defaults: UserDefaults) {
        self.mode = mode
        self.defaults = defaults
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

    func request(_ op: String, _ fields: [String: Any]) async throws -> JSONValue {
        switch op {
        case "permissions":
            return try json([
                "terminals": mode == "view" ? "view" : "control", "workspaceManagement": mode != "view",
                "workspace": ["management": true, "layout": true, "layoutSelection": true],
            ])
        case "agents":
            let root = mode == "fresh"
            let visible = omitNotesInFirstInventory ? names.filter { $0.0 != "ag-second" } : names
            omitNotesInFirstInventory = false
            let rows = visible.map { id, name -> [String: Any] in
                ["id": id, "name": name, "agentType": "codex", "state": "running", "mode": "chat",
                 "projectRoot": project, "worktreeId": root ? NSNull() as Any : "wt-chat",
                 "screenAware": false]
            }
            let worktree: [String: Any] = [
                "projectId": project, "id": "wt-chat", "name": "chat", "path": project + "/chat",
                "branch": "pu/chat", "status": "active", "agentIds": visible.map { $0.0 },
            ]
            return try json(["machines": [[
                "id": "studio", "name": "Mac Studio", "online": true, "complete": true,
                "screenMayBeInexact": false, "agents": rows,
                "projects": [["id": project, "name": "PurePoint", "available": true]],
                "worktrees": root ? [] : [worktree],
            ]]])
        case "workspace.layout":
            let id = fields["agentId"] as? String ?? ""
            if deferredStandaloneRead == id {
                deferredStandaloneRead = nil
                throw AgentControlFailure(message: "Standalone layout not ready")
            }
            if !agents.values.contains(id) {
                return try json(["id": "ws-" + id, "focusedLeafId": 0, "canSplit": true, "panes": [
                    ["leafId": 0, "activeTabId": 0, "tabs": [["id": 0, "kind": "agent", "agentId": id]]]
                ]])
            }
            let panes = tabs.enumerated().map { leaf, surfaceIds -> [String: Any] in
                ["leafId": leaf, "activeTabId": active[leaf], "tabs":
                    surfaceIds.compactMap { (surface) -> [String: Any]? in
                        guard let agent = agents[surface] else { return nil }
                        return ["id": surface, "kind": "agent", "agentId": agent]
                    }]
            }
            return try json(["id": "ws-ag-first", "focusedLeafId": focused, "canSplit": tabs.count < 6, "panes": panes])
        case "workspace.selectTab":
            guard mode != "view", let leaf = fields["leafId"] as? Int, let surface = fields["surfaceId"] as? Int,
                  tabs.indices.contains(leaf), tabs[leaf].contains(surface)
            else { throw AgentControlFailure(message: "Invalid fixture selection") }
            active[leaf] = surface
            focused = leaf
            try save()
            return try json(["selected": true])
        case "workspace.catalog":
            return try json(["agents": [["id": "codex", "name": "Codex", "available": true]],
                             "presets": [], "terminalAvailable": false, "complete": true])
        case "workspace.spawn":
            guard mode != "view" else { throw AgentControlFailure(message: "Management is off") }
            let surface = next
            let agent = "ag-new-\(surface)"
            next += 1
            if let leaf = fields["leafId"] as? Int, tabs.indices.contains(leaf) {
                agents[surface] = agent
                if fields["placementAction"] as? String == "splitBelow" {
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
            try save()
            return try json(["operationId": fields["operationId"] as? String ?? "", "state": "succeeded", "detail": ["agentId": agent]])
        case "conversation_get", "conversation_poll":
            let agent = fields["agent_id"] as? String ?? ""
            let known = agent == "ag-first" && mode != "fresh"
            let fresh = mode == "fresh" || agent.hasPrefix("ag-new-")
            var items: [[String: Any]] = fresh ? [] : [
                ["id": "user", "turn_id": "turn", "status": "completed", "type": "user_message", "text": "Read the fixture and check the saved tabs."],
                ["id": "assistant", "turn_id": "turn", "status": "completed", "type": "assistant_message", "text": "The layout is ready for review."],
            ]
            let usage = known ? ["context_used": 76000, "context_window": 200000] : ["context_window": 200000]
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
            return try json(["type": "conversation", "snapshot": [
                "agent_id": agent, "revision": 1, "thread": ["driver": "codex", "model": "fixture"],
                "capabilities": capabilities, "items": items, "requests": [], "queued": [],
                "session": session,
            ]])
        case "conversation_action" where mode == "actions":
            let agent = fields["agent_id"] as? String ?? ""
            let action = (fields["action"] as? [String: Any])?["type"] as? String
            let result: [String: Any] = action == "context_breakdown"
                ? ["type": "context_breakdown", "total": 76000, "window": 200000, "categories": [
                    ["name": "System prompt", "tokens": 3100], ["name": "Messages", "tokens": 72900]]]
                : ["type": "ok"]
            return try json(["type": "conversation_action_result", "agent_id": agent, "result": result])
        case "conversation_review_sources" where mode == "actions":
            return try json(["type": "conversation_review_sources", "agent_id": fields["agent_id"] as? String ?? "",
                             "sources": [
                                "uncommitted": ["files": 2, "added": 10, "removed": 3], "base_branch": "main",
                                "branches": ["main", "origin/main"],
                                "commits": [["sha": "fb71e83d218b0a365c059d9f7c0daa7dba2c685c", "title": "Change add",
                                             "author": "Ada", "at_ms": 1796615396000]],
                             ]])
        default:
            throw AgentControlFailure(message: "Unsupported fixture request")
        }
    }

    private func json(_ object: [String: Any]) throws -> JSONValue {
        try JSONDecoder().decode(JSONValue.self, from: JSONSerialization.data(withJSONObject: object))
    }

    private func save() throws {
        let layout = SavedLayout(
            names: Dictionary(uniqueKeysWithValues: names), tabs: tabs, active: active,
            focused: focused, agents: agents, next: next)
        defaults.set(try JSONEncoder().encode(layout), forKey: "fixture-layout")
    }
}
#endif
