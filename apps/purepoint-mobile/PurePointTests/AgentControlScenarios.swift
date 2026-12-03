import Foundation
import Combine
#if !PHONE_CONTROL_CHECKS
    @testable import PurePoint
#endif

@MainActor enum AgentControlScenarios {
    @MainActor final class Bridge {
        var opens: [CheckedContinuation<JSONValue, Error>] = []
        var prompts: [CheckedContinuation<JSONValue, Error>] = []
        var operations: [(String, [String: Any])] = []
        var launches: [CheckedContinuation<JSONValue, Error>] = []
        var managementStatuses: [CheckedContinuation<JSONValue, Error>] = []
        var inventory = ""
        var holdInventory = false
        var scopedInventory = ""
        var holdScopedInventory = false
        var scopedInventories: [CheckedContinuation<JSONValue, Error>] = []
        var failAttach = false
        var worktreeRemovalReceipt: JSONValue = .object([:])
        var inventories: [CheckedContinuation<JSONValue, Error>] = []
        static func permissionJSON() throws -> JSONValue { try AgentControlScenarios.json(#"{"terminals":"control","workspaceManagement":true,"workspace":{"version":1,"management":true,"scopedInventory":true}}"#) }
        func request(_ op: String, _ fields: [String: Any]) async throws -> JSONValue {
            operations.append((op, fields))
            switch op {
            case "permissions": return try Self.permissionJSON()
            case "workspace.spawn": return try await withCheckedThrowingContinuation { launches.append($0) }
            case "workspace.removeWorktreeLocal": return worktreeRemovalReceipt
            case "workspace.removeProject": return try AgentControlScenarios.json(#"{"operationId":"remove-project","state":"succeeded"}"#)
            case "workspace.rename": return try AgentControlScenarios.json(#"{"operationId":"operation-one","state":"succeeded"}"#)
            case "workspace.operation": return try await withCheckedThrowingContinuation { managementStatuses.append($0) }
            case "workspace.inventory":
                if holdScopedInventory { return try await withCheckedThrowingContinuation { scopedInventories.append($0) } }
                return try AgentControlScenarios.json(scopedInventory)
            case "agents":
                if holdInventory { return try await withCheckedThrowingContinuation { inventories.append($0) } }
                return try JSONDecoder().decode(JSONValue.self, from: Data(inventory.utf8))
            case "terminal.open": return try await withCheckedThrowingContinuation { opens.append($0) }
            case "agent.prompt": return try await withCheckedThrowingContinuation { prompts.append($0) }
            case "agent.attach":
                if failAttach { throw AgentControlFailure(message: "Agent daemon does not support attachments") }
                let data = Data(base64Encoded: fields["data"] as? String ?? "") ?? Data()
                let received = (fields["offset"] as? Int ?? 0) + data.count
                let path = fields["done"] as? Bool == true ? "\"/home/u/.pu/attachments/\(fields["uploadId"] as? String ?? "")/\(fields["name"] as? String ?? "")\"" : "null"
                return try AgentControlScenarios.json("{\"received\":\(received),\"path\":\(path)}")
            default: return .object([:])
            }
        }
    }
    struct CheckFailure: LocalizedError { let errorDescription: String? }
    static func check(_ condition: @autoclosure () -> Bool, _ message: String) throws {
        if !condition() { throw CheckFailure(errorDescription: message) }
    }
    static func wait(_ predicate: () -> Bool) async throws {
        for _ in 0..<1000 { if predicate() { return }; await Task.yield() }
        throw CheckFailure(errorDescription: "Async fixture did not settle")
    }
    static func event(_ json: String) throws -> WireEnvelope {
        try JSONDecoder().decode(WireEnvelope.self, from: Data(json.utf8))
    }
    static func json(_ text: String) throws -> JSONValue {
        try JSONDecoder().decode(JSONValue.self, from: Data(text.utf8))
    }

    static func richChatQueueUsesDaemonProjectionDuringDispatch() throws {
        let snapshot = try PhoneConversationRules.reply(
            json(
                #"""
                {"type":"conversation","snapshot":{"agent_id":"a","revision":1,
                  "thread":{"driver":"codex"},"capabilities":{},"items":[],"requests":[],"queued_total":0,
                  "deliveries":{"first":{"request_id":"first","message_id":"m1","turn_id":"t1","state":"queued"}}}}
                """#))
        let beforeDispatch = PhoneConversationRules.fold(nil, snapshot, agentId: "a")
        try check(
            beforeDispatch?.deliveries["first"]?.state == "queued"
                && beforeDispatch?.queueCount == 0,
            "A saved first submission must not appear in the queue")
        let updates = try PhoneConversationRules.reply(
            json(
                #"""
                {"type":"conversation_updates","agent_id":"a","revision":2,"events":[
                  {"type":"delivery","delivery":{"request_id":"first","message_id":"m1","turn_id":"t1","state":"starting"}}
                ]}
                """#))
        let starting = PhoneConversationRules.fold(beforeDispatch, updates, agentId: "a")
        try check(starting?.queueCount == 0, "A dispatch receipt must leave the queue empty")
        let backlog = try PhoneConversationRules.reply(
            json(
                #"""
                {"type":"conversation","snapshot":{"agent_id":"a","revision":3,
                  "thread":{"driver":"codex"},"capabilities":{},"items":[],"requests":[],
                  "queued":[{"id":"m2","text":"Wait my turn","state":"held"}],"queued_total":1}}
                """#))
        let waiting = PhoneConversationRules.fold(starting, backlog, agentId: "a")
        try check(
            waiting?.isRunning == false && waiting?.queueCount == 1 && waiting?.queued.map(\.id) == ["m2"],
            "A genuine queue must show its daemon ID between turns")
    }

    static func setup(interval: UInt64 = 5_000_000_000) async throws -> (AgentControlModel, Bridge, UserDefaults, String) {
        let suite = "phone-agent-checks-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        let model = AgentControlModel(defaults: defaults, inventoryRefreshNanoseconds: interval), bridge = Bridge()
        bridge.inventory =
            #"{"machines":[{"id":"local","name":"Mac","online":true,"protocolVersion":10,"screenMayBeInexact":false,"error":null,"complete":true,"agents":[{"id":"a","name":"Agent","agentType":"claude","state":"waiting","projectRoot":"/repo","worktreeId":null,"screenAware":true,"phase":"input_ready","idleSeconds":3,"startedAt":""}]}]}"#
        model.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { !model.machines.isEmpty }
        return (model, bridge, defaults, suite)
    }
    static func open(_ model: AgentControlModel, _ bridge: Bridge) async throws {
        model.open(machine: model.machines[0], agent: model.machines[0].agents[0], context: model.contextToken)
        try await wait { !bridge.opens.isEmpty }
    }
    static func finishOpen(_ bridge: Bridge, id: String = "s") throws {
        bridge.opens.removeFirst().resume(
            returning: try json(
                "{\"streamId\":\"\(id)\",\"machine\":\"local\",\"agentId\":\"a\",\"screenMayBeInexact\":false}"))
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
            let (model, bridge, defaults, suite) = try await setup()
            try await open(model, bridge); try finishOpen(bridge)
            try await wait { model.streamId != nil }
            model.editDraft("Keep me", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
            try await wait { !bridge.prompts.isEmpty }
            bridge.prompts.removeFirst().resume(returning: try json("{\"outcome\":\"\(outcome)\",\"reason\":null}"))
            try await wait { model.composer.pending == nil }
            try check(model.composer.outcome?.rawValue == outcome, "Every bridge outcome must reach the composer")
            try check(
                model.draft == (["confirmed", "sent"].contains(outcome) ? "" : "Keep me"),
                "Only successful delivery clears the unchanged draft")
            model.transport(host: "host-a", connected: false)
            model.transport(host: "host-a", connected: true, request: bridge.request)
            try await wait { !model.machines.isEmpty }
            try check(
                bridge.operations.filter { $0.0 == "agent.prompt" }.count == 1, "Reconnect must never resend a prompt")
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
        first.prompts.removeFirst().resume(returning: try json(#"{"outcome":"confirmed","reason":null}"#))
        try await open(model, first); try finishOpen(first, id: "again")
        try await wait { model.streamId == "again" }
        try check(
            model.composer.pending == nil && model.draft == "Keep while leaving",
            "Returning to a screen must not inherit a forever-pending submission or lose its uncertain text")
        let second = Bridge(); second.inventory = first.inventory
        model.transport(host: "host-b", connected: true, request: second.request)
        try await wait { first.operations.filter { $0.0 == "terminal.close" }.count == 2 }
        try check(
            !second.operations.contains { $0.0 == "terminal.close" },
            "Old stream must never close a same-named stream on another host")
    }

    static func reconnectReopensDroppedAgentOnlyOnSameHost() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        let scope = model.selected
        model.hideShortcut(scope!); let recency = model.navigation.recency(scope!, startedAt: nil)
        model.transport(host: "host-a", connected: false)
        try check(model.selected == nil, "A transport drop closes the screen")
        model.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { !bridge.opens.isEmpty }
        try check(model.selected == scope, "Reconnecting to the same host reopens the dropped agent")
        try check(
            model.navigation.isHidden(scope!) && model.navigation.recency(scope!, startedAt: nil) == recency,
            "An automatic reopen never counts as a navigation interaction")
        try finishOpen(bridge, id: "resumed")
        try await wait { model.streamId == "resumed" }

        model.closeScreen()
        model.transport(host: "host-a", connected: false)
        model.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { bridge.operations.filter { $0.0 == "agents" }.count == 3 && !model.loading }
        try check(model.selected == nil && bridge.opens.isEmpty, "A deliberate close is never undone by reconnect")

        try await open(model, bridge); try finishOpen(bridge, id: "again")
        try await wait { model.streamId == "again" }
        model.transport(host: "host-a", connected: false)
        model.transport(host: "host-b", connected: true, request: bridge.request)
        try await wait { bridge.operations.filter { $0.0 == "agents" }.count == 4 && !model.loading }
        try check(model.selected == nil && bridge.opens.isEmpty, "Another host never reopens the dropped agent")
    }

    static func relaunchedSelectionUsesExactNestedDestination() async throws {
        let suite = "phone-worktree-selection-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let bridge = Bridge()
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
        let exact = snapshot(machine("local", "/repo"))
        bridge.inventory = exact
        let initial = AgentControlModel(defaults: defaults)
        initial.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { initial.machines.count == 2 }
        let original = initial.machines.first { $0.id == "local" }!
        initial.open(machine: original, agent: original.agents[0], context: initial.contextToken)
        try await wait { bridge.opens.count == 1 }
        try finishOpen(bridge)
        try await wait { initial.streamId != nil }
        initial.transport(host: "host-a", connected: false)

        let restarted = AgentControlModel(defaults: defaults)
        restarted.transport(host: "host-b", connected: true, request: bridge.request)
        try await wait { restarted.machines.count == 2 }
        try check(restarted.selected == nil && bridge.opens.isEmpty, "A different host with matching IDs must not restore")
        bridge.inventory = snapshot(machine("local", "/different"))
        restarted.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { restarted.machines.contains { $0.agents.first?.projectRoot == "/different" } }
        try check(restarted.selected == nil && bridge.opens.isEmpty, "A reassigned project must not restore")
        bridge.inventory = snapshot(machine("local", "/repo", agentWorktree: "wt-parent"))
        _ = await restarted.refresh()
        try check(restarted.selected == nil && bridge.opens.isEmpty, "A reused agent ID under a different worktree must not restore")
        bridge.inventory = exact
        _ = await restarted.refresh()
        try await wait { bridge.opens.count == 1 }
        try check(restarted.selected == AgentScope(host: "host-a", machine: "local", agent: "a"), "The exact project and worktree must restore")
        try check(restarted.agent?.worktreeId == "wt-child", "Restoration must select the nested worktree agent")
        try finishOpen(bridge)
        try await wait { restarted.streamId != nil }
        restarted.transport(host: "host-a", connected: false)

        let navigated = AgentControlModel(defaults: defaults)
        bridge.holdInventory = true
        navigated.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { bridge.inventories.count == 1 }
        navigated.cancelPendingAgentRestore()
        bridge.holdInventory = false
        bridge.inventories.removeFirst().resume(returning: try json(exact))
        try await wait { navigated.machines.contains { $0.id == "local" && $0.online } }
        try check(navigated.selected == nil && bridge.opens.isEmpty, "Explicit navigation must cancel a pending restoration")
        navigated.transport(host: "", connected: false)
    }

    static func reconnectSkipsDroppedAgentMissingFromInventory() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        model.transport(host: "host-a", connected: false)
        bridge.inventory = bridge.inventory.replacingOccurrences(of: #""id":"a""#, with: #""id":"b""#)
        model.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { model.machines.first?.agents.first?.id == "b" }
        try check(model.selected == nil && bridge.opens.isEmpty, "A vanished agent is never reopened")
    }

    static func failedOriginalAndNewerDraftSurviveNavigationHostChangeAndRelaunch() async throws {
        for outcome in ["failed", "blocked", "uncertain"] {
            let (model, bridge, defaults, suite) = try await setup()
            defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
            try await open(model, bridge); try finishOpen(bridge)
            try await wait { model.streamId != nil }
            model.editDraft("Original submission", screen: model.screenToken)
            model.sendPrompt(screen: model.screenToken)
            try await wait { !bridge.prompts.isEmpty }
            model.editDraft("Newer draft", screen: model.screenToken)
            if outcome == "uncertain" { model.closeScreen() }
            bridge.prompts.removeFirst().resume(
                returning: try json(
                    "{\"outcome\":\"\(outcome == "uncertain" ? "confirmed" : outcome)\",\"reason\":\"Fixture result\"}")
            )
            if outcome != "uncertain" { try await wait { model.composer.pending == nil }; model.closeScreen() }
            try await open(model, bridge); try finishOpen(bridge, id: "reopened")
            try await wait { model.streamId == "reopened" }
            try check(
                model.draft == "Newer draft" && model.recoveries.contains { $0.text == "Original submission" },
                "Original failed/blocked/uncertain text and newer draft must survive screen exit")
            model.transport(host: "host-b", connected: true, request: bridge.request)
            try await wait { !model.machines.isEmpty }
            try await open(model, bridge); try finishOpen(bridge, id: "b")
            try await wait { model.streamId == "b" }
            try check(model.recoveries.isEmpty, "Recovery must never leak to another host")
            model.editDraft("B draft", screen: model.screenToken)
            model.transport(host: "host-a", connected: true, request: bridge.request)
            try await wait { !model.machines.isEmpty }
            try await open(model, bridge); try finishOpen(bridge, id: "a")
            try await wait { model.streamId == "a" }
            try check(
                model.draft == "Newer draft" && model.recoveries.contains { $0.text == "Original submission" },
                "Returning to origin must retain both texts")
            model.closeScreen()
            let relaunched = AgentControlModel(defaults: defaults)
            relaunched.transport(host: "host-a", connected: true, request: bridge.request)
            try await wait { !relaunched.machines.isEmpty }
            try await open(relaunched, bridge); try finishOpen(bridge, id: "relaunch")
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
                bridge.operations.filter { $0.0 == "agent.prompt" }.count == 1,
                "Recovery actions and relaunch never resend")
            relaunched.transport(host: "", connected: false)
        }
    }

    static func eventsBeforeReceiptAndReset() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge)
        model.receive(try event(#"{"type":"terminal.output","streamId":"s","data":"old screen"}"#))
        model.receive(try event(#"{"type":"terminal.size","streamId":"s","cols":132,"rows":40}"#))
        try finishOpen(bridge)
        try await wait { model.streamId != nil }
        try check(
            model.drainTerminal().compactMap(\.text) == ["old screen"], "Initial output before receipt must survive")
        try check(model.cols == 132 && model.rows == 40, "PTY size must arrive before or after receipt")
        model.receive(try event(#"{"type":"terminal.output","streamId":"s","data":"before resize"}"#))
        model.receive(try event(#"{"type":"terminal.size","streamId":"s","cols":80,"rows":24}"#))
        model.receive(try event(#"{"type":"terminal.output","streamId":"s","data":"after resize"}"#))
        let ordered = model.drainTerminal()
        try check(ordered.count == 3, "Size events must be queued between output chunks")
        if case .size(80, 24) = ordered[1] {
        } else {
            throw CheckFailure(errorDescription: "Output and actual PTY resize order was lost")
        }

        model.receive(try event(#"{"type":"terminal.output","streamId":"s","data":"stale bytes"}"#))
        let epoch = model.terminalEpoch
        model.receive(try event(#"{"type":"terminal.reset","streamId":"s","reason":"gap"}"#))
        model.receive(try event(#"{"type":"terminal.output","streamId":"s","data":"snapshot"}"#))
        try check(
            model.terminalEpoch != epoch && model.drainTerminal().compactMap(\.text) == ["snapshot"],
            "Reset must discard old pending bytes and screen/history")
        model.receive(try event(#"{"type":"terminal.output","streamId":"other","data":"foreign"}"#))
        try check(model.drainTerminal().isEmpty, "Foreign stream must not reach viewer")
    }

    static func hostSwitchFencesLateOpenAndDraftCallbacks() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge)
        let oldScreen = model.screenToken
        model.editDraft("Host A draft", screen: oldScreen)
        model.receive(try event(#"{"type":"terminal.output","streamId":"s","data":"old host"}"#))
        model.transport(host: "host-b", connected: true, request: bridge.request)
        try finishOpen(bridge)
        try await wait { bridge.operations.contains { $0.0 == "terminal.close" } }
        try check(
            model.selected == nil && model.streamId == nil && model.drainTerminal().isEmpty,
            "Late open must not reopen old host surface")
        try await wait { !model.machines.isEmpty }
        try await open(model, bridge); try finishOpen(bridge, id: "new")
        try await wait { model.streamId == "new" }
        model.editDraft("New host", screen: model.screenToken)
        model.editDraft("Stale edit", screen: oldScreen)
        try check(model.draft == "New host", "Old text binding must never overwrite another agent's draft")
        model.sendScroll(Array("\u{1b}[<64;1;1M".utf8)[...], screen: oldScreen)
        try check(!bridge.operations.contains { $0.0 == "terminal.raw" }, "Old scroll action must never target new agent")
        model.sendKey(.interrupt, screen: oldScreen)
        try check(!bridge.operations.contains { $0.0 == "terminal.keys" }, "Old key action must never target new agent")
    }

    static func editKeysAreRawAndFencedToTheirScreen() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        let screen = model.screenToken
        model.sendEditKey(.backspace, screen: screen); model.sendEditKey(.clearLine, screen: screen)
        try await wait { bridge.operations.filter { $0.0 == "terminal.raw" }.count == 2 }
        let raw = bridge.operations.filter { $0.0 == "terminal.raw" }
        try check(
            raw.map { $0.1["data"] as? String } == ["\u{7f}", "\u{15}"] && raw.allSatisfy { $0.1["encoding"] == nil },
            "Edit keys must send literal DEL and Ctrl-U that every bridge accepts")
        try check(raw.allSatisfy { $0.1["streamId"] as? String == "s" }, "Edit keys must target the open stream")
        model.closeScreen()
        model.sendEditKey(.backspace, screen: screen)
        try await Task.sleep(nanoseconds: 50_000_000)
        try check(
            bridge.operations.filter { $0.0 == "terminal.raw" }.count == 2, "A closed screen must never forward edits")
    }

    static func relaunchKeepsResendConfirmation() async throws {
        // "killed" models the app ending while the send is still awaiting its receipt.
        for outcome in ["failed", "blocked", "killed"] {
            let (model, bridge, defaults, suite) = try await setup()
            defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
            try await open(model, bridge); try finishOpen(bridge)
            try await wait { model.streamId != nil }
            model.editDraft("Once", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
            try await wait { !bridge.prompts.isEmpty }
            if outcome != "killed" {
                bridge.prompts.removeFirst().resume(
                    returning: try json("{\"outcome\":\"\(outcome)\",\"reason\":\"Fixture result\"}"))
                try await wait { model.composer.pending == nil }
                try check(
                    model.resendNeedsConfirmation == (outcome == "failed"),
                    "Only a send that may have arrived asks before resending (\(outcome))")
                model.closeScreen()
            }
            let relaunched = AgentControlModel(defaults: defaults)
            relaunched.transport(host: "host-a", connected: true, request: bridge.request)
            try await wait { !relaunched.machines.isEmpty }
            try await open(relaunched, bridge); try finishOpen(bridge, id: "relaunch")
            try await wait { relaunched.streamId == "relaunch" }
            try check(relaunched.draft == "Once", "Relaunch must restore the unsent draft (\(outcome))")
            try check(
                relaunched.resendNeedsConfirmation == (outcome != "blocked"),
                "Relaunch must keep resend confirmation for a send that may have arrived (\(outcome))")
            relaunched.editDraft("Fresh", screen: relaunched.screenToken)
            try check(!relaunched.resendNeedsConfirmation, "A fresh draft stays unmarked after relaunch")
            try check(
                bridge.operations.filter { $0.0 == "agent.prompt" }.count == 1, "Relaunch never resends (\(outcome))")
            relaunched.transport(host: "", connected: false)
            if outcome == "killed" {
                bridge.prompts.removeFirst().resume(returning: try json(#"{"outcome":"failed","reason":null}"#))
                try await wait { model.composer.pending == nil }
            }
        }
    }

    static func downgradeAndLateReceipt() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        let token = model.screenToken
        model.editDraft("Keep original", screen: token); model.sendPrompt(screen: token)
        try await wait { !bridge.prompts.isEmpty }
        model.rawTyping = true
        model.receive(try event(#"{"type":"permissions","terminals":"view"}"#))
        try check(
            !model.controlEnabled && !model.canSend && !model.rawTyping,
            "Downgrade must disable every input immediately")
        model.sendScroll(Array("\u{1b}[<64;1;1M".utf8)[...], screen: token)
        try check(!bridge.operations.contains { $0.0 == "terminal.raw" }, "View permission must reject scroll input")
        bridge.prompts.removeFirst().resume(returning: try json(#"{"outcome":"confirmed","reason":null}"#))
        try await wait { model.composer.pending == nil }
        try check(
            model.draft == "Keep original" && model.composer.outcome == .failed,
            "Late receipt after downgrade must preserve uncertain draft")
        model.receive(try event(#"{"type":"permissions","terminals":"off"}"#))
        try check(
            model.selected == nil && model.machines.isEmpty && model.streamId == nil,
            "Off must close and clear terminal surfaces")
    }

    static func hostSwitchFencesLatePromptReceipt() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        model.editDraft("Origin", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
        try await wait { !bridge.prompts.isEmpty }
        model.transport(host: "host-b", connected: true, request: bridge.request)
        try await wait { !model.machines.isEmpty }
        try await open(model, bridge); try finishOpen(bridge, id: "b")
        try await wait { model.streamId == "b" }
        model.editDraft("New host draft", screen: model.screenToken)
        bridge.prompts.removeFirst().resume(returning: try json(#"{"outcome":"confirmed","reason":null}"#))
        for _ in 0..<20 { await Task.yield() }
        try check(
            model.draft == "New host draft" && model.composer.outcome == nil,
            "Originating receipt must not modify current host")
        model.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { !model.machines.isEmpty }
        try await open(model, bridge); try finishOpen(bridge, id: "a2")
        try await wait { model.streamId == "a2" }
        try check(
            model.draft == "Origin" && model.composer.outcome == .failed,
            "Uncertain original draft must remain recoverable on return")
    }
}

extension AgentControlScenarios {
    static func heldInventoryCoalescesAndMaximumPromptKeepsNewDraft() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        let wheel = "\u{1b}[<64;1;1M"
        model.sendScroll(Array(wheel.utf8)[...], screen: model.screenToken)
        try await wait { bridge.operations.contains { $0.0 == "terminal.raw" } }
        try check(bridge.operations.last(where: { $0.0 == "terminal.raw" })?.1["data"] as? String == Data(wheel.utf8).base64EncodedString(),
                  "Control scroll must forward the wheel sequence without enabling raw typing")
        let legacyWheel: [UInt8] = [0x1b, 0x5b, 0x4d, 0x60, 0xa0, 0x80]
        model.sendScroll(legacyWheel[...], screen: model.screenToken)
        try await wait { bridge.operations.filter { $0.0 == "terminal.raw" }.count == 2 }
        let raw = bridge.operations.last(where: { $0.0 == "terminal.raw" })!.1
        try check(raw["encoding"] as? String == "base64" &&
                  Data(base64Encoded: raw["data"] as? String ?? "") == Data(legacyWheel),
                  "Legacy mouse bytes above ASCII must reach the bridge unchanged")
        bridge.holdInventory = true
        let held = Task { await model.refresh() }
        try await wait { bridge.inventories.count == 1 }
        for _ in 0..<40 { model.sendKey(.up, screen: model.screenToken) }
        for _ in 0..<20 { await model.refresh() }
        try await Task.sleep(nanoseconds: 350_000_000)
        try check(bridge.inventories.count == 1, "A held inventory must coalesce key and explicit refresh bursts")
        bridge.holdInventory = false
        bridge.inventories.removeFirst().resume(returning: try json(bridge.inventory)); _ = await held.value
        let original = String(repeating: "a", count: 65536)
        model.editDraft(original, screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
        try await wait { bridge.prompts.count == 1 }
        try check(bridge.operations.last(where: { $0.0 == "agent.prompt" })?.1["text"] as? String == original, "Maximum prompt must be delivered intact")
        model.editDraft("Newer draft", screen: model.screenToken)
        bridge.prompts.removeFirst().resume(returning: try json(#"{"outcome":"failed","reason":"Delivery uncertain"}"#))
        try await wait { model.composer.pending == nil }
        try check(model.draft == "Newer draft" && model.recoveries.contains(where: { $0.text == original }), "Uncertain maximum submission and newer draft must both survive")
    }
}

extension AgentControlScenarios {
    static func workspaceFencesAndOfflinePins() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let scope = model.shortcuts[0].scope
        model.togglePin(scope)
        bridge.inventory = #"{"machines":[{"id":"local","name":"Mac","online":false,"screenMayBeInexact":false,"complete":false,"error":"Offline","agents":[]}]}"#
        await model.refresh()
        try check(model.pinnedShortcuts.count == 1 && !model.pinnedShortcuts[0].machine.online, "Offline inventory must retain unavailable pinned context")
        try model.receive(event(#"{"type":"permissions","terminals":"off","workspaceManagement":false}"#))
        try check(model.pinnedShortcuts.isEmpty, "Off must clear restricted cached shortcuts")
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":true,"workspace":{"management":true}}"#))
        for _ in 0..<30 { await Task.yield() }
        bridge.holdInventory = true
        let operation = Task { try await model.workspaceRequest("workspace.rename", fields: ["operationId":"operation-one"]) }
        try await wait { bridge.inventories.count == 1 }
        try model.receive(event(#"{"type":"permissions","terminals":"view","workspaceManagement":false}"#))
        bridge.holdInventory = false; bridge.inventories.removeFirst().resume(returning: try json(bridge.inventory))
        do { _ = try await operation.value; throw CheckFailure(errorDescription: "Late management result must be fenced after refresh downgrade") }
        catch is AgentControlFailure {}
        let status = Task { try await model.operationStatus("operation-one") }
        try await wait { bridge.managementStatuses.count == 1 }
        try model.receive(event(#"{"type":"permissions","terminals":"off"}"#))
        bridge.managementStatuses.removeFirst().resume(returning: try json(#"{"operationId":"operation-one","state":"succeeded","message":"restricted"}"#))
        do { _ = try await status.value; throw CheckFailure(errorDescription: "Late status must be fenced by read permission revision") }
        catch is AgentControlFailure {}
    }
}

extension AgentControlScenarios {
    static func visibleInventoryFreshnessIsSingleFlightAndPauses() async throws {
        // Use a real polling delay longer than the old 80 ms assertion window.
        let (model, bridge, defaults, suite) = try await setup(interval: 200_000_000)
        defer { model.setInventoryVisible(false); model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        bridge.holdInventory = true
        model.setInventoryVisible(true)
        try await wait { bridge.inventories.count == 1 }
        for _ in 0..<20 { await model.refresh() }
        try await Task.sleep(nanoseconds: 450_000_000)
        try check(bridge.inventories.count == 1, "Slow visible inventory must have only one request in flight")
        bridge.holdInventory = false
        let count = bridge.operations.filter { $0.0 == "agents" }.count
        bridge.inventories.removeFirst().resume(returning: try json(bridge.inventory))
        // Wait for the observable refresh, allowing CI scheduling delays without
        // weakening the requirement that visible inventory eventually refreshes.
        let deadline = ContinuousClock.now.advanced(by: .seconds(2))
        while bridge.operations.filter({ $0.0 == "agents" }).count <= count && ContinuousClock.now < deadline {
            try await Task.sleep(for: .milliseconds(5))
        }
        try check(bridge.operations.filter { $0.0 == "agents" }.count > count, "Visible inventory must refresh periodically")
        model.setInventoryVisible(false)
        let stopped = bridge.operations.filter { $0.0 == "agents" }.count
        try await Task.sleep(nanoseconds: 450_000_000)
        try check(bridge.operations.filter { $0.0 == "agents" }.count == stopped, "Pi-only surfaces must pause inventory reads")
        model.setInventoryVisible(true); model.setInventoryForeground(false)
        let background = bridge.operations.filter { $0.0 == "agents" }.count
        try await Task.sleep(nanoseconds: 450_000_000)
        try check(bridge.operations.filter { $0.0 == "agents" }.count == background, "Background must pause visible inventory")
    }
}

extension AgentControlScenarios {
    static func thrownPromptReceiptIsUncertainAndKeepsBothDrafts() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        model.editDraft("Submitted original", screen: model.screenToken); model.sendPrompt(screen: model.screenToken)
        try await wait { bridge.prompts.count == 1 }
        model.editDraft("Newer draft", screen: model.screenToken)
        bridge.prompts.removeFirst().resume(throwing: AgentControlFailure(message: "No prompt acknowledgement from your Mac"))
        try await wait { model.composer.pending == nil }
        try check(model.composer.deliveryUncertain && model.draft == "Newer draft", "No acknowledgement must show uncertainty without replacing newer typing")
        try check(model.recoveries.contains(where: { $0.text == "Submitted original" && $0.status == "Delivery uncertain" }), "Original must retain explicit uncertain recovery label")
        model.closeScreen()
        let relaunched = AgentControlModel(defaults: defaults)
        relaunched.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { !relaunched.machines.isEmpty }; try await open(relaunched, bridge); try finishOpen(bridge)
        try await wait { relaunched.streamId != nil }
        try check(relaunched.draft == "Newer draft" && relaunched.recoveries.contains(where: { $0.status == "Delivery uncertain" }), "Both drafts and uncertain label must survive relaunch")
        try check(bridge.operations.filter { $0.0 == "agent.prompt" }.count == 1, "Timeout must never replay")
        relaunched.transport(host: "", connected: false)
    }
}

extension AgentControlScenarios {
    static func authoritativeReviewRequiresSuccessfulFreshInventory() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let missing = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(!missing, "Legacy or incomplete metadata must not count as authoritative review")
        bridge.inventory = #"{"machines":[{"id":"local","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete","agents":[],"projects":[{"id":"/repo","name":"Repo","available":true}],"worktrees":[]}]}"#
        let success = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(success, "Current complete target inventory permits deliberate separate operation")
        try check(!bridge.operations.contains { $0.0 == "workspace.inventory" }, "Complete fleet refresh must remain sufficient")
        bridge.inventory = #"{"machines":[{"id":"local","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","agents":[],"projects":[{"id":"/repo","name":"Repo","available":true},{"id":"/missing","name":"Missing","available":false}],"worktrees":[]}]}"#
        bridge.scopedInventory = #"{"machine":"local","project":{"id":"/repo","name":"Repo","available":true},"agents":[{"id":"ag-found","name":"Found","agentType":"claude","state":"running","projectRoot":"/repo","worktreeId":"wt-found","screenAware":true}],"worktrees":[{"projectId":"/repo","id":"wt-found","name":"Found","path":"/repo/.pu/worktrees/wt-found","branch":"pu/found","status":"active","agentIds":["ag-found"]}]}"#
        let partial = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(partial, "Complete scoped inventory must permit review on a partial machine")
        try check(model.machines[0].agents.map(\.id) == ["ag-found"] && model.machines[0].worktrees?.map(\.id) == ["wt-found"], "Review must show the fresh scoped agents and worktrees")
        try check(model.machines[0].registeredProjects?.count == 2 && !model.machines[0].complete, "Scoped review must retain other projects and partial fleet status")
        let unavailable = await model.refreshWorkspaceForReview(machine: "local", project: "/missing")
        try check(!unavailable, "An unavailable project cannot count as reviewed")
        bridge.holdScopedInventory = true
        let scoped = Task { await model.refreshWorkspaceForReview(machine: "local", project: "/repo") }
        try await wait { bridge.scopedInventories.count == 1 }
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":false,"workspace":{"version":1,"management":true,"scopedInventory":true}}"#))
        bridge.scopedInventories.removeFirst().resume(returning: try json(bridge.scopedInventory))
        let revoked = await scoped.value
        try check(!revoked && model.machines[0].agents.isEmpty, "Grant changes must fence a late scoped review result")
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":true,"workspace":{"version":1,"management":true,"scopedInventory":true}}"#))
        bridge.holdScopedInventory = false
        bridge.scopedInventory = ""
        let failedScope = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(!failedScope, "A failed scoped read cannot count as reviewed")
        try check(!bridge.operations.contains { $0.0 == "workspace.spawn" }, "Review does not replay the launch")
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":true,"workspace":{"version":1,"management":true}}"#))
        let scopedReadCount = bridge.operations.filter { $0.0 == "workspace.inventory" }.count
        let oldBridge = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(!oldBridge && bridge.operations.filter { $0.0 == "workspace.inventory" }.count == scopedReadCount, "An older bridge must retain the complete fleet requirement")
        bridge.holdInventory = true
        let held = Task { await model.refresh() }
        try await wait { bridge.inventories.count == 1 }
        let skipped = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(!skipped, "A skipped inflight refresh must never count as review")
        bridge.inventories.removeFirst().resume(throwing: AgentControlFailure(message: "Offline")); _ = await held.value
        bridge.holdInventory = false
        bridge.inventory = #"{"machines":[{"id":"local","name":"Mac","online":false,"screenMayBeInexact":false,"complete":false,"metadataStatus":"offline","agents":[],"projects":[],"worktrees":[]}]}"#
        let offline = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(!offline, "Offline cached metadata must never count as review")
        try model.receive(event(#"{"type":"permissions","terminals":"off"}"#))
        let off = await model.refreshWorkspaceForReview(machine: "local", project: "/repo")
        try check(!off, "Permission off must never count as review")
    }
}

extension AgentControlScenarios {
    static func removalInvalidatesAStaleRefreshAndKeepsUnrelatedProjects() async throws {
        try await removalInvalidatesAStaleRefresh(recovering: false)
        try await removalInvalidatesAStaleRefresh(recovering: true)
    }

    private static func removalInvalidatesAStaleRefresh(recovering: Bool) async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { defaults.removePersistentDomain(forName: suite) }
        let both = #"{"machines":[{"id":"local","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"metadataStatus":"complete","agents":[],"projects":[{"id":"/repo","name":"Repo","available":true},{"id":"/other","name":"Other","available":true}],"worktrees":[]}]}"#
        bridge.inventory = both
        _ = await model.refresh()
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/repo", "/other"], "The fleet starts with both projects")

        bridge.holdInventory = true
        let flight = Task { await model.refresh() }
        try await wait { !bridge.inventories.isEmpty }
        let receipt: WorkspaceOperation
        if recovering {
            let recovery = Task { try await model.operationStatus("remove-project", projectRemoval: ("local", "/repo")) }
            try await wait { !bridge.managementStatuses.isEmpty }
            bridge.managementStatuses.removeFirst().resume(
                returning: try json(#"{"operationId":"remove-project","state":"succeeded"}"#))
            receipt = try await recovery.value
        } else {
            receipt = try await model.workspaceRequest("workspace.removeProject", fields: [
                "operationId": "remove-project", "machine": "local", "projectId": "/repo", "confirm": true,
            ])
        }
        try check(receipt.state == "succeeded", "The daemon confirmed removal")
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/other"], "Removal immediately invalidates only the target")
        bridge.inventories.removeFirst().resume(returning: try json(both))
        _ = await flight.value
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/other"], "A stale reply cannot resurrect the target")

        bridge.holdInventory = false
        bridge.inventory = #"{"machines":[{"id":"local","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","projectListAuthoritative":false,"agents":[],"projects":[],"worktrees":[]}]}"#
        _ = await model.refresh()
        try check(model.machines.first?.registeredProjects?.map(\.id) == ["/other"], "An incomplete membership read keeps unrelated projects")
        bridge.inventory = #"{"machines":[{"id":"local","name":"Mac","online":true,"screenMayBeInexact":false,"complete":false,"metadataStatus":"partial","projectListAuthoritative":true,"agents":[],"projects":[],"worktrees":[]}]}"#
        _ = await model.refresh()
        try check(model.machines.first?.registeredProjects?.isEmpty == true, "An authoritative registry can evict a project even when other metadata is partial")
    }

    static func duplicateInventoryKeepsFirstScopedIdentity() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        let original = bridge.inventory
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
        bridge.inventory = String(decoding: try JSONSerialization.data(withJSONObject: root), as: UTF8.self)
        await model.refresh()
        try check(model.machines.count == 2, "Duplicate registry machine IDs must produce one first consistent machine")
        let first = model.machines.first { $0.id == "local" }!
        try check(first.name == "Mac" && first.agents.count == 1 && first.agents[0].name == "Agent", "Duplicate agent IDs must preserve first identity within each machine")
        try check(first.registeredProjects?.count == 1 && first.worktrees?.count == 1, "Project and worktree ForEach identities must be unique")
        try check(model.shortcuts.count == 2 && Set(model.shortcuts.map(\.id)).count == 2, "Cross-machine same agent IDs remain distinct without duplicate shortcut rows")
        let scope = model.shortcuts.first { $0.scope.machine == "local" }!.scope
        model.togglePin(scope)
        try check(model.pinnedShortcuts.count == 1 && model.recentShortcuts.count == 1, "Pin lookup must not trap or duplicate rows")
        let corruptPins = try JSONSerialization.data(withJSONObject: ["pins":[scope.storageKey,scope.storageKey],"interactions":[:],"hidden":[]])
        defaults.set(corruptPins, forKey: "pi.agentNavigation.v1")
        let restored = AgentControlModel(defaults: defaults)
        restored.transport(host: "host-a", connected: true, request: bridge.request)
        try await wait { !restored.machines.isEmpty }
        try check(restored.pinnedShortcuts.count == 1 && Set(restored.pinnedShortcuts.map(\.id)).count == 1, "Duplicate persisted pin keys cannot duplicate SwiftUI rows")
        restored.transport(host: "", connected: false)
    }
}

extension AgentControlScenarios {
    static func workspaceGrantToggleDoesNotInvalidatePrompt() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        let screen = model.screenToken, stream = model.streamId
        model.editDraft("Keep valid prompt confirmation", screen: screen); model.sendPrompt(screen: screen)
        try await wait { bridge.prompts.count == 1 }
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":false,"workspace":{"management":true}}"#))
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":true,"workspace":{"management":true}}"#))
        try check(model.streamId == stream && model.screenToken == screen, "Workspace-only grant changes must retain terminal attachment")
        bridge.prompts.removeFirst().resume(returning: try json(#"{"outcome":"confirmed"}"#))
        try await wait { model.composer.pending == nil }
        try check(model.composer.outcome == .confirmed && !model.composer.deliveryUncertain && model.draft.isEmpty, "Workspace-only toggle must not invalidate authoritative terminal confirmation")
        try check(model.recoveries.isEmpty && bridge.operations.filter { $0.0 == "agent.prompt" }.count == 1, "Confirmed prompt must not retain uncertainty or replay")
        try await wait { !model.loading }
        bridge.holdInventory = true
        let mutation = Task { try await model.workspaceRequest("workspace.rename", fields: ["operationId":"workspace-toggle-check"]) }
        try await wait { bridge.inventories.count == 1 }
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":false,"workspace":{"management":true}}"#))
        try model.receive(event(#"{"type":"permissions","terminals":"control","workspaceManagement":true,"workspace":{"management":true}}"#))
        bridge.holdInventory = false
        bridge.inventories.removeFirst().resume(returning: try json(bridge.inventory))
        do { _ = try await mutation.value; throw CheckFailure(errorDescription: "Management revoke and regrant must still fence the old mutation") }
        catch is AgentControlFailure {}
        try check(model.streamId == stream && model.composer.outcome == .confirmed, "Management fence must leave confirmed terminal state intact")
    }
}

extension AgentControlScenarios {
    static func heldWorkspaceSpawnReceiptPreservesDurableRecoveryAndNeverReplays() async throws {
        for succeeds in [true, false] {
            let (model, bridge, defaults, suite) = try await setup()
            defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
            var form = WorkspaceFormDraft()
            form.prompt = String(repeating: "a", count: 65536); form.agentType = "Custom.agent 日本語"
            let id = form.beginOperation()!
            let key = "fixture.workspaceSubmission"
            defaults.set(try JSONEncoder().encode(form), forKey: key)
            let operation = Task { try await model.workspaceRequest("workspace.spawn", fields: ["operationId":id,"machine":"local","projectId":"/repo","target":"root","agentType":form.agentType,"prompt":form.prompt]) }
            try await wait { bridge.launches.count == 1 }
            try check(form.state == "pending" && form.beginOperation() == nil, "Held launch must retain a single immutable operation identity")
            try check(bridge.operations.last(where: { $0.0 == "workspace.spawn" })?.1["prompt"] as? String == form.prompt, "Maximum launch prompt must remain intact while waiting for confirmed delivery")
            if succeeds {
                bridge.launches.removeFirst().resume(returning: try json("{\"operationId\":\"\(id)\",\"state\":\"succeeded\"}"))
                let result = try await operation.value
                try check(result.operationId == id && result.state == "succeeded", "Held launch receipt must be accepted after confirmed delivery")
                form.state = result.state
            } else {
                model.transport(host: "host-a", connected: false)
                bridge.launches.removeFirst().resume(throwing: AgentControlFailure(message: "No launch acknowledgement; committed outcome unknown"))
                do { _ = try await operation.value; throw CheckFailure(errorDescription: "Interrupted launch must not report success") }
                catch is AgentControlFailure { form.markUncertain("No acknowledgement; inspect workspace before a separate launch") }
            }
            defaults.set(try JSONEncoder().encode(form), forKey: key)
            var restored = try JSONDecoder().decode(WorkspaceFormDraft.self, from: defaults.data(forKey: key)!)
            try check(restored.operationId == id && restored.prompt == form.prompt && restored.beginOperation() == nil, "Relaunch must keep the original form and refuse implicit replay even after uncertainty")
            try check(restored.state == (succeeds ? "succeeded" : "uncertain"), "Outcome must remain explicit in durable launch recovery")
            model.transport(host: "host-a", connected: true, request: bridge.request)
            try await wait { !model.machines.isEmpty }
            try check(bridge.operations.filter { $0.0 == "workspace.spawn" }.count == 1, "Reconnect must never redispatch a launch")
        }
    }

    static func attachmentsUploadInChunksAndAddPathsToTheDraft() async throws {
        let (model, bridge, defaults, suite) = try await setup()
        defer { model.transport(host: "", connected: false); defaults.removePersistentDomain(forName: suite) }
        try await open(model, bridge); try finishOpen(bridge)
        try await wait { model.streamId != nil }
        model.editDraft("Look at", screen: model.screenToken)
        let photo = AgentAttachment(name: "Photo.jpg", data: Data(repeating: 7, count: AgentAttachment.chunkBytes + 5))
        model.attach([photo, AgentAttachment(name: "it's.txt", data: Data("hi".utf8))], screen: model.screenToken)
        try await wait { model.attachState == .idle }
        let chunks = bridge.operations.filter { $0.0 == "agent.attach" }.map(\.1)
        try check(chunks.count == 3, "A file larger than one chunk is sent in order, then the next file")
        try check(chunks.map { $0["offset"] as? Int } == [0, AgentAttachment.chunkBytes, 0], "Offsets count bytes already sent")
        try check(chunks.map { $0["done"] as? Bool } == [false, true, true], "Only each file's last chunk is done")
        try check(chunks[0]["uploadId"] as? String == chunks[1]["uploadId"] as? String
            && chunks[1]["uploadId"] as? String != chunks[2]["uploadId"] as? String, "Each file is its own upload")
        let first = "'/home/u/.pu/attachments/\(chunks[0]["uploadId"] as? String ?? "")/Photo.jpg'"
        let second = "'/home/u/.pu/attachments/\(chunks[2]["uploadId"] as? String ?? "")/it'\\''s.txt'"
        try check(model.draft == "Look at \(first) \(second) ", "Paths join the draft, shell-quoted, ready for more text")
        try check(!bridge.operations.contains { $0.0 == "agent.prompt" || $0.0 == "terminal.raw" }, "Attaching never sends or types")

        bridge.failAttach = true
        model.attach([photo], screen: model.screenToken)
        try await wait { model.attachState != .idle && model.attachState != .uploading("Attaching Photo.jpg…") }
        try check(model.attachState == .failed("Agent daemon does not support attachments"), "A refused upload explains why")
        model.dismissAttachError()
        let large = AgentAttachment(name: "big.mov", data: Data(count: AgentAttachment.maxBytes + 1))
        let sent = bridge.operations.count
        model.attach([large], screen: model.screenToken)
        try check(model.attachState == .failed("big.mov is larger than 20 MB.") && bridge.operations.count == sent,
            "An oversized file is refused before anything is sent")
    }
}
