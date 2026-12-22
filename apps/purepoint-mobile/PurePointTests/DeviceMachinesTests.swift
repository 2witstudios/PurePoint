import XCTest
@testable import PurePoint

/// The agent model's requests as each machine's daemon gets them, and its answers as the model
/// reads them.
final class DeviceMachinesTests: XCTestCase {
    private typealias Frame = [String: Any]
    private let studio = ScriptedMachine(), laptop = ScriptedMachine()
    private let root = "/repo"

    private var machines: DeviceMachines {
        let (studio, laptop) = (studio, laptop)
        return DeviceMachines(sessionMachine: "studio", roster: MachineRoster([.init(id: "studio", name: "Studio"), .init(id: "laptop", name: "Laptop")])) {
            ($0 == "laptop" ? laptop : studio).daemon.client($0)
        }
    }

    private static let grants: Frame = [
        "type": "device_grants", "terminals": "control", "machine_terminals": "control", "workspace_management": true, "machine_home": false, "push": true,
    ]
    private static func error(_ code: String, _ message: String) -> Frame { ["type": "error", "code": code, "message": message] }

    private static func agent(_ id: String, worktree: String? = nil, phase: String) -> Frame {
        var agent: Frame = ["id": id, "name": id, "agent_type": "claude", "state": "running", "project_root": "/repo", "cwd": "/repo",
                            "screen_aware": true, "phase": phase]
        agent["worktree_id"] = worktree
        return agent
    }
    private static let worktree: Frame = [
        "project_root": "/repo", "id": "wt-1", "name": "task", "path": "/repo/.pu/wt-1", "branch": "pu/task", "status": "active", "agent_ids": ["ag-2"],
    ]

