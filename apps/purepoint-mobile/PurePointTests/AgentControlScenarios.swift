import Foundation
import Combine
#if !PHONE_CONTROL_CHECKS
    @testable import PurePoint
#endif

@MainActor enum AgentControlScenarios {
    /// What the model asked of the mesh.
    struct Call: Equatable, Sendable {
        enum Name: Equatable, Sendable { case grants, inventory, project, catalog, perform, open, input, claim, close, prompt, attach }
        let name: Name
        var stream = ""
        var text = ""
        var bytes = Data()
    }

    /// A mesh of machines in memory, answering when a scenario says so.
    @MainActor final class Mesh: AgentService {
        nonisolated let sessionMachine = "studio"
        var calls: [Call] = []
        var requests: [WorkspaceRequest] = []
        var granted = AgentControlScenarios.control
        var inventoryJSON = ""
        var projectJSON = ""
        var receipts: [String: WorkspaceOperation] = [:]
        var failAttach = false
        var holdInventory = false, holdProject = false, holdCatalog = false, holdPerform = false
        var opens: [CheckedContinuation<any AgentTerminalStream, Error>] = []
        var prompts: [CheckedContinuation<AgentPromptResult, Error>] = []
        var performs: [CheckedContinuation<WorkspaceOperation, Never>] = []
        var inventories: [CheckedContinuation<AgentInventory, Error>] = []
        var projects: [CheckedContinuation<WorkspaceInventory, Error>] = []
        var catalogs: [CheckedContinuation<WorkspaceCatalog, Error>] = []

        func count(_ name: Call.Name) -> Int { calls.filter { $0.name == name }.count }
        /// `json` as this mesh reports it, with this device's grants on each machine.
        func inventory(_ json: String) throws -> AgentInventory {
            let read = try JSONDecoder().decode(AgentInventory.self, from: Data(json.utf8))
            return AgentInventory(machines: read.machines.map { machine in
                var machine = machine
                machine.grants = granted
                return machine
            })
        }

        @MainActor func grants() async throws -> DeviceGrants { calls.append(Call(name: .grants)); return granted }
        nonisolated func inventory(skipping: Set<String>) -> AsyncThrowingStream<AgentMachine, Error> { .answers { try await self.inventory() } }
        @MainActor func inventory() async throws -> AgentInventory {
            calls.append(Call(name: .inventory))
            if holdInventory { return try await withCheckedThrowingContinuation { inventories.append($0) } }
            return try inventory(inventoryJSON)
        }
        @MainActor func catalog(machine: String, project: String, home: Bool) async throws -> WorkspaceCatalog {
            calls.append(Call(name: .catalog))
            if holdCatalog { return try await withCheckedThrowingContinuation { catalogs.append($0) } }
            return WorkspaceCatalog(agents: [], presets: [], terminalAvailable: true, complete: true)
        }
        @MainActor func layout(machine: String, project: String, agent: String) async throws -> AgentWorkspaceLayout { throw unsupported }
        @MainActor func layout(machine: String, project: String, workspace: String) async throws -> AgentWorkspaceLayout { throw unsupported }
        @MainActor func selectTab(
            machine: String, project: String, workspace: String, anchor: String, selection: AgentWorkspaceLayout.Selection
        ) async throws { throw unsupported }
        @MainActor func project(machine: String, project: String) async throws -> WorkspaceInventory {
            calls.append(Call(name: .project))
            if holdProject { return try await withCheckedThrowingContinuation { projects.append($0) } }
            return try JSONDecoder().decode(WorkspaceInventory.self, from: Data(projectJSON.utf8))
        }
        @MainActor func perform(_ request: WorkspaceRequest) async -> WorkspaceOperation {
            calls.append(Call(name: .perform)); requests.append(request)
            if holdPerform { return await withCheckedContinuation { performs.append($0) } }
            return receipts[request.id] ?? WorkspaceOperation(operationId: request.id, state: "succeeded", message: nil, detail: nil)
        }
        @MainActor func openTerminal(machine: String, agent: String) async throws -> any AgentTerminalStream {
            calls.append(Call(name: .open, text: agent))
            return try await withCheckedThrowingContinuation { opens.append($0) }
        }
        @MainActor func prompt(machine: String, agent: String, text: String) async throws -> AgentPromptResult {
            calls.append(Call(name: .prompt, text: text))
            return try await withCheckedThrowingContinuation { prompts.append($0) }
        }
        @MainActor func attach(machine: String, file: AgentAttachment) async throws -> String {
            calls.append(Call(name: .attach, text: file.name, bytes: file.data))
            if failAttach { throw AgentControlFailure(message: "The disk is full") }
            return "/home/u/.pu/attachments/\(count(.attach))/\(file.name)"
        }
        @MainActor func openBrowser(
            machine: String, project: String, tab: String
        ) async throws -> (tab: BrowserTabInfo, stream: any AgentBrowserStream) { throw unsupported }
        @MainActor func replaceBrowser(at place: BrowserPlace, gone: Set<String>, opening: Bool, saving: Bool) async throws -> String? { throw unsupported }
        nonisolated func client(for machine: String) -> DaemonClient {
            ScriptedDaemon { _, connection in connection.reply(["type": "error", "code": "PARSE_ERROR", "message": "Unsupported"]) }
                .client(machine)
        }
        nonisolated private var unsupported: AgentControlFailure { AgentControlFailure(message: "Unsupported fixture request") }
    }

    /// One open terminal of `Mesh`.
    final class Terminal: AgentTerminalStream {
        let id: String
        private let mesh: Mesh
        private let events: AsyncStream<AgentTerminalEvent>
        private let feed: AsyncStream<AgentTerminalEvent>.Continuation
        init(id: String, mesh: Mesh) {
            (self.id, self.mesh) = (id, mesh)
            (events, feed) = AsyncStream.makeStream()
        }
        func send(_ event: AgentTerminalEvent) { feed.yield(event) }
        func next() async -> AgentTerminalEvent? {
            for await event in events { return event }
            return nil
        }
        func input(_ bytes: Data) async throws { await record(Call(name: .input, stream: id, bytes: bytes)) }
        func claim(cols: Int, rows: Int) async throws { await record(Call(name: .claim, stream: id, text: "\(cols)x\(rows)")) }
        func close() {
            feed.finish()
            Task { await record(Call(name: .close, stream: id)) }
        }
        @MainActor private func record(_ call: Call) { mesh.calls.append(call) }
    }

    nonisolated static let control = DeviceGrants(
        terminals: .control, machineTerminals: .control, workspaceManagement: true, machineHome: true, push: false)
    nonisolated static let view = DeviceGrants(
        terminals: .view, machineTerminals: .view, workspaceManagement: false, machineHome: true, push: false)
    nonisolated static let unmanaged = DeviceGrants(
        terminals: .control, machineTerminals: .control, workspaceManagement: false, machineHome: true, push: false)
    /// The machine changes what this device may do.
    static func grant(_ granted: DeviceGrants, _ model: AgentControlModel, _ mesh: Mesh) {
        mesh.granted = granted
        model.grantsChanged(granted)
    }
    /// The machines were read since the last connection.
    static func settle(_ model: AgentControlModel) async throws {
        try await wait { model.machines.contains(where: \.online) && !model.loading }
    }

