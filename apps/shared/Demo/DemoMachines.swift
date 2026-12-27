import Foundation

/// The demo's machines, for an iPhone or iPad with no computer connected: daemons in memory that
/// answer in the daemon's own protocol, so every screen works as it does with real ones. Nothing
/// leaves the device, and what the person does here lasts as long as this object.
nonisolated final class DemoMachines: @unchecked Sendable {
    typealias Frame = DemoContent.Frame
    typealias Connection = ScriptedDaemon.Connection

    private struct Chat {
        var items: [Frame]
        var requests: [Frame] = []
        var turn: Frame?
        var revision = 1
        /// Messages sent while a turn runs, each with its ID.
        var waiting: [(id: String, text: String)] = []
        var isRunning: Bool { turn?["status"] as? String == "running" }
    }
    private struct Shell {
        var screen: String
        var line = ""
        var size = (cols: 80, rows: 24)
        /// Who watches it, and whether they have its screen yet.
        var watchers: [(connection: Connection, shown: Bool)] = []
    }

    private let lock = NSRecursiveLock()
    /// How long a step of a reply takes.
    private let pace: Duration
    private var projects = DemoContent.projects
    private var worktrees = DemoContent.worktrees
    private var agents = DemoContent.agents
    private var chats: [String: Chat] = [:]
    private var shells: [String: Shell] = [:]
    private var files: [String: Data] = [:]
    /// What agents changed in a checkout and haven't committed, by its path.
    private var changes: [String: [DemoContent.Change]] = [:]
    /// When each file was last written, for those written here: the rest are as old as each other.
    private var modified: [String: Int64] = [:]
    private var written: Int64 = 1
    private var made = 0
    private var following: [String: [Connection]] = [:]
    private var status: [(root: String, connection: Connection)] = []
    private var daemons: [String: ScriptedDaemon] = [:]

    init(pace: Duration = .milliseconds(60)) {
        self.pace = pace
        for agent in agents {
            chats[agent.id] = Chat(items: DemoContent.chat(agent.id), requests: DemoContent.request(agent.id).map { [$0] } ?? [])
            if agent.state == .permission || agent.state == .question {
                chats[agent.id]?.turn = ["id": "t0", "status": "running", "acknowledged": true, "started_at_ms": Self.now - 60_000]
            }
            if agent.isTerminal { shells[agent.id] = Shell(screen: DemoContent.screen(agent)) }
        }
        for project in projects { addFiles(project.root, project: project.name) }
        for worktree in worktrees { addFiles(worktree.path, project: (worktree.project as NSString).lastPathComponent) }
        for agent in agents {
            let root = cwd(agent), made = DemoContent.changes(agent.id)
            if agent.id != DemoContent.committed { changes[root, default: []] += made }
            for change in made { files[root + "/" + change.path] = Data(change.text.utf8) }
        }
        for machine in DemoContent.machines {
            daemons[machine.id] = ScriptedDaemon { [weak self] request, connection in self?.answer(request, from: machine.id, on: connection) }
        }
    }

    /// A machine's daemon. One the demo doesn't have answers nothing but errors.
    func transport(for machine: String) -> ScriptedDaemon {
        daemons[machine] ?? ScriptedDaemon { _, connection in Self.refuse("NOT_FOUND", "The demo has no such machine.", connection) }
    }
    func client(for machine: String) -> DaemonClient { transport(for: machine).client(machine) }

    // MARK: Answering

    private static var now: Int64 { Int64(Date().timeIntervalSince1970 * 1000) }
    private static func refuse(_ code: String, _ message: String, _ connection: Connection) {
        connection.reply(["type": "error", "code": code, "message": message])
    }

    private func answer(_ request: Frame, from machine: String, on connection: Connection) {
        lock.lock()
        defer { lock.unlock() }
        let root = request["project_root"] as? String
        let agent = request["agent_id"] as? String ?? ""
        switch request["type"] as? String {
        case "health":
            connection.reply([
                "type": "health_report", "pid": 1, "uptime_seconds": 3600, "protocol_version": DaemonProtocol.version,
                "projects": roots(machine), "agent_count": agents.count,
            ])
        case "device_grants":
            connection.reply([
                "type": "device_grants", "terminals": "control", "machine_terminals": "control", "workspace_management": true,
                "machine_home": false, "push": false,
            ])
        case "inventory": inventory(request, machine, connection)
        case "get_config":
            connection.reply(["type": "config_report", "default_agent": "claude", "terminal_available": true, "agents": ["claude", "codex", "opencode"].map {
                ["id": $0, "name": DemoContent.agentNames[$0] ?? $0, "command": $0, "resolved_launch_args": [String](), "interactive": true, "available": true] as Frame
            }])
        case "list_agent_defs": connection.reply(["type": "agent_def_list", "agent_defs": [Frame]()])
        case "list_swarm_defs": connection.reply(["type": "swarm_def_list", "swarm_defs": [Frame]()])
        case "list_templates": connection.reply(["type": "template_list", "templates": [Frame]()])
        case "role_list": connection.reply(["type": "role_list", "roles": [Frame]()])
        case "agent_health":
            connection.reply(["type": "agent_health_report", "agents": ["claude", "codex", "opencode"].map {
                ["agent": $0, "installed": true, "signed_in": true, "chat": "supported"] as Frame
            }])

        case "subscribe_projects":
            connection.reply(["type": "projects_subscribed"])
            connection.reply(["type": "projects_changed", "projects": roots(machine),
                              "identities": projects.filter { $0.machine == machine }.map { entry($0) }])
        case "subscribe_status":
            guard let root else { return }
            status.removeAll { $0.connection.isClosed }
            status.append((root, connection))
            connection.reply(["type": "status_subscribed"])
            connection.reply(report(root).merging(["type": "status_event"]) { $1 })
        case "status": connection.reply(report(root ?? "").merging(["type": "status_report"]) { $1 })
        case "subscribe_workspace": connection.reply(["type": "workspace_subscribed"])

        case "spawn": spawn(request, root ?? "", connection)
        case "rename":
            guard let index = agents.firstIndex(where: { $0.id == agent }), let name = request["name"] as? String else { return gone(connection) }
            agents[index].name = name
            connection.reply(["type": "rename_result", "agent_id": agent, "name": name])
            changed(agents[index].project)
        case "kill":
            let target = request["target"] as? Frame
            let ended = agents.filter {
                $0.project == root && (target == nil || $0.id == target?["agent"] as? String
                    || ($0.worktree != nil && $0.worktree == target?["worktree"] as? String))
            }
            end(ended)
            connection.reply(["type": "kill_result", "killed": ended.map(\.id)])
        case "create_worktree": createWorktree(request, root ?? "", connection)
        case "nested_worktree": createWorktree(request["request"] as? Frame ?? [:], root ?? "", connection)
        case "delete_worktree", "delete_worktree_local":
            let id = request["worktree_id"] as? String ?? ""
            guard worktrees.contains(where: { $0.id == id }) else {
                return Self.refuse("WORKTREE_NOT_FOUND", "That worktree is no longer here.", connection)
            }
            let ended = agents.filter { $0.worktree == id }
            worktrees.removeAll { $0.id == id }
            end(ended)
            connection.reply(["type": "delete_worktree_result", "worktree_id": id, "killed_agents": ended.map(\.id),
                              "directory_removed": true, "branch_deleted": true])
            changed(root ?? "")
        case "reorder_projects":
            let order = request["project_roots"] as? [String] ?? []
            projects.sort { (order.firstIndex(of: $0.root) ?? .max) < (order.firstIndex(of: $1.root) ?? .max) }
            connection.reply(["type": "project_order", "project_roots": roots(machine)])

        case "conversation_subscribe", "conversation_get": follow(request, agent, connection)
        case "conversation_submit", "conversation_submit_steered", "conversation_send": submit(request, agent, connection)
        case "conversation_respond": respond(request, agent, connection)
        case "conversation_interrupt":
            endTurn(agent, "interrupted")
            connection.reply(["type": "ok"])

        case "attach": attach(agent, connection)
        case "claim_size", "resize": resize(request, connection)
        case "input": type(request, agent, connection)

        case "fs_read": read(request["path"] as? String ?? "", connection)
        case "fs_stat": stat(request["path"] as? String ?? "", connection)
        case "fs_list": list(request, connection)
        case "fs_write": write(request, connection)
        case "subscribe_fs": connection.reply(["type": "fs_subscribed", "root": request["root"] ?? ""])
        case "git_exec":
            let output = DemoContent.git(request["args"] as? [String] ?? [], changes: changes[request["cwd"] as? String ?? ""] ?? [])
            connection.reply(["type": "git_exec_result", "exit_code": 0, "stdout_base64": Data(output.utf8).base64EncodedString(),
                              "stderr_base64": "", "truncated": false])
        default: Self.refuse("UNSUPPORTED", "The demo can't do this. Connect a computer to use it.", connection)
        }
    }

    private func gone(_ connection: Connection) { Self.refuse("AGENT_NOT_FOUND", "That agent has ended.", connection) }

    // MARK: Projects and agents

    private func roots(_ machine: String) -> [String] { projects.filter { $0.machine == machine }.map(\.root) }

    private func entry(_ project: DemoContent.Project) -> Frame {
        ["project_root": project.root, "name": project.name, "available": true, "project_id": "p-demo-" + project.name,
         "remote_key": "github.com/acme/" + project.name, "default_branch": "main", "current_branch": "main", "repo_name": project.name]
    }

    private func inventory(_ request: Frame, _ machine: String, _ connection: Connection) {
        let only = request["project_root"] as? String
        let shown = projects.filter { $0.machine == machine && (only == nil || $0.root == only) }
        let roots = Set(shown.map(\.root))
        var report: Frame = ["type": "inventory", "complete": true, "projects": shown.map(entry)]
        report["project_root"] = only
        switch request["kind"] as? String {
        case "agents": report["agents"] = agents.filter { roots.contains($0.project) }.map(row)
        case "worktrees":
            report["worktrees"] = worktrees.filter { roots.contains($0.project) }.map { worktree -> Frame in
                ["project_root": worktree.project, "id": worktree.id, "name": worktree.branch, "path": worktree.path, "branch": worktree.branch,
                 "base_branch": "main", "status": "active", "agent_ids": agents.filter { $0.worktree == worktree.id }.map(\.id)]
            }
        default: break
        }
        connection.reply(report)
    }

    private func cwd(_ agent: DemoContent.Agent) -> String { worktrees.first { $0.id == agent.worktree }?.path ?? agent.project }

    private func row(_ agent: DemoContent.Agent) -> Frame {
        var row: Frame = ["id": agent.id, "name": agent.name, "agent_type": agent.type, "state": "running", "project_root": agent.project,
                          "cwd": cwd(agent), "screen_aware": false, "signal": signal(agent)]
        row["worktree_id"] = agent.worktree
        row["mode"] = agent.isTerminal ? nil : "chat"
        return row
    }

    private func signal(_ agent: DemoContent.Agent) -> Frame {
        let session = agent.isTerminal ? "" : "demo-" + agent.id
        var identity: Frame = ["agent_id": agent.id, "launch_id": "demo", "generation": 1, "native_session_id": session]
        identity["worktree_id"] = agent.worktree
        var signal: Frame = [
            "schema_version": 1, "identity": identity, "activity": agent.state == .finished || agent.state == .idle ? "idle" : "working",
            "pending_attention": [Frame](),
            "observation": ["state": "current", "last_received_at_ms": Self.now - 1000, "expires_at_ms": Self.now + 86_400_000] as Frame,
        ]
        switch agent.state {
        case .permission, .question:
            signal["pending_attention"] = [[
                "request_id": "ask-" + agent.id, "kind": agent.state == .question ? "question" : "permission", "event_id": "event-" + agent.id,
                "confidence": "authoritative",
            ] as Frame]
        case .finished: signal["outcome"] = ["kind": "completed", "event_id": "done-" + agent.id, "confidence": "authoritative"] as Frame
        case .idle:
            signal["evidence"] = ["tool": agent.type, "tool_version": "1", "adapter_version": "1", "confidence": "authoritative", "event_id": "idle"] as Frame
        case .working: break
        }
        return signal
    }

    private func state(_ agent: DemoContent.Agent) -> String { agent.state == .working ? "streaming" : "waiting" }

    /// A project as its status stream sends it.
    private func report(_ root: String) -> Frame {
        func manifest(_ agent: DemoContent.Agent) -> Frame {
            var entry: Frame = [
                "id": agent.id, "name": agent.name, "agentType": agent.type, "status": state(agent),
                "startedAt": Self.started, "signal": signal(agent),
            ]
            if !agent.isTerminal { entry["mode"] = "chat"; entry["sessionId"] = "demo-" + agent.id }
            return entry
        }
        return [
            "agents": agents.filter { $0.project == root && $0.worktree == nil }.map { agent in
                var entry = row(agent)
                entry["status"] = state(agent)
                entry["suspended"] = false
                entry["started_at"] = Self.started
                if !agent.isTerminal { entry["session_id"] = "demo-" + agent.id }
                return entry
            },
            "worktrees": worktrees.filter { $0.project == root }.map { worktree -> Frame in
                ["id": worktree.id, "name": worktree.branch, "path": worktree.path, "branch": worktree.branch, "baseBranch": "main",
                 "status": "active", "createdAt": Self.started,
                 "agents": Dictionary(uniqueKeysWithValues: agents.filter { $0.worktree == worktree.id }.map { ($0.id, manifest($0)) })]
            },
        ]
    }
    private static let started = ISO8601DateFormatter().string(from: Date(timeIntervalSinceNow: -1800))

    /// Tells whoever follows the project.
    private func changed(_ root: String) {
        status.removeAll { $0.connection.isClosed }
        for watcher in status where watcher.root == root {
            watcher.connection.reply(report(root).merging(["type": "status_event"]) { $1 })
        }
    }

    private func end(_ ended: [DemoContent.Agent]) {
        for agent in ended {
            agents.removeAll { $0.id == agent.id }
            chats[agent.id] = nil
            for watcher in shells.removeValue(forKey: agent.id)?.watchers ?? [] { watcher.connection.close() }
            for connection in following.removeValue(forKey: agent.id) ?? [] { gone(connection) }
        }
        for root in Set(ended.map(\.project)) { changed(root) }
    }

    private func spawn(_ request: Frame, _ root: String, _ connection: Connection) {
        guard projects.contains(where: { $0.root == root }) else {
            return Self.refuse("PROJECT_NOT_FOUND", "That project isn't open here.", connection)
        }
        made += 1
        let type = request["agent"] as? String ?? "claude"
        let agent = DemoContent.Agent(
            id: "ag-demo-\(made)", name: request["name"] as? String ?? DemoContent.agentNames[type] ?? type, type: type, project: root,
            worktree: request["worktree"] as? String, state: .idle)
        agents.append(agent)
        if agent.isTerminal { shells[agent.id] = Shell(screen: DemoContent.screen(agent)) } else { chats[agent.id] = Chat(items: []) }
        var result: Frame = ["type": "spawn_result", "agent_id": agent.id, "status": "running"]
        result["worktree_id"] = agent.worktree
        connection.reply(result)
        changed(root)
        if let prompt = request["prompt"] as? String, !prompt.isEmpty, !agent.isTerminal { begin(agent.id, UUID().uuidString, prompt) }
    }

    private func createWorktree(_ request: Frame, _ root: String, _ connection: Connection) {
        made += 1
        let worktree = DemoContent.Worktree(id: "wt-demo-\(made)", project: root, branch: request["name"] as? String ?? "worktree-\(made)")
        worktrees.append(worktree)
        addFiles(worktree.path, project: (root as NSString).lastPathComponent)
        connection.reply(["type": "create_worktree_result", "worktree_id": worktree.id])
        changed(root)
    }

    private func set(_ agent: String, _ state: DemoContent.Agent.State) {
        guard let index = agents.firstIndex(where: { $0.id == agent }), agents[index].state != state else { return }
        agents[index].state = state
        changed(agents[index].project)
    }

    // MARK: Chats

    private func follow(_ request: Frame, _ agent: String, _ connection: Connection) {
        guard let chat = chats[agent], let known = agents.first(where: { $0.id == agent }) else { return gone(connection) }
        let subscribes = request["type"] as? String == "conversation_subscribe"
        if subscribes { following[agent] = (following[agent] ?? []).filter { !$0.isClosed } + [connection] }
        var snapshot: Frame = [
            "agent_id": agent, "revision": chat.revision, "items": chat.items, "requests": chat.requests,
            "queued": chat.waiting.map { ["id": $0.id, "text": $0.text, "state": "held"] },
            "thread": ["driver": known.type == "codex" ? "codex" : "claude", "native_session_id": "demo-" + agent],
            "capabilities": ["streaming": true, "interrupt": true, "approvals": true, "questions": true],
            "session": ["usage": ["context_used": 4000 + 6000 * chat.items.count, "context_window": 200_000]],
        ]
        snapshot["turn"] = chat.turn
        connection.reply(["type": subscribes ? "conversation_subscribed" : "conversation", "snapshot": snapshot])
    }

    /// Makes one change to a chat, and tells whoever follows it.
    private func apply(_ agent: String, _ event: Frame) {
        guard var chat = chats[agent] else { return }
        switch event["type"] as? String {
        case "turn_started": chat.turn = ["id": event["turn_id"] ?? "", "status": "running", "acknowledged": true, "started_at_ms": Self.now]
        case "turn_ended":
            chat.turn?["status"] = event["status"]
            chat.turn?["ended_at_ms"] = Self.now
            chat.requests = []
            for index in chat.items.indices where chat.items[index]["status"] as? String == "running" { chat.items[index]["status"] = "cancelled" }
        case "item":
            let item = event["item"] as? Frame ?? [:]
            if let index = chat.items.firstIndex(where: { $0["id"] as? String == item["id"] as? String }) {
                chat.items[index] = item
            } else {
                chat.items.append(item)
            }
        case "request": chat.requests.removeAll { $0["id"] as? String == (event["request"] as? Frame)?["id"] as? String }
        default: break
        }
        chat.revision += 1
        chats[agent] = chat
        for connection in following[agent] ?? [] {
            connection.reply(["type": "conversation_update", "agent_id": agent, "revision": chat.revision, "event": event])
        }
    }

    private func submit(_ request: Frame, _ agent: String, _ connection: Connection) {
        guard let chat = chats[agent] else { return gone(connection) }
        let text = request["text"] as? String ?? "", message = "msg-" + (request["request_id"] as? String ?? UUID().uuidString)
        if request["type"] as? String == "conversation_send" {
            connection.reply(["type": "conversation_sent", "agent_id": agent, "turn_id": "turn-" + message])
        } else {
            connection.reply(["type": "conversation_receipt", "agent_id": agent, "delivery": [
                "request_id": request["request_id"] ?? "", "message_id": message, "turn_id": "turn-" + message, "state": chat.isRunning ? "queued" : "accepted",
            ]])
        }
        // Asked again after a lost receipt, it is the same message.
        guard !chat.waiting.contains(where: { $0.id == message }), !chat.items.contains(where: { $0["id"] as? String == message }) else { return }
        if chat.isRunning {
            chats[agent]?.waiting.append((message, text))
            apply(agent, ["type": "queued", "message": ["id": message, "text": text, "state": "held"]])
        } else {
            begin(agent, message, text)
        }
    }

    private func begin(_ agent: String, _ message: String, _ text: String) {
        guard let known = agents.first(where: { $0.id == agent }) else { return }
        let turn = "turn-" + message
        apply(agent, ["type": "turn_started", "turn_id": turn, "started_at_ms": Self.now])
        apply(agent, ["type": "turn_acknowledged", "turn_id": turn])
        apply(agent, ["type": "item", "item": DemoContent.item(message, "user_message", turn: turn, ["text": text])])
        set(agent, .working)
        say(DemoContent.reply(agent: DemoContent.agentNames[known.type] ?? known.type, project: (known.project as NSString).lastPathComponent),
            agent, turn: turn)
    }

    /// Types a reply out, then ends the turn. One the person stopped says no more.
    private func say(_ text: String, _ agent: String, turn: String) {
        let words = text.split(separator: " ", omittingEmptySubsequences: false)
        Task { [weak self, pace] in
            try? await Task.sleep(for: pace * 10)
            for count in stride(from: 3, to: words.count, by: 3) {
                guard self?.show(words.prefix(count).joined(separator: " "), agent, turn: turn, done: false) == true else { return }
                try? await Task.sleep(for: pace)
            }
            _ = self?.show(text, agent, turn: turn, done: true)
        }
    }

    private func show(_ text: String, _ agent: String, turn: String, done: Bool) -> Bool {
        lock.withLock {
            guard let chat = chats[agent], chat.isRunning, chat.turn?["id"] as? String == turn else { return false }
            apply(agent, ["type": "item", "item": DemoContent.item(
                "reply-\(turn)", "assistant_message", turn: turn, status: done ? "completed" : "running", ["text": text])])
            if done { endTurn(agent, "completed") }
            return true
        }
    }

    private func endTurn(_ agent: String, _ outcome: String) {
        guard let chat = chats[agent], chat.isRunning else { return }
        apply(agent, ["type": "turn_ended", "turn_id": chat.turn?["id"] ?? "", "status": outcome, "ended_at_ms": Self.now])
        set(agent, .finished)
        guard let next = chat.waiting.first else { return }
        chats[agent]?.waiting.removeFirst()
        apply(agent, ["type": "unqueued", "id": next.id])
        begin(agent, next.id, next.text)
    }

    private func respond(_ request: Frame, _ agent: String, _ connection: Connection) {
        guard let chat = chats[agent], let asked = chat.requests.first(where: { $0["id"] as? String == request["request_id"] as? String }) else {
            return Self.refuse("INVALID_STATE", "That was already answered.", connection)
        }
        connection.reply(["type": "ok"])
        let decision = request["decision"] as? Frame ?? [:], turn = chat.turn?["id"] as? String ?? "t0"
        let answer = (decision["answers"] as? [String: [String]])?.values.first?.joined(separator: ", ")
        apply(agent, ["type": "request", "request": asked.merging(["status": "resolved"]) { $1 }])
        set(agent, .working)
        let next = DemoContent.answered(agent, allowed: decision["option_id"] as? String == "once", answer: answer)
        if let (command, output) = next.command {
            apply(agent, ["type": "item", "item": DemoContent.item(
                "ran-\(turn)", "command", turn: turn, ["command": command, "output": output, "exit_code": 0])])
        }
        say(next.reply, agent, turn: turn)
    }

    // MARK: Terminals

    private func attach(_ agent: String, _ connection: Connection) {
        guard shells[agent] != nil else { return gone(connection) }
        shells[agent]?.watchers.append((connection, false))
        connection.reply(["type": "attach_ready", "buffered_bytes": 0])
        // A screen that is only looked at never says its size.
        Task { [weak self] in
            try? await Task.sleep(for: .seconds(1))
            self?.lock.withLock { self?.showScreen(agent, connection) }
        }
    }

    private func resize(_ request: Frame, _ connection: Connection) {
        guard let agent = shells.first(where: { $0.value.watchers.contains { $0.connection === connection } })?.key,
              let cols = request["cols"] as? Int, let rows = request["rows"] as? Int, cols > 0, rows > 0
        else { return }
        shells[agent]?.size = (cols, rows)
        for watcher in shells[agent]?.watchers ?? [] where watcher.shown { watcher.connection.reply(["type": "pty_size", "cols": cols, "rows": rows]) }
        showScreen(agent, connection)
    }

    /// The size, then all there is, once.
    private func showScreen(_ agent: String, _ connection: Connection) {
        guard let shell = shells[agent], let index = shell.watchers.firstIndex(where: { $0.connection === connection }), !shell.watchers[index].shown
        else { return }
        shells[agent]?.watchers[index].shown = true
        connection.reply(["type": "pty_size", "cols": shell.size.cols, "rows": shell.size.rows])
        write(shell.screen, agent, to: connection)
    }

    private func write(_ text: String, _ agent: String, to connection: Connection) {
        connection.reply(["type": "output", "agent_id": agent, "data": Data(text.utf8).hexString])
    }

    private func type(_ request: Frame, _ agent: String, _ connection: Connection) {
        let submits = request["submit"] as? Bool == true
        guard var shell = shells[agent], let known = agents.first(where: { $0.id == agent }) else {
            if submits { gone(connection) }
            return
        }
        var typed = String(decoding: Data(hexString: request["data"] as? String ?? ""), as: UTF8.self)
        if submits { typed += "\r" }
        var output = ""
        // Arrows and other keys that send an escape sequence do nothing here.
        if !typed.hasPrefix("\u{1B}") {
            for scalar in typed.unicodeScalars {
                switch scalar {
                case "\r", "\n":
                    output += "\r\n" + DemoContent.output(shell.line.trimmingCharacters(in: .whitespaces)) + DemoContent.prompt(known)
                    shell.line = ""
                case "\u{7F}", "\u{08}":
                    if !shell.line.isEmpty { shell.line.removeLast(); output += "\u{08} \u{08}" }
                case "\u{03}":
                    shell.line = ""
                    output += "^C\r\n" + DemoContent.prompt(known)
                case _ where scalar.value >= 32:
                    shell.line.unicodeScalars.append(scalar)
                    output.unicodeScalars.append(scalar)
                default: break
                }
            }
        }
        shell.screen = String((shell.screen + output).suffix(20_000))
        shell.watchers.removeAll { $0.connection.isClosed }
        shells[agent] = shell
        for watcher in shell.watchers where watcher.shown && !output.isEmpty { write(output, agent, to: watcher.connection) }
        if submits { connection.reply(["type": "ok"]) }
    }

    // MARK: Files

    private func addFiles(_ root: String, project: String) {
        for (path, text) in DemoContent.files(project) { files[root + "/" + path] = Data(text.utf8) }
    }

    private func isFolder(_ path: String) -> Bool { files.keys.contains { $0.hasPrefix(path + "/") } }

    private func modifiedMs(_ path: String) -> Int64 { modified[path] ?? 1 }

    private func read(_ path: String, _ connection: Connection) {
        guard let data = files[path] else { return Self.refuse("not_found", "There is no file there.", connection) }
        connection.reply(["type": "fs_read_result", "path": path, "data_base64": data.base64EncodedString(), "size": data.count,
                          "modified_ms": modifiedMs(path), "truncated": false])
    }

    private func stat(_ path: String, _ connection: Connection) {
        let folder = isFolder(path)
        connection.reply(["type": "fs_stat_result", "path": path, "exists": folder || files[path] != nil, "is_dir": folder,
                          "size": files[path]?.count ?? 0, "modified_ms": modifiedMs(path), "supports_exclusive_create": true])
    }

    private func write(_ request: Frame, _ connection: Connection) {
        guard let path = request["path"] as? String, let data = (request["data_base64"] as? String).flatMap({ Data(base64Encoded: $0) }) else { return }
        // -1 asks for a new file, as with a real daemon.
        if let expected = (request["expected_modified_ms"] as? NSNumber)?.int64Value, expected != (files[path] == nil ? -1 : modifiedMs(path)) {
            return Self.refuse("conflict", "The file changed on that machine.", connection)
        }
        written += 1
        files[path] = data
        modified[path] = written
        connection.reply(["type": "fs_write_result", "path": path, "size": data.count, "modified_ms": written])
    }

    private func list(_ request: Frame, _ connection: Connection) {
        let root = request["path"] as? String ?? "", recursive = request["recursive"] as? Bool == true
        guard isFolder(root) else { return Self.refuse("not_found", "There is no folder there.", connection) }
        var entries: [String: Frame] = [:]
        for (path, data) in files where path.hasPrefix(root + "/") {
            let parts = path.dropFirst(root.count + 1).split(separator: "/").map(String.init)
            // PurePoint's own folder is hidden, as on a real machine.
            guard parts.first != ".pu" else { continue }
            for depth in 1...(recursive ? parts.count : 1) {
                let place = root + "/" + parts.prefix(depth).joined(separator: "/"), folder = depth < parts.count
                if folder == false, request["directories_only"] as? Bool == true { continue }
                entries[place] = ["name": parts[depth - 1], "path": place, "is_dir": folder, "is_symlink": false, "size": folder ? 0 : data.count,
                                  "modified_ms": folder ? 1 : modifiedMs(place), "ignored": false]
            }
        }
        connection.reply(["type": "fs_list_result", "path": root, "entries": entries.sorted { $0.key < $1.key }.map(\.value), "truncated": false])
    }
}