    /// A machine with one project: `ag-1` in it, and `ag-2` in its worktree `wt-1`.
    private func serve(_ machine: ScriptedMachine, phase: String = "input_ready") {
        machine.always("health", #"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":24,"agent_count":2}"#)
        machine.always("device_grants") { _ in [Self.grants] }
        machine.always("inventory") { request in
            let kind = request["kind"] as? String
            var report: Frame = ["type": "inventory", "complete": true]
            report["project_root"] = request["project_root"]
            report["projects"] = [["project_root": "/repo", "name": "repo", "available": true] as Frame]
            if kind == "agents" { report["agents"] = [Self.agent("ag-1", phase: phase), Self.agent("ag-2", worktree: "wt-1", phase: phase)] }
            if kind == "worktrees" { report["worktrees"] = [Self.worktree] }
            return [report]
        }
        machine.always("get_config", #"{"type":"config_report","default_agent":"claude","terminal_available":true,"agents":[{"id":"claude","name":"Claude","command":"claude","resolved_launch_args":[],"interactive":true,"available":true},{"id":"codex","name":"Codex","command":"codex","resolved_launch_args":[],"interactive":true,"available":false}]}"#)
        machine.always("list_agent_defs", """
            {"type":"agent_def_list","agent_defs":[
              {"name":"review","agent_type":"claude","inline_prompt":"Review this","tags":[],"scope":"local","available_in_command_dialog":true},
              {"name":"scripted","agent_type":"claude","inline_prompt":"x","command":"make","tags":[],"scope":"local","available_in_command_dialog":true},
              {"name":"absent","agent_type":"codex","inline_prompt":"x","tags":[],"scope":"local","available_in_command_dialog":true}]}
            """)
        machine.always("fs_read") { _ in [Self.error("not_found", "No such file")] }
        machine.always("fs_stat", #"{"type":"fs_stat_result","path":"p","exists":false,"is_dir":false,"size":0,"modified_ms":0,"supports_exclusive_create":true}"#)
        machine.always("fs_write", #"{"type":"fs_write_result","path":"p","size":1,"modified_ms":9}"#)
        machine.always("spawn", #"{"type":"spawn_result","agent_id":"ag-new","worktree_id":null,"status":"running"}"#)
        machine.always("input", #"{"type":"ok"}"#)
    }

    private func layout(_ workspaces: [Frame], modifiedMs: Int = 5) -> Frame {
        let data = try! JSONSerialization.data(withJSONObject: ["version": 4, "workspaces": workspaces] as Frame)
        return ["type": "fs_read_result", "path": "p", "data_base64": data.base64EncodedString(), "size": data.count, "modified_ms": modifiedMs, "truncated": false]
    }
    private func workspace(_ agent: String) -> Frame {
        ["id": "ws-\(agent)", "focusedLeafId": 0, "nextLeafId": 1, "nextSurfaceId": 1,
         "tree": ["type": "leaf", "leafId": 0, "activeTabId": 0, "tabs": [["id": 0, "kind": "agent", "agentId": agent] as Frame]] as Frame]
    }
    private func written(_ request: Frame) throws -> [Frame] {
        let data = try XCTUnwrap(Data(base64Encoded: XCTUnwrap(request["data_base64"] as? String)))
        return try XCTUnwrap((JSONSerialization.jsonObject(with: data) as? Frame)?["workspaces"] as? [Frame])
    }
    private func perform(_ action: WorkspaceRequest.Action) async -> WorkspaceOperation {
        await machines.perform(WorkspaceRequest(id: UUID().uuidString, machine: "studio", project: root, action: action))
    }

    // MARK: Reading

    func testGivenTwoMachinesEachShouldBeReadFromItsOwnDaemon() async throws {
        serve(studio)
        serve(laptop)
        studio.always("fs_read") { [layout = layout([workspace("ag-1")])] _ in [layout] }
        let read = try await machines.inventory().machines
        XCTAssertEqual(read.map(\.id), ["studio", "laptop"], "in the roster's order")
        XCTAssertTrue(read.allSatisfy { $0.online && $0.complete && $0.protocolVersion == 24 && $0.grants?.permission == .control })
        XCTAssertEqual(read[0].agents.map(\.id), ["ag-1", "ag-2"])
        XCTAssertEqual(read[0].registeredProjects?.map(\.id), [root])
        XCTAssertEqual(read[0].registeredProjects?.first?.workspaces?.map(\.id), ["ws-ag-1"])
        XCTAssertEqual(read[0].worktrees?.map(\.id), ["wt-1"])
        XCTAssertEqual(studio.requests("fs_read").first?["path"] as? String, "/repo/.pu/workspaces.json")
    }

    /// A saved browser tab outlives its browser; only one the daemon still has open is shown.
    func testGivenSavedBrowserTabsOnlyTheOpenOnesShouldBeListed() async throws {
        serve(studio)
        func browser(_ id: String, _ tab: String) -> Frame {
            var saved = workspace("ag-gone")
            saved["id"] = id
            saved["tree"] = ["type": "leaf", "leafId": 0, "activeTabId": 0,
                             "tabs": [["id": 0, "kind": "browser", "browserTab": tab] as Frame]] as Frame
            return saved
        }
        studio.always("fs_read") { [layout = layout([browser("ws-dead", "T-1"), browser("ws-live", "T-2")])] _ in [layout] }
        studio.always("browser", #"{"type":"browser_tabs","tabs":[{"tab_id":"T-2","url":"http://localhost:3000","title":"","loading":false,"driver":"agent","can_go_back":false,"can_go_forward":false,"width":1280,"height":800}]}"#)
        func rows() async throws -> [String] {
            let machine = try await machines.inventory().machines[0]
            let saved = machine.registeredProjects?.first?.workspaces
            return WorkspaceSidebarRow.rows(saved: saved, agents: [], worktrees: ["wt-1"])[nil]?.map(\.id) ?? []
        }
        let open = try await rows()
        XCTAssertEqual(open, ["ws-live"])
        XCTAssertEqual((studio.requests("browser").first?["op"] as? Frame)?["action"] as? String, "list")

        // Listing is a read, so a View device asks too.
        studio.always("device_grants") { _ in
            [["type": "device_grants", "terminals": "view", "machine_terminals": "off", "workspace_management": false, "machine_home": false, "push": false]]
        }
        let viewed = try await rows()
        XCTAssertEqual(viewed, ["ws-live"])

        // Refused (an older daemon allows it only with Control): the saved tabs stay.
        studio.always("browser") { _ in [Self.error("not_granted", "not granted")] }
        let refused = try await rows()
        XCTAssertEqual(refused, ["ws-dead", "ws-live"])
    }

    func testGivenAMachineThatDoesNotAnswerOnlyItShouldBeOffline() async throws {
        serve(studio)
        laptop.always("health") { _ in [Self.error("PEER_UNREACHABLE", "Laptop can't be reached")] }
        laptop.always("device_grants") { _ in [Self.error("PEER_UNREACHABLE", "Laptop can't be reached")] }
        let read = try await machines.inventory().machines
        XCTAssertEqual(read.map(\.online), [true, false])
        XCTAssertTrue(read[1].error?.contains("Can't reach") == true)
        XCTAssertTrue(laptop.requests("inventory").isEmpty)
    }

    func testGivenNoGrantNothingOfTheMachineShouldBeAsked() async throws {
        serve(studio)
        serve(laptop)
        laptop.always("device_grants") { _ in
            [["type": "device_grants", "terminals": "off", "machine_terminals": "off", "workspace_management": false, "machine_home": false, "push": false]]
        }
        let read = try await machines.inventory().machines
        XCTAssertTrue(read[1].online && read[1].complete)
        XCTAssertEqual(read[1].agents.count, 0)
        XCTAssertEqual(Set(laptop.kinds), ["health", "device_grants"])
    }

    func testGivenABusyMachineTheRequestShouldBeAskedAgain() async throws {
        serve(studio)
        studio.fail("device_grants", "32 streams", code: "PEER_BUSY")
        let grants = try await machines.grants()
        XCTAssertEqual(grants.permission, .control)
        XCTAssertEqual(studio.kinds, ["device_grants", "device_grants"])
    }

    func testGivenACatalogItShouldOfferOnlyWhatThisDeviceCanStart() async throws {
        serve(studio)
        let catalog = try await machines.catalog(machine: "studio", project: root, home: false)
        XCTAssertEqual(catalog.agents.map(\.id), ["claude", "codex"])
        XCTAssertEqual(catalog.agents.map(\.available), [true, false])
        XCTAssertEqual(catalog.presets.map(\.name), ["review"], "no command presets, nor those of an agent that isn't there")
        XCTAssertTrue(catalog.complete && catalog.terminalAvailable)
    }

    // MARK: Changes

    func testGivenALaunchInAPaneItShouldStartThereAndBeSaved() async throws {
        serve(studio)
        studio.always("fs_read") { [layout = layout([workspace("ag-1")])] _ in [layout] }
        let result = await perform(.spawn(
            agentType: "claude", preset: "review", worktree: nil,
            placement: .init(workspaceId: "ws-ag-1", anchorAgentId: "ag-1", leafId: 0, action: .tab)))
        XCTAssertEqual(result.state, "succeeded", result.message ?? "")
        XCTAssertNil(result.message)
        XCTAssertEqual(result.detail?.agentId, "ag-new")
        let spawn = try XCTUnwrap(studio.requests("spawn").first)
        XCTAssertEqual(spawn["prompt"] as? String, "Review this", "the preset's prompt, from the machine")
        XCTAssertEqual(spawn["agent"] as? String, "claude")
        XCTAssertEqual(spawn["root"] as? Bool, true)
        let write = try XCTUnwrap(studio.requests("fs_write").first)
        XCTAssertEqual(write["expected_modified_ms"] as? Int, 5)
        let tree = try XCTUnwrap(written(write)[0]["tree"] as? Frame)
        XCTAssertEqual((tree["tabs"] as? [Frame])?.compactMap { $0["agentId"] as? String }, ["ag-1", "ag-new"])
    }

    func testGivenTheDesktopWroteFirstThePlacementShouldBeMadeAgainOnItsLayout() async throws {
        serve(studio)
        studio.always("fs_read") { [layout = layout([workspace("ag-1")])] _ in [layout] }
        studio.fail("fs_write", "changed", code: "conflict")
        let result = await perform(.terminal(
            worktree: nil, placement: .init(workspaceId: "ws-ag-1", anchorAgentId: "ag-1", leafId: 0, action: .splitBelow)))
        XCTAssertEqual(result.state, "succeeded")
        XCTAssertNil(result.message)
        XCTAssertEqual(studio.requests("fs_write").count, 2)
        XCTAssertEqual(studio.requests("spawn").count, 1, "the agent starts once")
    }

    func testGivenNoSavedLayoutTheFirstWriteShouldNotReplaceAnyoneElses() async throws {
        serve(studio)
        let result = await perform(.terminal(
            worktree: nil, placement: .init(workspaceId: "ws-ag-1", anchorAgentId: "ag-1", leafId: 0, action: .tab)))
        XCTAssertEqual(result.state, "succeeded")
        XCTAssertNil(result.message)
        XCTAssertEqual(studio.requests("fs_write").first?["expected_modified_ms"] as? Int, -1)
        XCTAssertEqual(studio.requests("fs_stat").count, 1)
    }

    func testGivenAChangeRefusedBeforeItRanItShouldFailAndALostAnswerBeUncertain() async throws {
        serve(studio)
        studio.fail("rename", "Not granted", code: "not_granted")
        let refused = await perform(.rename(agent: "ag-1", name: "new"))
        XCTAssertEqual(refused.state, "failed")
        XCTAssertTrue(refused.message?.contains("needs a grant") == true, "the code's own words")
        studio.fail("rename", "The daemon is stopping", code: "SHUTDOWN")
        let lost = await perform(.rename(agent: "ag-1", name: "new"))
        XCTAssertEqual(lost.state, "uncertain")
        XCTAssertTrue(lost.message?.contains("may still have been made") == true)
    }

    func testGivenAnAgentOfAnotherProjectNothingShouldBeSent() async throws {
        serve(studio)
        for action in [WorkspaceRequest.Action.stop(agent: "ag-9"), .rename(agent: "ag-9", name: "x"), .removeWorktreeLocal(worktree: "wt-9")] {
            let result = await perform(action)
            XCTAssertEqual(result.state, "failed")
        }
        XCTAssertEqual(Set(studio.kinds), ["inventory"])
    }

    func testGivenAFailedFetchTheLocalTipShouldBeOffered() async throws {
        serve(studio)
        studio.next("create_worktree", #"{"type":"worktree_fetch_failed","project_root":"/repo","base":"main","reason":"offline","local_tip":"abc123"}"#)
        let failed = await perform(.createWorktree(name: "x", parent: nil, base: .fetched))
        XCTAssertEqual(failed.state, "failed")
        XCTAssertEqual(failed.detail?.fetchFailed, .init(base: "main", reason: "offline", localTip: "abc123"))
        studio.next("create_worktree", #"{"type":"create_worktree_result","worktree_id":"wt-2"}"#)
        let made = await perform(.createWorktree(name: "x", parent: nil, base: .localTip))
        XCTAssertEqual(made.detail?.worktreeId, "wt-2")
        let asked = studio.requests("create_worktree")
        XCTAssertEqual(asked.map { $0["fetch_base"] as? Bool }, [true, nil])
        XCTAssertEqual(asked.map { $0["allow_local_base"] as? Bool }, [nil, true])
    }

    // MARK: Agents

    func testGivenAPromptItsOutcomeShouldSayWhatTheAgentDid() async throws {
        serve(studio)
        let sent = try await machines.prompt(machine: "studio", agent: "ag-1", text: "hello")
        XCTAssertEqual(sent.outcome, .confirmed)
        let input = try XCTUnwrap(studio.requests("input").first)
        XCTAssertEqual(input["submit"] as? Bool, true)
        XCTAssertEqual(input["agent_id"] as? String, "ag-1")
        for (code, outcome) in [("DELIVERY_UNCONFIRMED", AgentPromptOutcome.sent), ("DELIVERY_UNKNOWN", .failed), ("not_granted", .blocked), ("AGENT_BUSY", .failed)] {
            studio.fail("input", "why", code: code)
            let result = try await machines.prompt(machine: "studio", agent: "ag-1", text: "hello")
            XCTAssertEqual(result.outcome, outcome, code)
        }
        studio.forget()
        for text in ["", " \n", String(repeating: "x", count: 65_537)] {
            let result = try await machines.prompt(machine: "studio", agent: "ag-1", text: text)
            XCTAssertEqual(result.outcome, .blocked)
        }
        XCTAssertEqual(studio.kinds, [])
    }

    func testGivenAnAgentThatIsNotReadyItsPromptShouldNotBeSent() async throws {
        serve(studio, phase: "dialog")
        let result = try await machines.prompt(machine: "studio", agent: "ag-1", text: "hello")
        XCTAssertEqual(result.outcome, .blocked)
        XCTAssertTrue(result.reason?.contains("waiting on a prompt") == true)
        XCTAssertTrue(studio.requests("input").isEmpty)
    }

    func testGivenATerminalItShouldStreamInOrderAndTakeInputOnItsOwnConnection() async throws {
        serve(studio)
        studio.next("attach", #"{"type":"pty_size","cols":80,"rows":24,"driver":"other"}"#,
                    #"{"type":"output","agent_id":"ag-1","data":"6869"}"#, #"{"type":"resync"}"#)
        studio.always("claim_size") { _ in nil }
        studio.always("input") { _ in nil }
        let terminal = try await machines.openTerminal(machine: "studio", agent: "ag-1")
        var events: [String] = []
        for _ in 0..<3 {
            switch await terminal.next() {
            case let .size(cols, rows)?: events.append("\(cols)x\(rows)")
            case let .output(data)?: events.append(String(decoding: data, as: UTF8.self))
            case .reset?: events.append("reset")
            case let other: XCTFail("\(String(describing: other))")
            }
        }
        XCTAssertEqual(events, ["80x24", "hi", "reset"])
        try await terminal.claim(cols: 40, rows: 60)
        try await terminal.input(Data("x".utf8))
        XCTAssertEqual(studio.kinds, ["attach", "claim_size", "input"])
        studio.push("attach", #"{"type":"error","code":"AGENT_NOT_FOUND","message":"It ended"}"#)
        guard case .closed("It ended")? = await terminal.next() else { return XCTFail("not closed") }
        let after = await terminal.next()
        XCTAssertNil(after)
        XCTAssertTrue(studio.streams("attach").isEmpty, "its connection closed")
    }

    /// A device has 32 connections on its session; the tree's refresh must leave most of them free.
    func testGivenManyProjectsTheirLayoutsShouldBeReadAFewAtATimeOverAllMachines() async throws {
        let roots = (0..<30).map { "/repo\($0)" }
        for machine in [studio, laptop] {
            serve(machine)
            machine.always("inventory") { request in
                var report: Frame = ["type": "inventory", "complete": true]
                report["project_root"] = request["project_root"]
                report["projects"] = roots.map { ["project_root": $0, "name": $0, "available": true] as Frame }
                return [report]
            }
            machine.always("fs_read") { _ in nil }
        }
        let service = machines
        let reading = Task { try await service.inventory() }
        func open() -> [ScriptedDaemon.Connection] { studio.streams("fs_read") + laptop.streams("fs_read") }
        func asked() -> Int { studio.requests("fs_read").count + laptop.requests("fs_read").count }
        var most = 0
        for _ in 0..<2000 where asked() < 60 || !open().isEmpty {
            // Long enough for more to be asked, were they allowed.
            if most == 0, open().count == DeviceMachines.layoutReads { try await Task.sleep(for: .milliseconds(100)) }
            let now = open()
            most = max(most, now.count)
            if now.count == DeviceMachines.layoutReads || asked() == 60 {
                now.forEach { $0.reply(Self.error("not_found", "No such file")) }
            }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertEqual(asked(), 60, "every project's layout is still read")
        XCTAssertEqual(most, DeviceMachines.layoutReads)
        let inventory = try await reading.value
        XCTAssertEqual(inventory.machines.map(\.online), [true, true])
    }

    func testGivenARefusedTerminalItShouldSayWhyAndCloseItsConnection() async throws {
        studio.fail("attach", "Not granted", code: "not_granted")
        do {
            _ = try await machines.openTerminal(machine: "studio", agent: "ag-1")
            XCTFail("refused")
        } catch let error as AgentControlFailure {
            XCTAssertEqual(error.code, "not_granted")
        }
        XCTAssertTrue(studio.streams("attach").isEmpty)
    }
}