    struct CheckFailure: LocalizedError { let errorDescription: String? }
    static func check(_ condition: @autoclosure () -> Bool, _ message: String) throws {
        if !condition() { throw CheckFailure(errorDescription: message) }
    }
    static func wait(_ predicate: () -> Bool) async throws {
        for _ in 0..<1000 { if predicate() { return }; await Task.yield() }
        throw CheckFailure(errorDescription: "Async fixture did not settle")
    }
    static func richChatQueueUsesDaemonProjectionDuringDispatch() throws {
        func snapshot(_ json: String) throws -> ConversationSnapshot {
            try JSONDecoder().decode(ConversationSnapshot.self, from: Data(json.utf8))
        }
        let agent = ControlledAgent(
            id: "a", name: "A", agentType: "codex", state: "running", projectRoot: "/repo", worktreeId: nil, screenAware: false,
            phase: nil, idleSeconds: nil, startedAt: nil, mode: "chat", cwd: "/repo")
        let chat = PhoneConversation(
            scope: AgentScope(host: "h", machine: "studio", agent: "a"), agent: agent, access: .act,
            client: Mesh().client(for: "studio"))
        chat.receive(try snapshot(
            #"""
            {"agent_id":"a","revision":1,"thread":{"driver":"codex"},"capabilities":{},"items":[],"requests":[],"queued_total":0,
             "deliveries":{"first":{"request_id":"first","message_id":"m1","turn_id":"t1","state":"queued"}}}
            """#))
        try check(
            chat.snapshot?.deliveries["first"]?.state == "queued" && chat.snapshot?.queueCount == 0,
            "A saved first submission must not appear in the queue")
        chat.receive([try JSONDecoder().decode(ConversationEvent.self, from: Data(
            #"{"type":"delivery","delivery":{"request_id":"first","message_id":"m1","turn_id":"t1","state":"starting"}}"#.utf8))],
            revision: 2)
        try check(chat.snapshot?.queueCount == 0 && chat.snapshot?.revision == 2, "A dispatch receipt must leave the queue empty")
        chat.receive(try snapshot(
            #"""
            {"agent_id":"a","revision":3,"thread":{"driver":"codex"},"capabilities":{},"items":[],"requests":[],
             "queued":[{"id":"m2","text":"Wait my turn","state":"held"}],"queued_total":1}
            """#))
        try check(
            chat.snapshot?.isRunning == false && chat.snapshot?.queueCount == 1 && chat.snapshot?.queued.map(\.id) == ["m2"],
            "A genuine queue must show its daemon ID between turns")
    }

    static func setup(interval: UInt64 = 5_000_000_000) async throws -> (AgentControlModel, Mesh, UserDefaults, String) {
        let suite = "phone-agent-checks-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        let model = AgentControlModel(defaults: defaults, inventoryRefreshNanoseconds: interval), mesh = Mesh()
        mesh.inventoryJSON =
            #"{"machines":[{"id":"studio","name":"Mac","online":true,"protocolVersion":10,"screenMayBeInexact":false,"error":null,"complete":true,"agents":[{"id":"a","name":"Agent","agentType":"claude","state":"waiting","projectRoot":"/repo","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":3,"startedAt":""}]}]}"#
        model.transport(host: "host-a", connected: true, service: mesh)
        try await settle(model)
        return (model, mesh, defaults, suite)
    }
    static func open(_ model: AgentControlModel, _ mesh: Mesh) async throws {
        model.open(machine: model.machines[0], agent: model.machines[0].agents[0], context: model.contextToken)
        try await wait { !mesh.opens.isEmpty }
    }
    static func finishOpen(_ mesh: Mesh, id: String = "s") throws {
        mesh.opens.removeFirst().resume(returning: Terminal(id: id, mesh: mesh))
    }

    static func replacingAChatKeepsTheDestinationOpen() async throws {
        let (model, _, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let machine = model.machines[0]
        let first = try JSONDecoder().decode(ControlledAgent.self, from: Data(
            #"{"id":"a","name":"First","agentType":"codex","state":"running","screenAware":false,"mode":"chat"}"#.utf8))
        let second = try JSONDecoder().decode(ControlledAgent.self, from: Data(
            #"{"id":"b","name":"Saved selection","agentType":"codex","state":"running","screenAware":false,"mode":"chat"}"#.utf8))
        model.open(machine: machine, agent: first, context: model.contextToken)
        let oldScreen = model.screenToken
        var opened: [String?] = []
        let updates = model.$selected.dropFirst().sink { opened.append($0?.agent) }
        model.open(machine: machine, agent: second, context: model.contextToken)
        model.closeScreen(screen: oldScreen)
        try check(opened == ["b"], "Restoring the saved chat must switch directly without closing the destination")
        try check(model.conversation?.scope.agent == "b", "An old screen callback must leave the restored chat open")
        updates.cancel()
    }

    static func allPromptOutcomesAndNoResend() async throws {
        for outcome in ["confirmed", "sent", "blocked", "failed"] {
            let (model, mesh, defaults, suite) = try await setup()
            try await open(model, mesh); try finishOpen(mesh)
            try await wait { model.streamId != nil }
            model.editDraft("Keep me", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
            try await wait { !mesh.prompts.isEmpty }
            mesh.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: AgentPromptOutcome(rawValue: outcome)!, reason: nil))
            try await wait { model.composer.pending == nil }
            try check(model.composer.outcome?.rawValue == outcome, "Every mesh outcome must reach the composer")
            try check(
                model.draft == (["confirmed", "sent"].contains(outcome) ? "" : "Keep me"),
                "Only successful delivery clears the unchanged draft")
            model.transport(host: "host-a", connected: false)
            model.transport(host: "host-a", connected: true, service: mesh)
            try await settle(model)
            try check(
                mesh.count(.prompt) == 1, "Reconnect must never resend a prompt")
            model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite)
        }
    }

    static func closeUsesOriginatingTransportAndNeverLeavesPendingDraft() async throws {
        let (model, first, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, first); try finishOpen(first)
        try await wait { model.streamId != nil }
        model.editDraft("Keep while leaving", screen: model.screenToken)
        model.sendPrompt(screen: model.screenToken)
        try await wait { !first.prompts.isEmpty }
        model.closeScreen()
        first.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: .confirmed, reason: nil))
        try await open(model, first); try finishOpen(first, id: "again")
        try await wait { model.streamId == "again" }
        try check(
            model.composer.pending == nil && model.draft == "Keep while leaving",
            "Returning to a screen must not inherit a forever-pending submission or lose its uncertain text")
        let second = Mesh(); second.inventoryJSON = first.inventoryJSON
        model.transport(host: "host-b", connected: true, service: second)
        try await wait { first.count(.close) == 2 }
        try check(
            !(second.count(.close) > 0),
            "Old stream must never close a same-named stream on another host")
    }

    static func reconnectReopensDroppedAgentOnlyOnSameHost() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        let scope = model.selected
        model.hideShortcut(scope!); let recency = model.navigation.recency(scope!, startedAt: nil)
        model.transport(host: "host-a", connected: false)
        try check(model.selected == nil, "A transport drop closes the screen")
        model.transport(host: "host-a", connected: true, service: mesh)
        try await wait { !mesh.opens.isEmpty }
        try check(model.selected == scope, "Reconnecting to the same host reopens the dropped agent")
        try check(
            model.navigation.isHidden(scope!) && model.navigation.recency(scope!, startedAt: nil) == recency,
            "An automatic reopen never counts as a navigation interaction")
        try finishOpen(mesh, id: "resumed")
        try await wait { model.streamId == "resumed" }

        model.closeScreen()
        model.transport(host: "host-a", connected: false)
        model.transport(host: "host-a", connected: true, service: mesh)
        try await wait { mesh.count(.inventory) == 3 && !model.loading }
        try check(model.selected == nil && mesh.opens.isEmpty, "A deliberate close is never undone by reconnect")

        try await open(model, mesh); try finishOpen(mesh, id: "again")
        try await wait { model.streamId == "again" }
        model.transport(host: "host-a", connected: false)
        model.transport(host: "host-b", connected: true, service: mesh)
        try await wait { mesh.count(.inventory) == 4 && !model.loading }
        try check(model.selected == nil && mesh.opens.isEmpty, "Another host never reopens the dropped agent")
    }

    static func relaunchedSelectionUsesExactNestedDestination() async throws {
        let suite = "phone-worktree-selection-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let mesh = Mesh()
        func machine(_ id: String, _ project: String, agentWorktree: String = "wt-child") -> String {
            #"""
            {"id":"\#(id)","name":"\#(id)","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete",
             "projects":[{"id":"\#(project)","name":"Repo","available":true}],
             "worktrees":[
              {"projectId":"\#(project)","id":"wt-parent","name":"Parent","path":"/parent","branch":"pu/parent","status":"active","agentIds":[]},
              {"projectId":"\#(project)","id":"wt-child","name":"Child","path":"/child","branch":"pu/child","status":"active","agentIds":["a"],"parentWorktreeId":"wt-parent"}],
             "agents":[{"id":"a","name":"Agent","agentType":"claude","state":"running","projectRoot":"\#(project)","worktreeId":"\#(agentWorktree)","screenAware":false}]}
            """#
        }
        func snapshot(_ target: String) -> String {
            "{\"machines\":[\(machine("duplicate", "/other")),\(target)]}"
        }
        let exact = snapshot(machine("studio", "/repo"))
        mesh.inventoryJSON = exact
        let initial = AgentControlModel(defaults: defaults)
        initial.transport(host: "host-a", connected: true, service: mesh)
        try await wait { initial.machines.count == 2 }
        let original = initial.machines.first { $0.id == "studio" }!
        initial.open(machine: original, agent: original.agents[0], context: initial.contextToken)
        try await wait { mesh.opens.count == 1 }
        try finishOpen(mesh)
        try await wait { initial.streamId != nil }
        initial.transport(host: "host-a", connected: false)

        let restarted = AgentControlModel(defaults: defaults)
        restarted.transport(host: "host-b", connected: true, service: mesh)
        try await wait { restarted.machines.count == 2 }
        try check(restarted.selected == nil && mesh.opens.isEmpty, "A different host with matching IDs must not restore")
        mesh.inventoryJSON = snapshot(machine("studio", "/different"))
        restarted.transport(host: "host-a", connected: true, service: mesh)
        try await wait { !restarted.loading && restarted.machines.contains { $0.agents.first?.projectRoot == "/different" } }
        try check(restarted.selected == nil && mesh.opens.isEmpty, "A reassigned project must not restore")
        mesh.inventoryJSON = snapshot(machine("studio", "/repo", agentWorktree: "wt-parent"))
        _ = await restarted.refresh()
        try check(restarted.selected == nil && mesh.opens.isEmpty, "A reused agent ID under a different worktree must not restore")
        mesh.inventoryJSON = exact
        _ = await restarted.refresh()
        try await wait { mesh.opens.count == 1 }
        try check(restarted.selected == AgentScope(host: "host-a", machine: "studio", agent: "a"), "The exact project and worktree must restore")
        try check(restarted.agent?.worktreeId == "wt-child", "Restoration must select the nested worktree agent")
        try finishOpen(mesh)
        try await wait { restarted.streamId != nil }
        restarted.transport(host: "host-a", connected: false)

        let navigated = AgentControlModel(defaults: defaults)
        mesh.holdInventory = true
        navigated.transport(host: "host-a", connected: true, service: mesh)
        try await wait { mesh.inventories.count == 1 }
        navigated.cancelPendingAgentRestore()
        mesh.holdInventory = false
        mesh.inventories.removeFirst().resume(returning: try mesh.inventory(exact))
        try await wait { navigated.machines.contains { $0.id == "studio" && $0.online } }
        try check(navigated.selected == nil && mesh.opens.isEmpty, "Explicit navigation must cancel a pending restoration")
        navigated.transport(host: "", connected: false)
    }

    static func reconnectSkipsDroppedAgentMissingFromInventory() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        model.transport(host: "host-a", connected: false)
        mesh.inventoryJSON = mesh.inventoryJSON.replacingOccurrences(of: #""id":"a""#, with: #""id":"b""#)
        model.transport(host: "host-a", connected: true, service: mesh)
        try await wait { model.machines.first?.agents.first?.id == "b" }
        try check(model.selected == nil && mesh.opens.isEmpty, "A vanished agent is never reopened")
    }

    static func failedOriginalAndNewerDraftSurviveNavigationHostChangeAndRelaunch() async throws {
        for outcome in ["failed", "blocked", "uncertain"] {
            let (model, mesh, defaults, suite) = try await setup()
            defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
            try await open(model, mesh); try finishOpen(mesh)
            try await wait { model.streamId != nil }
            model.editDraft("Original submission", screen: model.screenToken)
            model.sendPrompt(screen: model.screenToken)
            try await wait { !mesh.prompts.isEmpty }
            model.editDraft("Newer draft", screen: model.screenToken)
            if outcome == "uncertain" { model.closeScreen() }
            mesh.prompts.removeFirst().resume(
                returning: AgentPromptResult(
                    outcome: AgentPromptOutcome(rawValue: outcome == "uncertain" ? "confirmed" : outcome)!, reason: "Fixture result"))
            if outcome != "uncertain" { try await wait { model.composer.pending == nil }; model.closeScreen() }
            try await open(model, mesh); try finishOpen(mesh, id: "reopened")
            try await wait { model.streamId == "reopened" }
            try check(
                model.draft == "Newer draft" && model.recoveries.contains { $0.text == "Original submission" },
                "Original failed/blocked/uncertain text and newer draft must survive screen exit")
            model.transport(host: "host-b", connected: true, service: mesh)
            try await settle(model)
            try await open(model, mesh); try finishOpen(mesh, id: "b")
            try await wait { model.streamId == "b" }
            try check(model.recoveries.isEmpty, "Recovery must never leak to another host")
            model.editDraft("B draft", screen: model.screenToken)
            model.transport(host: "host-a", connected: true, service: mesh)
            try await settle(model)
            try await open(model, mesh); try finishOpen(mesh, id: "a")
            try await wait { model.streamId == "a" }
            try check(
                model.draft == "Newer draft" && model.recoveries.contains { $0.text == "Original submission" },
                "Returning to origin must retain both texts")
            model.closeScreen()
            let relaunched = AgentControlModel(defaults: defaults)
            relaunched.transport(host: "host-a", connected: true, service: mesh)
            try await settle(relaunched)
            try await open(relaunched, mesh); try finishOpen(mesh, id: "relaunch")
            try await wait { relaunched.streamId == "relaunch" }
            try check(
                relaunched.draft == "Newer draft"
                    && relaunched.recoveries.contains { $0.text == "Original submission" },
                "Relaunch must hydrate both draft and recovery")
            let saved = relaunched.recoveries.first!
            relaunched.restoreRecovery(saved.id, screen: relaunched.screenToken)
            try check(
                relaunched.draft == "Newer draft\n\nOriginal submission",
                "Explicit recovery must append without overwriting newer typing")
            relaunched.dismissRecovery(saved.id, screen: relaunched.screenToken)
            try check(relaunched.recoveries.isEmpty, "Explicit dismiss must remove only the saved receipt")
            try check(
                mesh.count(.prompt) == 1,
                "Recovery actions and relaunch never resend")
            relaunched.transport(host: "", connected: false)
        }
    }

    static func terminalEventsKeepOrderAndReset() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh)
        let terminal = Terminal(id: "s", mesh: mesh)
        terminal.send(.output(Data("first screen".utf8)))
        terminal.send(.size(cols: 132, rows: 40))
        mesh.opens.removeFirst().resume(returning: terminal)
        try await wait { model.cols == 132 }
        try check(model.drainTerminal().compactMap(\.text) == ["first screen"], "The screen that comes with the open must show")
        try check(model.rows == 40, "The PTY's size must arrive")
        terminal.send(.output(Data("before resize".utf8)))
        terminal.send(.size(cols: 80, rows: 24))
        terminal.send(.output(Data("after resize".utf8)))
        try await wait { model.cols == 80 }
        for _ in 0..<20 { await Task.yield() }
        let ordered = model.drainTerminal()
        try check(ordered.count == 3, "Size events must be queued between output chunks")
        if case .size(80, 24) = ordered[1] {
        } else {
            throw CheckFailure(errorDescription: "Output and actual PTY resize order was lost")
        }

        model.receive(.output(Data("stale bytes".utf8)), from: "s")
        let epoch = model.terminalEpoch
        model.receive(.reset, from: "s")
        model.receive(.output(Data("snapshot".utf8)), from: "s")
        try check(
            model.terminalEpoch != epoch && model.drainTerminal().compactMap(\.text) == ["snapshot"],
            "Reset must discard old pending bytes and screen/history")
        model.receive(.output(Data("foreign".utf8)), from: "other")
        try check(model.drainTerminal().isEmpty, "Foreign stream must not reach viewer")
    }

    static func hostSwitchFencesLateOpenAndDraftCallbacks() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh)
        let oldScreen = model.screenToken
        model.editDraft("Host A draft", screen: oldScreen)
        model.receive(.output(Data("old host".utf8)), from: "s")
        model.transport(host: "host-b", connected: true, service: mesh)
        try finishOpen(mesh)
        try await wait { (mesh.count(.close) > 0) }
        try check(
            model.selected == nil && model.streamId == nil && model.drainTerminal().isEmpty,
            "Late open must not reopen old host surface")
        try await settle(model)
        try await open(model, mesh); try finishOpen(mesh, id: "new")
        try await wait { model.streamId == "new" }
        model.editDraft("New host", screen: model.screenToken)
        model.editDraft("Stale edit", screen: oldScreen)
        try check(model.draft == "New host", "Old text binding must never overwrite another agent's draft")
        model.sendScroll(Array("\u{1b}[<64;1;1M".utf8)[...], screen: oldScreen)
        try check(!(mesh.count(.input) > 0), "Old scroll action must never target new agent")
        model.sendKey(.interrupt, screen: oldScreen)
        try check(!(mesh.count(.input) > 0), "Old key action must never target new agent")
    }

    static func editKeysAreRawAndFencedToTheirScreen() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        let screen = model.screenToken
        model.sendEditKey(.backspace, screen: screen); model.sendEditKey(.clearLine, screen: screen)
        try await wait { mesh.count(.input) == 2 }
        let raw = mesh.calls.filter { $0.name == .input }
        try check(raw.map(\.bytes) == [Data([0x7f]), Data([0x15])], "Edit keys must send literal DEL and Ctrl-U, in order")
        try check(raw.allSatisfy { $0.stream == "s" }, "Edit keys must target the open stream")
        model.closeScreen()
        model.sendEditKey(.backspace, screen: screen)
        try await Task.sleep(nanoseconds: 50_000_000)
        try check(
            mesh.count(.input) == 2, "A closed screen must never forward edits")
    }

    static func relaunchKeepsResendConfirmation() async throws {
        // "killed" models the app ending while the send is still awaiting its receipt.
        for outcome in ["failed", "blocked", "killed"] {
            let (model, mesh, defaults, suite) = try await setup()
            defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
            try await open(model, mesh); try finishOpen(mesh)
            try await wait { model.streamId != nil }
            model.editDraft("Once", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
            try await wait { !mesh.prompts.isEmpty }
            if outcome != "killed" {
                mesh.prompts.removeFirst().resume(
                    returning: AgentPromptResult(outcome: AgentPromptOutcome(rawValue: outcome)!, reason: "Fixture result"))
                try await wait { model.composer.pending == nil }
                try check(
                    model.resendNeedsConfirmation == (outcome == "failed"),
                    "Only a send that may have arrived asks before resending (\(outcome))")
                model.closeScreen()
            }
            let relaunched = AgentControlModel(defaults: defaults)
            relaunched.transport(host: "host-a", connected: true, service: mesh)
            try await settle(relaunched)
            try await open(relaunched, mesh); try finishOpen(mesh, id: "relaunch")
            try await wait { relaunched.streamId == "relaunch" }
            try check(relaunched.draft == "Once", "Relaunch must restore the unsent draft (\(outcome))")
            try check(
                relaunched.resendNeedsConfirmation == (outcome != "blocked"),
                "Relaunch must keep resend confirmation for a send that may have arrived (\(outcome))")
            relaunched.editDraft("Fresh", screen: relaunched.screenToken)
            try check(!relaunched.resendNeedsConfirmation, "A fresh draft stays unmarked after relaunch")
            try check(
                mesh.count(.prompt) == 1, "Relaunch never resends (\(outcome))")
            relaunched.transport(host: "", connected: false)
            if outcome == "killed" {
                mesh.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: .failed, reason: nil))
                try await wait { model.composer.pending == nil }
            }
        }
    }

    static func downgradeAndLateReceipt() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        let token = model.screenToken
        model.editDraft("Keep original", screen: token); model.sendPrompt(screen: token)
        try await wait { !mesh.prompts.isEmpty }
        model.rawTyping = true
        grant(view, model, mesh)
        try check(
            !model.controlEnabled && !model.canSend && !model.rawTyping,
            "Downgrade must disable every input immediately")
        model.sendScroll(Array("\u{1b}[<64;1;1M".utf8)[...], screen: token)
        try check(!(mesh.count(.input) > 0), "View permission must reject scroll input")
        mesh.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: .confirmed, reason: nil))
        try await wait { model.composer.pending == nil }
        try check(
            model.draft == "Keep original" && model.composer.outcome == .failed,
            "Late receipt after downgrade must preserve uncertain draft")
        grant(.denied, model, mesh)
        try check(
            model.selected == nil && model.machines.allSatisfy(\.agents.isEmpty) && model.streamId == nil,
            "Off must close and clear terminal surfaces")
    }

    static func hostSwitchFencesLatePromptReceipt() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        model.editDraft("Origin", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
        try await wait { !mesh.prompts.isEmpty }
        model.transport(host: "host-b", connected: true, service: mesh)
        try await settle(model)
        try await open(model, mesh); try finishOpen(mesh, id: "b")
        try await wait { model.streamId == "b" }
        model.editDraft("New host draft", screen: model.screenToken)
        mesh.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: .confirmed, reason: nil))
        for _ in 0..<20 { await Task.yield() }
        try check(
            model.draft == "New host draft" && model.composer.outcome == nil,
            "Originating receipt must not modify current host")
        model.transport(host: "host-a", connected: true, service: mesh)
        try await settle(model)
        try await open(model, mesh); try finishOpen(mesh, id: "a2")
        try await wait { model.streamId == "a2" }
        try check(
            model.draft == "Origin" && model.composer.outcome == .failed,
            "Uncertain original draft must remain recoverable on return")
    }
}

extension AgentControlScenarios {
    static func heldInventoryCoalescesAndMaximumPromptKeepsNewDraft() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        let wheel = "\u{1b}[<64;1;1M"
        model.sendScroll(Array(wheel.utf8)[...], screen: model.screenToken)
        try await wait { (mesh.count(.input) > 0) }
        try check(mesh.calls.last { $0.name == .input }?.bytes == Data(wheel.utf8),
                  "Control scroll must forward the wheel sequence without enabling raw typing")
        let legacyWheel: [UInt8] = [0x1b, 0x5b, 0x4d, 0x60, 0xa0, 0x80]
        model.sendScroll(legacyWheel[...], screen: model.screenToken)
        try await wait { mesh.count(.input) == 2 }
        try check(mesh.calls.last { $0.name == .input }?.bytes == Data(legacyWheel),
                  "Legacy mouse bytes above ASCII must reach the machine unchanged")
        mesh.holdInventory = true
        let held = Task { await model.refresh() }
        try await wait { mesh.inventories.count == 1 }
        for _ in 0..<40 { model.sendKey(.up, screen: model.screenToken) }
        for _ in 0..<20 { await model.refresh() }
        try await Task.sleep(nanoseconds: 350_000_000)
        try check(mesh.inventories.count == 1, "A held inventory must coalesce key and explicit refresh bursts")
        mesh.holdInventory = false
        mesh.inventories.removeFirst().resume(returning: try mesh.inventory(mesh.inventoryJSON)); _ = await held.value
        let original = String(repeating: "a", count: 65536)
        model.editDraft(original, screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
        try await wait { mesh.prompts.count == 1 }
        try check(mesh.calls.last { $0.name == .prompt }?.text == original, "Maximum prompt must be delivered intact")
        model.editDraft("Newer draft", screen: model.screenToken)
        mesh.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: .failed, reason: "Delivery uncertain"))
        try await wait { model.composer.pending == nil }
        try check(model.draft == "Newer draft" && model.recoveries.contains(where: { $0.text == original }), "Uncertain maximum submission and newer draft must both survive")
    }
}

extension AgentControlScenarios {
    static func workspaceFencesAndOfflinePins() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let scope = model.shortcuts[0].scope
        model.togglePin(scope)
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":false,"screenMayBeInexact":false,"complete":false,"error":"Offline","agents":[]}]}"#
        await model.refresh()
        try check(model.pinnedShortcuts.count == 1 && !model.pinnedShortcuts[0].machine.online, "Offline inventory must retain unavailable pinned context")
        grant(.denied, model, mesh)
        try check(model.pinnedShortcuts.isEmpty, "Off must clear restricted cached shortcuts")
        grant(control, model, mesh)
        try await wait { !model.loading }
        for _ in 0..<30 { await Task.yield() }
        mesh.holdInventory = true
        let rename = WorkspaceRequest(id: "operation-one", machine: "studio", project: "/repo", action: .rename(agent: "a", name: "New"))
        let operation = Task { try await model.workspaceRequest(rename) }
        try await wait { mesh.inventories.count == 1 }
        grant(view, model, mesh)
        mesh.holdInventory = false; mesh.inventories.removeFirst().resume(returning: try mesh.inventory(mesh.inventoryJSON))
        let renamed = try await operation.value
        try check(renamed.state == "succeeded" && !model.canManage("studio"), "What the machine did is told truly, and nothing more may be asked")
        do { _ = try await model.workspaceRequest(rename); throw CheckFailure(errorDescription: "A view grant must refuse changes") }
        catch is AgentControlFailure {}
        try check(mesh.requests == [rename], "A refused change never reaches the machine")
        mesh.holdCatalog = true
        let catalog = Task { try await model.catalog(machine: "studio", project: "/repo", home: false) }
        try await wait { mesh.catalogs.count == 1 }
        grant(.denied, model, mesh)
        mesh.catalogs.removeFirst().resume(
            returning: WorkspaceCatalog(agents: [], presets: [], terminalAvailable: true, complete: true))
        do { _ = try await catalog.value; throw CheckFailure(errorDescription: "A late read must be fenced by the grant it was made under") }
        catch is AgentControlFailure {}
    }
}

extension AgentControlScenarios {
    static func visibleInventoryFreshnessIsSingleFlightAndPauses() async throws {
        // Use a real polling delay longer than the old 80 ms assertion window.
        let (model, mesh, defaults, suite) = try await setup(interval: 200_000_000)
        defer { model.setInventoryVisible(false); model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        mesh.holdInventory = true
        model.setInventoryVisible(true)
        try await wait { mesh.inventories.count == 1 }
        for _ in 0..<20 { await model.refresh() }
        try await Task.sleep(nanoseconds: 450_000_000)
        try check(mesh.inventories.count == 1, "Slow visible inventory must have only one request in flight")
        mesh.holdInventory = false
        let count = mesh.count(.inventory)
        mesh.inventories.removeFirst().resume(returning: try mesh.inventory(mesh.inventoryJSON))
        // Wait for the observable refresh, allowing CI scheduling delays without
        // weakening the requirement that visible inventory eventually refreshes.
        let deadline = ContinuousClock.now.advanced(by: .seconds(2))
        while mesh.count(.inventory) <= count && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        try check(mesh.count(.inventory) > count, "Visible inventory must refresh periodically")
        model.setInventoryVisible(false)
        let stopped = mesh.count(.inventory)
        try await Task.sleep(nanoseconds: 450_000_000)
        try check(mesh.count(.inventory) == stopped, "Pi-only surfaces must pause inventory reads")
        model.setInventoryVisible(true); model.setInventoryForeground(false)
        let background = mesh.count(.inventory)
        try await Task.sleep(nanoseconds: 450_000_000)
        try check(mesh.count(.inventory) == background, "Background must pause visible inventory")
    }
}

extension AgentControlScenarios {
    static func thrownPromptReceiptIsUncertainAndKeepsBothDrafts() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        model.editDraft("Submitted original", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
        try await wait { mesh.prompts.count == 1 }
        model.editDraft("Newer draft", screen: model.screenToken)
        mesh.prompts.removeFirst().resume(throwing: AgentControlFailure(message: "No prompt acknowledgement from your Mac"))
        try await wait { model.composer.pending == nil }
        try check(model.composer.deliveryUncertain && model.draft == "Newer draft", "No acknowledgement must show uncertainty without replacing newer typing")
        try check(model.recoveries.contains(where: { $0.text == "Submitted original" && $0.status == "Delivery uncertain" }), "Original must retain explicit uncertain recovery label")
        model.closeScreen()
        let relaunched = AgentControlModel(defaults: defaults)
        relaunched.transport(host: "host-a", connected: true, service: mesh)
        try await settle(relaunched); try await open(relaunched, mesh); try finishOpen(mesh)
        try await wait { relaunched.streamId != nil }
        try check(relaunched.draft == "Newer draft" && relaunched.recoveries.contains(where: { $0.status == "Delivery uncertain" }), "Both drafts and uncertain label must survive relaunch")
        try check(mesh.count(.prompt) == 1, "Timeout must never replay")
        relaunched.transport(host: "", connected: false)
    }
}

extension AgentControlScenarios {
    static func authoritativeReviewRequiresSuccessfulFreshInventory() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let missing = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(!missing, "Legacy or incomplete metadata must not count as authoritative review")
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete","agents":[],"projects":[{"id":"/repo","name":"Repo","available":true}],"worktrees":[]}]}"#
        let success = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(success, "Current complete target inventory permits deliberate separate operation")
        try check(mesh.count(.project) == 0, "Complete fleet refresh must remain sufficient")
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","agents":[],"projects":[{"id":"/repo","name":"Repo","available":true},{"id":"/missing","name":"Missing","available":false}],"worktrees":[]}]}"#
        mesh.projectJSON = #"{"machine":"studio","project":{"id":"/repo","name":"Repo","available":true},"agents":[{"id":"ag-found","name":"Found","agentType":"claude","state":"running","projectRoot":"/repo","worktreeId":"wt-found","screenAware":true}],"worktrees":[{"projectId":"/repo","id":"wt-found","name":"Found","path":"/repo/.pu/worktrees/wt-found","branch":"pu/found","status":"active","agentIds":["ag-found"]}]}"#
        let partial = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(partial, "Complete scoped inventory must permit review on a partial machine")
        try check(model.machines[0].agents.map(\.id) == ["ag-found"] && model.machines[0].worktrees?.map(\.id) == ["wt-found"], "Review must show the fresh scoped agents and worktrees")
        try check(model.machines[0].registeredProjects?.count == 2 && !model.machines[0].complete, "Scoped review must retain other projects and partial fleet status")
        let unavailable = await model.refreshWorkspaceForReview(machine: "studio", project: "/missing")
        try check(!unavailable, "An unavailable project cannot count as reviewed")
        mesh.holdProject = true
        let scoped = Task { await model.refreshWorkspaceForReview(machine: "studio", project: "/repo") }
        try await wait { mesh.projects.count == 1 }
        grant(unmanaged, model, mesh)
        mesh.projects.removeFirst().resume(returning: try JSONDecoder().decode(WorkspaceInventory.self, from: Data(mesh.projectJSON.utf8)))
        let revoked = await scoped.value
        try check(!revoked && model.machines[0].agents.isEmpty, "Grant changes must fence a late scoped review result")
        grant(control, model, mesh)
        try await wait { !model.loading }
        mesh.holdProject = false
        mesh.projectJSON = ""
        let failedScope = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(!failedScope, "A failed scoped read cannot count as reviewed")
        try check(mesh.requests.isEmpty, "Review does not replay the launch")
        mesh.holdInventory = true
        let held = Task { await model.refresh() }
        try await wait { mesh.inventories.count == 1 }
        let skipped = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(!skipped, "A skipped inflight refresh must never count as review")
        mesh.inventories.removeFirst().resume(throwing: AgentControlFailure(message: "Offline")); _ = await held.value
        mesh.holdInventory = false
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":false,"screenMayBeInexact":false,"complete":false,"metadataStatus":"offline","agents":[],"projects":[],"worktrees":[]}]}"#
        let offline = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(!offline, "Offline cached metadata must never count as review")
        grant(.denied, model, mesh)
        let off = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(!off, "Permission off must never count as review")
        grant(control, model, mesh)
        try await wait { !model.loading }
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete","agents":[],"projects":[],"worktrees":[]}]}"#
        let launched = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo")
        try check(!launched, "A launch's project being gone is not a review of the launch")
        let removed = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo", removed: true)
        try check(removed, "A complete list without the project settles its removal")
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","agents":[],"projects":[],"worktrees":[]}]}"#
        let unsure = await model.refreshWorkspaceForReview(machine: "studio", project: "/repo", removed: true)
        try check(!unsure, "A partial list proves no removal")
    }
}

extension AgentControlScenarios {
    static func removalInvalidatesAStaleRefreshAndKeepsUnrelatedProjects() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { defaults.removePersistentDomain(forName: suite) }
        let both = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete","agents":[],"projects":[{"id":"/repo","name":"Repo","available":true},{"id":"/other","name":"Other","available":true}],"worktrees":[]}]}"#
        mesh.inventoryJSON = both
        _ = await model.refresh()
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/repo", "/other"], "The fleet starts with both projects")

        mesh.holdInventory = true
        let flight = Task { await model.refresh() }
        try await wait { !mesh.inventories.isEmpty }
        let receipt = try await model.workspaceRequest(
            WorkspaceRequest(id: "remove-project", machine: "studio", project: "/repo", action: .removeProject))
        try check(receipt.state == "succeeded", "The daemon confirmed removal")
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/other"], "Removal immediately invalidates only the target")
        mesh.inventories.removeFirst().resume(returning: try mesh.inventory(both))
        _ = await flight.value
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/other"], "A stale reply cannot resurrect the target")

        mesh.holdInventory = false
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","projectListAuthoritative":false,"agents":[],"projects":[],"worktrees":[]}]}"#
        _ = await model.refresh()
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/other"], "An incomplete membership read keeps unrelated projects")
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","projectListAuthoritative":true,"agents":[],"projects":[],"worktrees":[]}]}"#
        _ = await model.refresh()
        try check(model.machines.first?.registeredProjects?.isEmpty == true, "An authoritative registry can evict a project even when other metadata is partial")
    }

    /// One project that can't be read says nothing against what the others report.
    static func aRemovedWorktreeLeavesWhileAnotherProjectIsUnreadable() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        func answer(_ worktrees: [(project: String, id: String)], read: String, status: String = "partial") -> String {
            let rows = worktrees.map {
                #"{"projectId":"\#($0.project)","id":"\#($0.id)","name":"\#($0.id)","path":"/w/\#($0.id)","branch":"pu/\#($0.id)","status":"active","agentIds":[]}"#
            }.joined(separator: ",")
            return #"{"machines":[{"id":"studio","name":"Mac","online":true,"complete":false,"metadataStatus":"\#(status)","projectListAuthoritative":true,"worktreesRead":\#(read),"agents":[],"projects":[{"id":"/repo","name":"Repo","available":true},{"id":"/other","name":"Other","available":true}],"worktrees":[\#(rows)]}]}"#
        }
        func shown() -> [String] { (model.machines.first?.worktrees ?? []).map(\.id).sorted() }
        mesh.inventoryJSON = answer([("/repo", "wt-1"), ("/repo", "wt-2"), ("/other", "wt-3")], read: #"["/repo","/other"]"#, status: "complete")
        _ = await model.refresh()
        try check(shown() == ["wt-1", "wt-2", "wt-3"], "The fleet starts with every worktree")
        mesh.inventoryJSON = answer([("/repo", "wt-2")], read: #"["/repo"]"#)
        _ = await model.refresh()
        try check(shown() == ["wt-2", "wt-3"], "A worktree gone from a project that was read leaves; the unread project keeps its own")
        mesh.inventoryJSON = answer([], read: "[]")
        _ = await model.refresh()
        try check(shown() == ["wt-2", "wt-3"], "An answer that read no worktrees proves no removal")
        mesh.inventoryJSON = answer([], read: #"["/repo","/other"]"#)
        _ = await model.refresh()
        try check(shown().isEmpty, "Projects read without worktrees have none")
    }

    static func duplicateInventoryKeepsFirstScopedIdentity() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let original = mesh.inventoryJSON
        var root = try JSONSerialization.jsonObject(with: Data(original.utf8)) as! [String: Any]
        var machine = (root["machines"] as! [[String: Any]])[0]
        let agent = (machine["agents"] as! [[String: Any]])[0]
        var conflictingAgent = agent; conflictingAgent["name"] = "Wrong later identity"
        machine["agents"] = [agent, conflictingAgent]
        let project: [String: Any] = ["id":"/repo", "name":"First project", "available":true]
        machine["projects"] = [project, project]
        let worktree: [String: Any] = ["projectId":"/repo", "id":"w", "name":"Worktree", "path":"/repo/w", "branch":"feature", "status":"active", "agentIds":["a", "a"]]
        machine["worktrees"] = [worktree, worktree]
        var later = machine; later["name"] = "Wrong later machine"
        var otherMachine = machine; otherMachine["id"] = "other"; otherMachine["name"] = "Other scoped machine"
        root["machines"] = [machine, later, otherMachine]
        mesh.inventoryJSON = String(decoding: try JSONSerialization.data(withJSONObject: root), as: UTF8.self)
        await model.refresh()
        try check(model.machines.count == 2, "Duplicate registry machine IDs must produce one first consistent machine")
        let first = model.machines.first { $0.id == "studio" }!
        try check(first.name == "Mac" && first.agents.count == 1 && first.agents[0].name == "Agent", "Duplicate agent IDs must preserve first identity within each machine")
        try check(first.registeredProjects?.count == 1 && first.worktrees?.count == 1, "Project and worktree ForEach identities must be unique")
        try check(model.shortcuts.count == 2 && Set(model.shortcuts.map(\.id)).count == 2, "Cross-machine same agent IDs remain distinct without duplicate shortcut rows")
        let scope = model.shortcuts.first { $0.scope.machine == "studio" }!.scope
        model.togglePin(scope)
        try check(model.pinnedShortcuts.count == 1 && model.recentShortcuts.count == 1, "Pin lookup must not trap or duplicate rows")
        let corruptPins = try JSONSerialization.data(withJSONObject: ["pins":[scope.storageKey,scope.storageKey],"interactions":[:],"hidden":[]])
        defaults.set(corruptPins, forKey: "pi.agentNavigation.v1")
        let restored = AgentControlModel(defaults: defaults)
        restored.transport(host: "host-a", connected: true, service: mesh)
        try await settle(restored)
        try check(restored.pinnedShortcuts.count == 1 && Set(restored.pinnedShortcuts.map(\.id)).count == 1, "Duplicate persisted pin keys cannot duplicate SwiftUI rows")
        restored.transport(host: "", connected: false)
    }
}

extension AgentControlScenarios {
    static func workspaceGrantToggleDoesNotInvalidatePrompt() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        let screen = model.screenToken, stream = model.streamId
        model.editDraft("Keep valid prompt confirmation", screen: screen); model.sendPrompt(screen: screen)
        try await wait { mesh.prompts.count == 1 }
        grant(unmanaged, model, mesh)
        grant(control, model, mesh)
        try check(model.streamId == stream && model.screenToken == screen, "Workspace-only grant changes must retain terminal attachment")
        mesh.prompts.removeFirst().resume(returning: AgentPromptResult(outcome: .confirmed, reason: nil))
        try await wait { model.composer.pending == nil }
        try check(model.composer.outcome == .confirmed && !model.composer.deliveryUncertain && model.draft.isEmpty, "Workspace-only toggle must not invalidate authoritative terminal confirmation")
        try check(model.recoveries.isEmpty && mesh.count(.prompt) == 1, "Confirmed prompt must not retain uncertainty or replay")
        try await wait { !model.loading }
        mesh.holdInventory = true
        let mutation = Task { try await model.workspaceRequest(
            WorkspaceRequest(id: "workspace-toggle-check", machine: "studio", project: "/repo", action: .rename(agent: "a", name: "New"))) }
        try await wait { mesh.inventories.count == 1 }
        grant(unmanaged, model, mesh)
        grant(control, model, mesh)
        mesh.holdInventory = false
        mesh.inventories.removeFirst().resume(returning: try mesh.inventory(mesh.inventoryJSON))
        let result = try await mutation.value
        try check(result.state == "succeeded", "A change the machine made is told truly whatever the grant became")
        try check(model.streamId == stream && model.composer.outcome == .confirmed, "Management fence must leave confirmed terminal state intact")
    }
}

extension AgentControlScenarios {
    static func heldWorkspaceSpawnReceiptPreservesDurableRecoveryAndNeverReplays() async throws {
        for succeeds in [true, false] {
            let (model, mesh, defaults, suite) = try await setup()
            defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
            var form = WorkspaceFormDraft()
            form.prompt = String(repeating: "a", count: 65536); form.agentType = "Custom.agent 日本語"
            let id = form.beginOperation()!
            let key = "fixture.workspaceSubmission"
            defaults.set(try JSONEncoder().encode(form), forKey: key)
            mesh.holdPerform = true
            let launch = WorkspaceRequest(
                id: id, machine: "studio", project: "/repo",
                action: .spawn(agentType: form.agentType, preset: nil, worktree: nil, placement: nil))
            let operation = Task { try await model.workspaceRequest(launch) }
            try await wait { mesh.performs.count == 1 }
            try check(form.state == "pending" && form.beginOperation() == nil, "Held launch must retain a single immutable operation identity")
            try check(mesh.requests == [launch], "The launch must reach the machine as asked")
            if succeeds {
                mesh.performs.removeFirst().resume(
                    returning: WorkspaceOperation(operationId: id, state: "succeeded", message: nil, detail: nil))
                let result = try await operation.value
                try check(result.operationId == id && result.state == "succeeded", "Held launch receipt must be accepted after confirmed delivery")
                form.state = result.state
            } else {
                model.transport(host: "host-a", connected: false)
                mesh.performs.removeFirst().resume(returning: WorkspaceOperation(
                    operationId: id, state: "uncertain", message: "No launch acknowledgement; committed outcome unknown", detail: nil))
                let result = try await operation.value
                try check(result.state == "uncertain", "Interrupted launch must not report success")
                form.markUncertain("No acknowledgement; inspect workspace before a separate launch")
            }
            defaults.set(try JSONEncoder().encode(form), forKey: key)
            var restored = try JSONDecoder().decode(WorkspaceFormDraft.self, from: defaults.data(forKey: key)!)
            try check(restored.operationId == id && restored.prompt == form.prompt && restored.beginOperation() == nil, "Relaunch must keep the original form and refuse implicit replay even after uncertainty")
            try check(restored.state == (succeeds ? "succeeded" : "uncertain"), "Outcome must remain explicit in durable launch recovery")
            model.transport(host: "host-a", connected: true, service: mesh)
            try await settle(model)
            try check(mesh.requests.count == 1, "Reconnect must never redispatch a launch")
        }
    }

    static func attachmentsUploadInOrderAndAddPathsToTheDraft() async throws {
        let (model, mesh, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, mesh); try finishOpen(mesh)
        try await wait { model.streamId != nil }
        model.editDraft("Look at", screen: model.screenToken)
        let photo = AgentAttachment(name: "Photo.jpg", data: Data(repeating: 7, count: 5))
        model.attach([photo, AgentAttachment(name: "it's.txt", data: Data("hi".utf8))], screen: model.screenToken)
        try await wait { model.attachState == .idle }
        let sentFiles = mesh.calls.filter { $0.name == .attach }
        try check(sentFiles.map(\.text) == ["Photo.jpg", "it's.txt"], "The files are sent in order")
        let first = "'/home/u/.pu/attachments/1/Photo.jpg'"
        let second = "'/home/u/.pu/attachments/2/it'\\''s.txt'"
        try check(model.draft == "Look at \(first) \(second) ", "Paths join the draft, shell-quoted, ready for more text")
        try check(mesh.count(.prompt) == 0 && mesh.count(.input) == 0, "Attaching never sends or types")

        mesh.failAttach = true
        model.attach([photo], screen: model.screenToken)
        try await wait { model.attachState != .idle && model.attachState != .uploading("Attaching Photo.jpg…") }
        try check(model.attachState == .failed("The disk is full"), "A refused upload explains why")
        model.dismissAttachError()
        let large = AgentAttachment(name: "big.mov", data: Data(count: AgentAttachment.maxBytes + 1))
        let sent = mesh.calls.count
        model.attach([large], screen: model.screenToken)
        try check(model.attachState == .failed("big.mov is larger than 20 MB.") && mesh.calls.count == sent,
            "An oversized file is refused before anything is sent")
    }
}

extension AgentControlScenarios {
    static func homeDoesNotComeBackFromTheCache() async throws {
        let (before, mesh, defaults, suite) = try await setup()
        defer { defaults.removePersistentDomain(forName: suite) }
        mesh.inventoryJSON = #"{"machines":[{"id":"studio","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete","agents":[{"id":"ag-home-1","name":"Home agent","agentType":"claude","state":"running","projectRoot":"/home","screenAware":true},{"id":"a","name":"Agent","agentType":"claude","state":"running","projectRoot":"/repo","screenAware":true}],"projects":[{"id":"/repo","name":"Repo","available":true}],"machineHome":{"id":"/home","name":"Home","available":true},"worktrees":[]}]}"#
        await before.refresh()
        try check(before.machines[0].machineHome != nil, "Home is listed while the machine shares it")
        before.transport(host: "", connected: false)
        // The app starts again, and the machine no longer shares Home. Only the cache has answered.
        for shared in [true, false] {
            let model = AgentControlModel(defaults: defaults)
            mesh.holdInventory = true
            mesh.granted = DeviceGrants(terminals: .control, machineTerminals: .control, workspaceManagement: true, machineHome: shared, push: false)
            model.transport(host: "host-a", connected: true, service: mesh)
            try await wait { model.grants["studio"] != nil }
            try check(!model.machines[0].online, "The list is the cached one")
            try check((model.machines[0].machineHome != nil) == shared, "Cached Home follows the grant")
            try check(model.machines[0].agents.map(\.id) == (shared ? ["ag-home-1", "a"] : ["a"]), "Only Home's agents go with it")
            model.transport(host: "", connected: false)
            mesh.inventories.forEach { $0.resume(throwing: CancellationError()) }
            mesh.inventories = []
        }
    }
}
