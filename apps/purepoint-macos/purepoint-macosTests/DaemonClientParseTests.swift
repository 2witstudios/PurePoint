import Testing
import AppKit
import Foundation
import SwiftTerm
@testable import PurePoint

struct DaemonClientParseTests {

    // MARK: - Workspace protocol

    @Test func givenTheDaemonsWorkspaceJSONShouldDecodeEachCommand() throws {
        func decode(_ json: String) throws -> WorkspaceCommand {
            try JSONDecoder().decode(WorkspaceCommand.self, from: Data(json.utf8))
        }
        #expect(try decode(#"{"action":"split_pane"}"#) == .splitPane(pane: nil, side: .right))
        #expect(try decode(#"{"action":"snapshot","all":true}"#) == .snapshot(all: true))
        #expect(try decode(#"{"action":"snapshot"}"#) == .snapshot(all: false))
        #expect(
            try decode(#"{"action":"move_tab","tab":4,"new_pane":"right"}"#)
                == .moveTab(tab: 4, toPane: nil, index: nil, newPane: .right))
        #expect(
            try decode(#"{"action":"open_tab","pane":1,"agent_id":"ag-b"}"#)
                == .openTab(pane: 1, newPane: nil, agentId: "ag-b"))
        #expect(try decode(#"{"action":"focus_pane","direction":"left"}"#) == .focusPane(pane: nil, direction: .left))
        #expect(try decode(#"{"action":"close_pane","pane":3}"#) == .closePane(pane: 3))
        #expect(try decode(#"{"action":"close_tab","tab":2}"#) == .closeTab(tab: 2))
        #expect(try decode(#"{"action":"select_tab","tab":4}"#) == .selectTab(tab: 4))
        #expect(try decode(#"{"action":"show_page","browser_tab":"T1"}"#) == .showPage(browserTab: "T1"))
        // Encoding omits what the daemon omits.
        let snapshot = try JSONEncoder().encode(WorkspaceCommand.snapshot(all: false))
        #expect(String(decoding: snapshot, as: UTF8.self) == #"{"action":"snapshot"}"#)
    }

    @Test func givenAWorkspaceEventShouldParseWithItsRequestAndCaller() throws {
        let response = DaemonClient.parse(
            Data(
                #"{"type":"workspace_event","project_root":"/a","request_id":"w-1","caller":"ag-1","command":{"action":"show_page","browser_tab":"T1"}}"#
                    .utf8))
        guard case .workspaceEvent(let event) = response else {
            Issue.record("expected a workspace event, got \(response)")
            return
        }
        #expect(event.requestId == "w-1")
        #expect(event.caller == "ag-1")
        #expect(event.workspace == nil)
        #expect(event.command == .showPage(browserTab: "T1"))
        guard case .workspaceSubscribed = DaemonClient.parse(Data(#"{"type":"workspace_subscribed"}"#.utf8)) else {
            Issue.record("expected workspace_subscribed")
            return
        }
    }

    @Test func givenAnAnswerShouldEncodeAsTheDaemonExpects() throws {
        func object(_ data: Data) throws -> NSDictionary {
            try #require(JSONSerialization.jsonObject(with: data) as? NSDictionary)
        }
        let refused = DaemonRequest.answerWorkspace(
            projectRoot: "/test", requestId: "w-1",
            answer: WorkspaceAnswer(outcome: .refused, message: "A new pane would be 300pt wide."))
        #expect(
            try object(JSONEncoder().encode(refused))
                == object(
                    Data(
                        #"{"type":"answer_workspace","project_root":"/test","request_id":"w-1","answer":{"outcome":"refused","message":"A new pane would be 300pt wide."}}"#
                            .utf8)))

        // The `workspace_result` answer from crates/pu-core/src/ts_export.rs round-trips unchanged.
        let sample = Data(
            #"{"outcome":"applied","message":"Opened the page in a new pane to the right (p2).","snapshot":{"id":"ws-1","name":"fix","on_screen":false,"person_in":"main","panes":[{"id":1,"x":0.0,"y":0.0,"width":0.5,"height":1.0,"focused":true,"tabs":[{"id":1,"shown":true,"content":"agent","title":"claude","agent_id":"ag-1"}]},{"id":2,"x":0.5,"y":0.0,"width":0.5,"height":1.0,"focused":false,"tabs":[{"id":2,"shown":true,"content":"page","title":"App","url":"http://localhost:3000/","opened_by":"ag-1","opened_at_ms":1}]}]},"others":[{"id":"ws-2","name":"main","on_screen":true,"panes":1,"tabs":2}]}"#
                .utf8)
        let answer = try JSONDecoder().decode(WorkspaceAnswer.self, from: sample)
        #expect(answer.snapshot?.panes[1].tabs.first?.openedBy == "ag-1")
        #expect(answer.others.first?.onScreen == true)
        #expect(try object(JSONEncoder().encode(answer)) == object(sample))
    }


