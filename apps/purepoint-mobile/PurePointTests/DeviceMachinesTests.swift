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

    /// Every machine's answer, in the roster's order.
    private func inventory() async throws -> [AgentMachine] {
        var found: [String: AgentMachine] = [:]
        for try await machine in machines.inventory(skipping: []) { found[machine.id] = machine }
        return ["studio", "laptop"].compactMap { found[$0] }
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
        machine.always("health", #"{"type":"health_report","pid":1,"uptime_seconds":2,"protocol_version":\#(DaemonProtocol.version),"agent_count":2}"#)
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
              {"name":"review","agent_type":"claude","inline_prompt":"Review this","tags":[],"scope":"local","available_in_command_dialog":true,"role":"reviewer"},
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
        let read = try await inventory()
        XCTAssertEqual(read.map(\.id), ["studio", "laptop"])
        XCTAssertTrue(read.allSatisfy { $0.online && $0.complete && $0.protocolVersion == DaemonProtocol.version && $0.grants?.permission == .control })
        XCTAssertEqual(read[0].agents.map(\.id), ["ag-1", "ag-2"])
        XCTAssertEqual(read[0].registeredProjects?.map(\.id), [root])
        XCTAssertEqual(read[0].registeredProjects?.first?.workspaces?.map(\.id), ["ws-ag-1"])
        XCTAssertEqual(read[0].worktrees?.map(\.id), ["wt-1"])
        XCTAssertEqual(studio.requests("fs_read").first?["path"] as? String, "/repo/.pu/workspaces.json")
    }

    /// A saved browser tab outlives its browser, and opening it brings its page back.
    func testGivenABrowserThatStoppedItsWorkspaceShouldStillBeListed() async throws {
        serve(studio)
        studio.always("fs_read") { [layout = layout([browserWorkspace("T-1")])] _ in [layout] }
        let saved = try await inventory()[0].registeredProjects?.first?.workspaces
        let rows = WorkspaceSidebarRow.rows(saved: saved, agents: [], worktrees: [])[nil]
        XCTAssertEqual(rows?.map(\.id), ["ws-web"])
        XCTAssertEqual(rows?.first?.browserTabs, ["T-1"])
        XCTAssertTrue(studio.requests("browser").isEmpty)
    }

    func testGivenAMachineThatDoesNotAnswerOnlyItShouldBeOffline() async throws {
        serve(studio)
        laptop.always("health") { _ in [Self.error("PEER_UNREACHABLE", "Laptop can't be reached")] }
        laptop.always("device_grants") { _ in [Self.error("PEER_UNREACHABLE", "Laptop can't be reached")] }
        let read = try await inventory()
        XCTAssertEqual(read.map(\.online), [true, false])
        XCTAssertTrue(read[1].error?.contains("Can't reach") == true)
        XCTAssertTrue(laptop.requests("inventory").isEmpty)
    }

    func testGivenAProjectThatCannotBeReadOnlyItsWorktreesShouldBeUnknown() async throws {
        serve(studio)
        studio.always("inventory") { request in
            var report: Frame = ["type": "inventory", "complete": false]
            report["projects"] = [
                ["project_root": "/repo", "name": "repo", "available": true] as Frame,
                ["project_root": "/broken", "name": "broken", "available": false, "error": "not initialized"] as Frame,
            ]
            if request["kind"] as? String == "worktrees" { report["worktrees"] = [Self.worktree] }
            return [report]
        }
        let partial = try await inventory()[0]
        XCTAssertEqual(partial.metadataStatus, "partial")
        XCTAssertEqual(partial.worktreesRead, ["/repo"])

        studio.always("inventory") { request in
            if request["kind"] as? String == "worktrees" { return [Self.error("IO_ERROR", "failed")] }
            return [["type": "inventory", "complete": true, "projects": [["project_root": "/repo", "name": "repo", "available": true] as Frame]] as Frame]
        }
        let failed = try await inventory()[0]
        XCTAssertEqual(failed.worktreesRead, [])
    }

    func testGivenAMachineThatHangsTheOthersShouldAnswerFirst() async throws {
        serve(studio)
        laptop.always("health") { _ in nil }
        laptop.always("device_grants") { _ in nil }
        var answers = machines.inventory(skipping: []).makeAsyncIterator()
        let first = try await answers.next()
        XCTAssertEqual(first?.id, "studio")
        XCTAssertEqual(first?.agents.map(\.id), ["ag-1", "ag-2"])
    }

    func testGivenAMachineToSkipItShouldNotBeAsked() async throws {
        serve(studio)
        serve(laptop)
        var read: [String] = []
        for try await machine in machines.inventory(skipping: ["laptop"]) { read.append(machine.id) }
        XCTAssertEqual(read, ["studio"])
        XCTAssertEqual(laptop.kinds, [])
    }

    func testGivenNoGrantNothingOfTheMachineShouldBeAsked() async throws {
        serve(studio)
        serve(laptop)
        laptop.always("device_grants") { _ in
            [["type": "device_grants", "terminals": "off", "machine_terminals": "off", "workspace_management": false, "machine_home": false, "push": false]]
        }
        let read = try await inventory()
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
        XCTAssertEqual(spawn["role"] as? String, "reviewer", "left out, it would start in Full")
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

    func testGivenAConversionWhoseReplyWasDroppedItShouldBeUncertain() async throws {
        serve(studio)
        studio.fail("migrate_worktrees", "this went through; only its reply is missing", code: "REPLY_DROPPED")
        let dropped = await perform(.migrateWorktrees(apply: true))
        XCTAssertEqual(dropped.state, "uncertain")
        studio.fail("migrate_worktrees", "a worktree has changes", code: "CONFLICT")
        let refused = await perform(.migrateWorktrees(apply: true))
        XCTAssertEqual(refused.state, "failed")
    }

    /// The other machine may have made the change: it says so, and is never sent again by itself.
    func testGivenAChangeWhoseAnswerWasLostItShouldBeUncertainAndSentOnce() async throws {
        serve(studio)
        for (kind, action) in [
            ("rename", WorkspaceRequest.Action.rename(agent: "ag-1", name: "new")), ("migrate_worktrees", .migrateWorktrees(apply: true)),
        ] {
            studio.fail(kind, "lost", code: "ANSWER_LOST")
            let result = await perform(action)
            XCTAssertEqual(result.state, "uncertain", kind)
            XCTAssertEqual(result.message?.contains("may still have been made"), false, "the code's own words say it")
            XCTAssertEqual(studio.kinds.filter { $0 == kind }.count, 1, kind)
        }
    }

    func testGivenAnAgentOfAnotherProjectNothingShouldBeSent() async throws {
        serve(studio)
        for action in [WorkspaceRequest.Action.stop(agent: "ag-9"), .rename(agent: "ag-9", name: "x")] {
            let result = await perform(action)
            XCTAssertEqual(result.state, "failed")
        }
        XCTAssertEqual(Set(studio.kinds), ["inventory"])
    }

    func testGivenAWorktreeAlreadyRemovedElsewhereRemovingItShouldSucceed() async throws {
        serve(studio)
        // Gone before the tap, so nothing is sent.
        let gone = await perform(.removeWorktreeLocal(worktree: "wt-9"))
        XCTAssertEqual(gone.state, "succeeded")
        XCTAssertEqual(Set(studio.kinds), ["inventory"])
        // Gone between the check and the request.
        studio.fail("delete_worktree_local", "worktree wt-1 not found", code: "WORKTREE_NOT_FOUND")
        let raced = await perform(.removeWorktreeLocal(worktree: "wt-1"))
        XCTAssertEqual(raced.state, "succeeded")
        XCTAssertNil(raced.message)
        studio.fail("delete_worktree_local", "it has nested worktrees", code: "CONFLICT")
        let refused = await perform(.removeWorktreeLocal(worktree: "wt-1"))
        XCTAssertNotEqual(refused.state, "succeeded")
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

    // MARK: Browser tabs

    private static let page = "http://localhost:3000/"
    private let place = BrowserPlace(machine: "studio", project: "/repo", workspace: "ws-web", surface: 0)

    private func browserWorkspace(_ tab: String) -> Frame {
        ["id": "ws-web", "focusedLeafId": 0, "nextLeafId": 1, "nextSurfaceId": 1,
         "tree": ["type": "leaf", "leafId": 0, "activeTabId": 0,
                  "tabs": [["id": 0, "kind": "browser", "browserTab": tab, "url": Self.page, "openedBy": "ag-1"] as Frame]] as Frame]
    }

    /// The studio's browser and its project's saved layout.
    private final class Browser: @unchecked Sendable {
        private let lock = NSLock()
        private var _open: [String] = [], _data = Data(), _modified = 5, _made = 0
        /// Runs while the machine opens a tab.
        var opening: (() -> Void)?
        var open: [String] { get { lock.withLock { _open } } set { lock.withLock { _open = newValue } } }
        var modified: Int { lock.withLock { _modified } }
        var data: Data { lock.withLock { _data } }
        func write(_ data: Data) { lock.withLock { _data = data; _modified += 1 } }
        func make() -> String { lock.withLock { _made += 1; _open.append("T-new-\(_made)"); return "T-new-\(_made)" } }
        /// The daemon tab the layout names.
        var saved: String? {
            let document = try? JSONSerialization.jsonObject(with: data) as? Frame
            let tree = (document?["workspaces"] as? [Frame])?.first?["tree"] as? Frame
            return (tree?["tabs"] as? [Frame])?.first?["browserTab"] as? String
        }
        static func info(_ id: String) -> Frame {
            // A tab an agent opened for itself says so.
            let opener: Frame = id.hasPrefix("T-agent") ? ["opener": "ag-1"] : [:]
            return ["tab_id": id, "url": page, "title": "", "loading": false, "driver": "agent", "can_go_back": false,
             "can_go_forward": false, "width": 1280, "height": 800].merging(opener) { $1 }
        }
    }

    private func layoutData(_ tab: String) -> Data {
        try! JSONSerialization.data(withJSONObject: ["version": 4, "workspaces": [browserWorkspace(tab)]] as Frame)
    }

    /// The studio after its browser stopped: the layout still names `T-old`, which is gone.
    private func serveBrowser(terminals: String = "control", manage: Bool = true) -> Browser {
        serve(studio)
        let browser = Browser()
        browser.write(layoutData("T-old"))
        studio.always("device_grants") { _ in
            [["type": "device_grants", "terminals": terminals, "machine_terminals": terminals, "workspace_management": manage, "machine_home": false, "push": false]]
        }
        studio.always("fs_read") { _ in
            [["type": "fs_read_result", "path": "p", "data_base64": browser.data.base64EncodedString(), "size": browser.data.count,
              "modified_ms": browser.modified, "truncated": false]]
        }
        studio.always("fs_write") { request in
            guard request["expected_modified_ms"] as? Int == browser.modified else { return [Self.error("conflict", "changed")] }
            browser.write(Data(base64Encoded: request["data_base64"] as! String)!)
            return [["type": "fs_write_result", "path": "p", "size": 1, "modified_ms": browser.modified]]
        }
        studio.always("browser_attach") { request in
            let id = request["tab_id"] as? String ?? ""
            return browser.open.contains(id) ? [["type": "browser_attached", "tab": Browser.info(id)]]
                : [Self.error("BROWSER_TAB_NOT_FOUND", "no tab \(id)")]
        }
        studio.always("browser") { request in
            let op = request["op"] as? Frame
            switch op?["action"] as? String {
            case "list": return [["type": "browser_tabs", "tabs": browser.open.map(Browser.info)]]
            case "open":
                browser.opening?()
                return [["type": "browser_tab", "tab": Browser.info(browser.make())]]
            case "close":
                browser.open.removeAll { $0 == op?["tab_id"] as? String }
                return [["type": "ok"]]
            default: return [["type": "ok"]]
            }
        }
        return browser
    }

    private func ops(_ action: String) -> [Frame] {
        studio.requests("browser").compactMap { $0["op"] as? Frame }.filter { $0["action"] as? String == action }
    }

    private func eventually(_ what: String, _ met: @MainActor () -> Bool) async throws {
        for _ in 0..<500 {
            if await met() { return }
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTFail("Timed out waiting for \(what)")
        throw CancellationError()
    }

    @MainActor private func model() async throws -> AgentControlModel {
        let suite = "browser-tabs-" + UUID().uuidString
        let model = AgentControlModel(defaults: try XCTUnwrap(UserDefaults(suiteName: suite)))
        model.transport(host: "mesh", connected: true, service: machines)
        try await eventually("the machines") { model.machines.contains { $0.id == "studio" && $0.online } }
        addTeardownBlock { @MainActor in
            model.transport(host: "", connected: false)
            UserDefaults().removePersistentDomain(forName: suite)
        }
        return model
    }

    /// Visits the browser tab as its screen does, and leaves once it settled.
    @MainActor private func visit(_ model: AgentControlModel, _ tab: String) async throws -> PhoneBrowserSession {
        let session = PhoneBrowserSession(model: model, place: place, tabId: tab)
        session.start()
        try await eventually("the page or why not") { session.phase != .opening }
        return session
    }

    @MainActor func testGivenATabThatIsGoneItShouldReopenOnItsPageAndBeSaved() async throws {
        let browser = serveBrowser()
        let session = try await visit(model(), "T-old")
        XCTAssertEqual(session.phase, .live)
        XCTAssertTrue(session.hasPage)
        XCTAssertEqual(session.tabId, "T-new-1")
        XCTAssertEqual(ops("open").map { $0["url"] as? String }, [Self.page])
        XCTAssertEqual(browser.saved, "T-new-1")
        let write = try XCTUnwrap(studio.requests("fs_write").first)
        let tab = try XCTUnwrap(((written(write)[0]["tree"] as? Frame)?["tabs"] as? [Frame])?.first)
        XCTAssertEqual(tab["url"] as? String, Self.page)
        XCTAssertEqual(tab["openedBy"] as? String, "ag-1", "what the phone doesn't know stays")

        // The layout naming it is not another tab to go to.
        let attached = studio.requests("browser_attach").count
        session.follow("T-new-1")
        XCTAssertEqual(session.phase, .live)
        XCTAssertEqual(studio.requests("browser_attach").count, attached)

        // Reopen, after the browser stopped again.
        browser.open = []
        studio.push("browser_attach", #"{"type":"browser_tab_closed","tab_id":"T-new-1"}"#)
        try await eventually("the tab to close") { session.phase == .closed("Browser tab closed.") }
        XCTAssertFalse(session.hasPage, "nobody drives a page that isn't there")
        session.reopen()
        try await eventually("the page again") { session.phase == .live }
        XCTAssertEqual(browser.saved, "T-new-2")
        session.stop(handBack: false)
    }

    @MainActor func testGivenControlOnlyItShouldReopenOnceAndShareThatTab() async throws {
        let browser = serveBrowser(manage: false)
        let model = try await model()
        for _ in 0..<2 {
            let session = try await visit(model, "T-old")
            XCTAssertEqual(session.phase, .live)
            XCTAssertEqual(session.tabId, "T-new-1")
            session.stop(handBack: true)
        }
        // The app started again, so only the machine knows of the tab.
        let session = try await visit(self.model(), "T-old")
        XCTAssertEqual(session.tabId, "T-new-1")
        session.stop(handBack: false)
        XCTAssertEqual(ops("open").count, 1)
        XCTAssertTrue(studio.requests("fs_write").isEmpty)
        XCTAssertEqual(browser.saved, "T-old")
    }

    @MainActor func testGivenViewOnlyItShouldSayWhereToOpenThePage() async throws {
        let browser = serveBrowser(terminals: "view", manage: false)
        let session = try await visit(model(), "T-old")
        XCTAssertEqual(session.phase, .closed("This page was closed on Studio, usually to save memory. Open it there to see it here."))
        XCTAssertFalse(session.hasPage)
        XCTAssertTrue(ops("open").isEmpty)
        XCTAssertTrue(studio.requests("fs_write").isEmpty)
        // Opened there meanwhile.
        browser.open = ["T-mac"]
        browser.write(layoutData("T-mac"))
        session.reopen()
        try await eventually("the page") { session.phase == .live }
        XCTAssertEqual(session.tabId, "T-mac")
        session.stop(handBack: false)
    }

    /// An agent closes the tab it opened for its own checks, which would take the person's page with it.
    @MainActor func testGivenAnAgentsOwnTabOnThePageItShouldOpenAnother() async throws {
        let browser = serveBrowser()
        browser.open = ["T-agent"]
        let session = try await visit(model(), "T-old")
        XCTAssertEqual(session.tabId, "T-new-1")
        XCTAssertEqual(browser.saved, "T-new-1")
        XCTAssertEqual(browser.open, ["T-agent", "T-new-1"])
        session.stop(handBack: false)
    }

    @MainActor func testGivenADesktopReopenedItFirstItsTabShouldBeUsed() async throws {
        let browser = serveBrowser()
        browser.open = ["T-mac"]
        browser.write(layoutData("T-mac"))
        let session = try await visit(model(), "T-old")
        XCTAssertEqual(session.tabId, "T-mac")
        XCTAssertTrue(ops("open").isEmpty)
        XCTAssertTrue(studio.requests("fs_write").isEmpty)
        session.stop(handBack: false)
    }

    @MainActor func testGivenADesktopReopensItAtTheSameMomentItsTabShouldStay() async throws {
        let browser = serveBrowser()
        let mac = layoutData("T-mac")
        browser.opening = {
            browser.open.append("T-mac")
            browser.write(mac)
        }
        let session = try await visit(model(), "T-old")
        XCTAssertEqual(session.tabId, "T-mac")
        XCTAssertEqual(browser.saved, "T-mac", "its write stays")
        XCTAssertEqual(browser.open, ["T-mac"], "the phone's own tab is closed")
        session.stop(handBack: false)
    }

    @MainActor func testGivenAnotherRefusalItShouldSayWhyAndOpenNothing() async throws {
        _ = serveBrowser()
        studio.always("browser_attach") { _ in [Self.error("BROWSER_NOT_FOUND", "No browser on this machine")] }
        let session = try await visit(model(), "T-old")
        XCTAssertEqual(session.phase, .closed("No browser on this machine"))
        XCTAssertEqual(studio.requests("browser_attach").count, 1, "it waits for Reopen")
        XCTAssertTrue(studio.requests("browser").isEmpty)
        session.stop(handBack: false)
    }
}