    @Test func testParseHealthReport() {
        let json = """
            {"type":"health_report","pid":1234,"uptime_seconds":60,"protocol_version":1,"agent_count":3}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .healthReport(let pid, let uptime, let version, let count) = response else {
            Issue.record("expected healthReport, got \(response)")
            return
        }
        #expect(pid == 1234)
        #expect(uptime == 60)
        #expect(version == 1)
        #expect(count == 3)
    }

    @Test func testParseStatusReport() {
        let json = """
            {"type":"status_report","worktrees":[],"agents":[{"id":"ag-1","name":"test","status":"running"}]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .statusReport(let worktrees, let agents) = response else {
            Issue.record("expected statusReport, got \(response)")
            return
        }
        #expect(worktrees.isEmpty)
        #expect(agents.count == 1)
        #expect(agents[0].id == "ag-1")
        #expect(agents[0].name == "test")
        #expect(agents[0].status == "running")
    }

    @Test func testParseStatusReportWithAgentOptionalFields() {
        let json = """
            {"type":"status_report","worktrees":[],"agents":[{"id":"ag-1","name":"test","status":"completed","pid":9876,"exit_code":0,"idle_seconds":120,"worktree_id":"wt-1"}]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .statusReport(_, let agents) = response else {
            Issue.record("expected statusReport, got \(response)")
            return
        }
        #expect(agents.count == 1)
        #expect(agents[0].pid == 9876)
        #expect(agents[0].exitCode == 0)
        #expect(agents[0].idleSeconds == 120)
        #expect(agents[0].worktreeId == "wt-1")
    }

    @Test func testParseStatusReportWithWorktrees() {
        let json = """
            {"type":"status_report","worktrees":[{"id":"wt-1","name":"feature-auth","path":"/tmp/wt","branch":"pu/feature-auth","status":"active","agents":{"ag-1":{"id":"ag-1","name":"claude-1","agentType":"claude","status":"running","prompt":"add auth","startedAt":"2026-01-01T00:00:00Z"}},"createdAt":"2026-01-01T00:00:00Z"}],"agents":[]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .statusReport(let worktrees, let agents) = response else {
            Issue.record("expected statusReport, got \(response)")
            return
        }
        #expect(worktrees.count == 1)
        #expect(worktrees[0].id == "wt-1")
        #expect(worktrees[0].branch == "pu/feature-auth")
        #expect(worktrees[0].agents.count == 1)
        #expect(worktrees[0].agents["ag-1"]?.name == "claude-1")
        #expect(agents.isEmpty)
    }

    @Test func testParsePtySizeOwnershipAndResync() {
        let json = """
            {"type":"pty_size","cols":100,"rows":30,"owner_client_id":"mac:test"}
            """.data(using: .utf8)!
        guard case .ptySize(let cols, let rows, let owner) = DaemonClient.parse(json) else {
            Issue.record("expected PTY size")
            return
        }
        #expect(cols == 100)
        #expect(rows == 30)
        #expect(owner == "mac:test")
        guard case .resync = DaemonClient.parse(Data(#"{"type":"resync"}"#.utf8)) else {
            Issue.record("expected resync")
            return
        }
    }

    @Test func testIdentifiedAttachOptsIntoSnapshotAndClaimIsExplicit() throws {
        let request = DaemonRequest.attach(agentId: "ag-1", clientId: "mac:test")
        let object = try JSONSerialization.jsonObject(with: JSONEncoder().encode(request)) as! [String: Any]
        #expect(object["client_id"] as? String == "mac:test")
        #expect(object["replay"] as? String == "snapshot")
        let claim =
            try JSONSerialization.jsonObject(with: JSONEncoder().encode(DaemonRequest.claimSize(cols: 90, rows: 25)))
            as! [String: Any]
        #expect(claim["type"] as? String == "claim_size")
    }

    @MainActor @Test func testReportedSizeDoesNotReplaceLocalWindowDimensions() {
        let view = ScrollableTerminal(frame: NSRect(x: 0, y: 0, width: 800, height: 600))
        view.layoutSubtreeIfNeeded()
        view.refreshLocalGeometry(size: view.terminalView.frame.size)
        let local = view.localGridSize
        view.applyReportedSize(cols: 70, rows: 20)
        // Also simulate a delayed model resize delegate callback.
        view.sizeChanged(source: view.terminalView, newCols: 70, newRows: 20)
        #expect(view.localGridSize.cols == local.cols)
        #expect(view.localGridSize.rows == local.rows)
        #expect(view.terminalView.getTerminal().cols == 70)
        #expect(view.terminalView.getTerminal().rows == 20)
        view.setFrameSize(NSSize(width: 1000, height: 600))
        view.layoutSubtreeIfNeeded()
        view.refreshLocalGeometry(size: view.terminalView.frame.size)
        #expect(view.localGridSize.cols > local.cols)
        #expect(view.terminalView.getTerminal().cols == 70)
        let beforeFont = view.localGridSize.cols
        view.terminalView.font = NSFont.monospacedSystemFont(ofSize: 20, weight: .regular)
        view.refreshLocalGeometry(size: view.terminalView.frame.size)
        #expect(view.localGridSize.cols < beforeFont)
        #expect(view.terminalView.getTerminal().cols == 70)
        view.tearDown()
    }

    @MainActor @Test func testRemoteTerminalKeepsSelectionAndLinksOnViewingMac() {
        let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 800, height: 600),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        let view = ScrollableTerminal(frame: window.contentView!.bounds)
        window.contentView!.addSubview(view)
        view.layoutSubtreeIfNeeded()
        view.usesRemoteHost = true
        view.terminalView.feed(text: "\u{1b}[?1049h\u{1b}[?1000hhttps://example.com/path?a=1&b=2")
        let term = view.terminalView.getTerminal()
        let size = view.terminalView.getOptimalFrameSize().size
        let cellWidth = (size.width - NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)) / CGFloat(term.cols)
        let cellHeight = size.height / CGFloat(term.rows)
        let point = NSPoint(x: cellWidth * 5.5, y: view.terminalView.bounds.height - cellHeight / 2)
        let location = view.terminalView.convert(point, to: nil)
        func event(_ type: NSEvent.EventType, flags: NSEvent.ModifierFlags = []) -> NSEvent {
            NSEvent.mouseEvent(with: type, location: location, modifierFlags: flags,
                               timestamp: 0, windowNumber: window.windowNumber, context: nil,
                               eventNumber: 0, clickCount: 1, pressure: 1)!
        }
        var opened: [URL] = []
        view.openLink = { opened.append($0) }
        view.handleMouseEvent(event(.leftMouseDown))
        #expect(!view.terminalView.allowMouseReporting)
        view.handleMouseEvent(event(.leftMouseUp))
        #expect(opened.map(\.absoluteString) == ["https://example.com/path?a=1&b=2"])

        view.handleMouseEvent(event(.leftMouseDown, flags: .command))
        #expect(view.handleMouseEvent(event(.leftMouseUp, flags: .command)))
        #expect(opened.count == 2)

        // Dragging over a URL selects text without launching it.
        view.handleMouseEvent(event(.leftMouseDown))
        view.handleMouseEvent(event(.leftMouseDragged))
        #expect(!view.handleMouseEvent(event(.leftMouseUp)))
        #expect(opened.count == 2)

        // SwiftTerm's Command-mouseUp callback must not open a dragged OSC link.
        view.terminalView.feed(text: "\u{1b}[H\u{1b}]8;;https://example.com/target\u{1b}\\Link label\u{1b}]8;;\u{1b}\\")
        view.handleMouseEvent(event(.leftMouseDown, flags: .command))
        view.handleMouseEvent(event(.leftMouseDragged, flags: .command))
        #expect(!view.handleMouseEvent(event(.leftMouseUp, flags: .command)))
        view.requestOpenLink(source: view.terminalView, link: "https://example.com/target", params: [:])
        #expect(opened.count == 2)
        view.handleMouseEvent(event(.leftMouseDown, flags: .command))
        #expect(view.handleMouseEvent(event(.leftMouseUp, flags: .command)))
        #expect(opened.last?.absoluteString == "https://example.com/target")
        #expect(opened.count == 3)

        // Option explicitly restores the remote TUI's mouse handling.
        view.handleMouseEvent(event(.leftMouseDown, flags: .option))
        #expect(view.terminalView.allowMouseReporting)
        view.handleMouseEvent(event(.leftMouseUp, flags: .option))
        #expect(opened.count == 3)

        // A local fullscreen TUI keeps its existing selection behavior.
        view.usesRemoteHost = false
        view.handleMouseEvent(event(.leftMouseDown))
        #expect(view.terminalView.allowMouseReporting)
        view.handleMouseEvent(event(.leftMouseUp))
        view.handleMouseEvent(event(.leftMouseDown, flags: .command))
        #expect(!view.terminalView.allowMouseReporting)
        view.handleMouseEvent(event(.leftMouseUp, flags: .command))
        view.tearDown()
    }

    @MainActor @Test func testTerminalLinkHitUsesPhysicalCellsAndPreservesOSCHyperlinks() {
        let view = ScrollableTerminal(frame: NSRect(x: 0, y: 0, width: 800, height: 600))
        view.layoutSubtreeIfNeeded()
        view.refreshLocalGeometry(size: view.terminalView.frame.size)
        let term = view.terminalView.getTerminal()
        let size = view.terminalView.getOptimalFrameSize().size
        let cellWidth = (size.width - NSScroller.scrollerWidth(for: .regular, scrollerStyle: .legacy)) / CGFloat(term.cols)
        let cellHeight = size.height / CGFloat(term.rows)
        // The link label is unrelated to the URL, and the URI contains a semicolon.
        view.applyReportedSize(cols: 40, rows: 12)
        view.terminalView.feed(text: "\u{1b}]8;;https://example.com/a;b?q=1%202\u{1b}\\Open page\u{1b}]8;;\u{1b}\\")
        let point = NSPoint(x: cellWidth * 2.5, y: view.terminalView.bounds.height - cellHeight / 2)
        #expect(view.link(at: point)?.absoluteString == "https://example.com/a;b?q=1%202")
        #expect(view.link(at: NSPoint(x: -1, y: 1)) == nil)
        var opened: URL?
        view.openLink = { opened = $0 }
        view.requestOpenLink(source: view.terminalView, link: "https://example.com/a;b?q=1%202", params: [:])
        #expect(opened?.absoluteString == "https://example.com/a;b?q=1%202")
        view.tearDown()
    }

    @Test func testParseAttachReady() {
        let json = """
            {"type":"attach_ready","buffered_bytes":4096}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .attachReady(let bytes) = response else {
            Issue.record("expected attachReady, got \(response)")
            return
        }
        #expect(bytes == 4096)
    }

    @Test func testParseOutputDecodesHexData() {
        // "hello" = 68656c6c6f
        let json = """
            {"type":"output","agent_id":"ag-1","data":"68656c6c6f"}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .output(let agentId, let data) = response else {
            Issue.record("expected output, got \(response)")
            return
        }
        #expect(agentId == "ag-1")
        #expect(data == Data("hello".utf8))
    }

    @Test func testParseError() {
        let json = """
            {"type":"error","code":"AGENT_NOT_FOUND","message":"no such agent"}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .error(let code, let message, _) = response else {
            Issue.record("expected error, got \(response)")
            return
        }
        #expect(code == "AGENT_NOT_FOUND")
        #expect(message == "no such agent")
    }

    @Test func givenAMeshRefusalShouldKeepItsDetailAndSayItInTheTablesWords() {
        // Architecture #561 blocking 2: the decode dropped `detail`, so the grant hint and the
        // relay-named member were lost on macOS.
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "m-parse-studio", kind: "computer", name: "Studio", admin: false)])
        let json = Data(#"{"type":"error","code":"not_granted","message":"daemon words","detail":{"op":"input","member_id":"m-parse-studio","grant_hint":"pu mesh grant --from m-a --to m-parse-studio --ops input"}}"#.utf8)
        guard case .error(let code, let message, let detail) = DaemonClient.parse(json) else {
            Issue.record("expected an error")
            return
        }
        #expect(code == "not_granted")
        #expect(detail?.memberId == "m-parse-studio")
        #expect(detail?.grantHint == "pu mesh grant --from m-a --to m-parse-studio --ops input")
        #expect(message == "Not allowed on Studio. input needs a grant from an admin. An admin can run: pu mesh grant --from m-a --to m-parse-studio --ops input")
    }

    @Test func testParseOk() {
        let json = """
            {"type":"ok"}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .ok = response else {
            Issue.record("expected ok, got \(response)")
            return
        }
    }

    @Test func givenAMeshResultShouldReadItsRosterNames() throws {
        let json = #"{"type":"mesh_result","mesh":null,"policy":{"mesh_id":"x","name":"Home","version":1,"issued_at":0,"hub":null,"members":[{"id":"m-studio","kind":"computer","name":"Studio","cert_serial":"1","admin":true}],"revoked":[],"grants":[]}}"#
        guard case .meshResult(let names) = DaemonClient.parse(Data(json.utf8)) else {
            Issue.record("expected meshResult")
            return
        }
        #expect(names == ["m-studio": "Studio"])
        // Outside a mesh there is no policy, and so no names.
        guard case .meshResult(let none) = DaemonClient.parse(Data(#"{"type":"mesh_result","mesh":null}"#.utf8)) else {
            Issue.record("expected meshResult")
            return
        }
        #expect(none.isEmpty)
        let request = try JSONSerialization.jsonObject(with: JSONEncoder().encode(DaemonRequest.meshStatus)) as? [String: String]
        #expect(request == ["type": "mesh_status"])
    }

    @Test func testParseShuttingDown() {
        let json = """
            {"type":"shutting_down"}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .shuttingDown = response else {
            Issue.record("expected shuttingDown, got \(response)")
            return
        }
    }

    @Test func testParseUnknownType() {
        let json = """
            {"type":"future_response_type","data":123}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .unknown(let type) = response else {
            Issue.record("expected unknown, got \(response)")
            return
        }
        #expect(type == "future_response_type")
    }

    @Test func testParseMalformedJSON() {
        let json = "not valid json".data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .unknown(let type) = response else {
            Issue.record("expected unknown for malformed JSON, got \(response)")
            return
        }
        #expect(type == "parse_error")
    }

    // MARK: - Phase 5: Template / AgentDef / SwarmDef / RunSwarm

    @Test func testParseTemplateList() {
        let json = """
            {"type":"template_list","templates":[{"name":"review","description":"Code review","agent":"claude","source":"local","variables":["BRANCH"]}]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .templateList(let templates) = response else {
            Issue.record("expected templateList, got \(response)")
            return
        }
        #expect(templates.count == 1)
        #expect(templates[0].name == "review")
        #expect(templates[0].description == "Code review")
        #expect(templates[0].agent == "claude")
        #expect(templates[0].source == "local")
        #expect(templates[0].variables == ["BRANCH"])
    }

    @Test func testParseTemplateDetail() {
        let json = """
            {"type":"template_detail","name":"review","description":"Code review","agent":"claude","body":"Review {{BRANCH}}.","source":"local","variables":["BRANCH"]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard
            case .templateDetail(
                let name, let description, let agent, let body,
                let source, let variables, let command) = response
        else {
            Issue.record("expected templateDetail, got \(response)")
            return
        }
        #expect(name == "review")
        #expect(description == "Code review")
        #expect(agent == "claude")
        #expect(body == "Review {{BRANCH}}.")
        #expect(source == "local")
        #expect(variables == ["BRANCH"])
        #expect(command == nil)
    }

    @Test func testParseAgentDefList() {
        let json = """
            {"type":"agent_def_list","agent_defs":[{"name":"reviewer","agent_type":"claude","template":"review","tags":["review"],"scope":"local","available_in_command_dialog":true,"icon":"shield"}]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .agentDefList(let agentDefs) = response else {
            Issue.record("expected agentDefList, got \(response)")
            return
        }
        #expect(agentDefs.count == 1)
        #expect(agentDefs[0].name == "reviewer")
        #expect(agentDefs[0].agentType == "claude")
        #expect(agentDefs[0].template == "review")
        #expect(agentDefs[0].tags == ["review"])
        #expect(agentDefs[0].scope == "local")
        #expect(agentDefs[0].availableInCommandDialog == true)
        #expect(agentDefs[0].icon == "shield")
    }

    @Test func testParseAgentDefListWithNulls() {
        let json = """
            {"type":"agent_def_list","agent_defs":[{"name":"basic","agent_type":"claude","template":null,"tags":[],"scope":"global","available_in_command_dialog":false,"icon":null}]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .agentDefList(let agentDefs) = response else {
            Issue.record("expected agentDefList, got \(response)")
            return
        }
        #expect(agentDefs.count == 1)
        #expect(agentDefs[0].name == "basic")
        #expect(agentDefs[0].template == nil)
        #expect(agentDefs[0].tags.isEmpty)
        #expect(agentDefs[0].availableInCommandDialog == false)
        #expect(agentDefs[0].icon == nil)
    }

    @Test func testParseSwarmDefList() {
        let json = """
            {"type":"swarm_def_list","swarm_defs":[{"name":"full-stack","worktree_count":3,"worktree_template":"feature","roster":[{"agent_def":"reviewer","role":"review","quantity":2}],"include_terminal":true,"scope":"local"}]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .swarmDefList(let swarmDefs) = response else {
            Issue.record("expected swarmDefList, got \(response)")
            return
        }
        #expect(swarmDefs.count == 1)
        #expect(swarmDefs[0].name == "full-stack")
        #expect(swarmDefs[0].worktreeCount == 3)
        #expect(swarmDefs[0].worktreeTemplate == "feature")
        #expect(swarmDefs[0].roster.count == 1)
        #expect(swarmDefs[0].roster[0].agentDef == "reviewer")
        #expect(swarmDefs[0].roster[0].role == "review")
        #expect(swarmDefs[0].roster[0].quantity == 2)
        #expect(swarmDefs[0].includeTerminal == true)
        #expect(swarmDefs[0].scope == "local")
    }

    @Test func testParseRunSwarmResult() {
        let json = """
            {"type":"run_swarm_result","spawned_agents":["ag-abc","ag-def"]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .runSwarmResult(let spawnedAgents) = response else {
            Issue.record("expected runSwarmResult, got \(response)")
            return
        }
        #expect(spawnedAgents == ["ag-abc", "ag-def"])
    }

    @Test func testParseTemplateListEmpty() {
        let json = """
            {"type":"template_list","templates":[]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .templateList(let templates) = response else {
            Issue.record("expected templateList, got \(response)")
            return
        }
        #expect(templates.isEmpty)
    }
}
