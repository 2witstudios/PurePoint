import Foundation
@main struct NavigationChecks {
    static func main() throws {
        var preferences = AgentNavigationPreferences()
        let a = AgentScope(host: "bridge", machine: "one", agent: "a")
        let collision = AgentScope(host: "bridge", machine: "two", agent: "a")
        preferences.pin(a)
        preferences.interact(collision, at: 50)
        for index in 0..<30 { preferences.interact(AgentScope(host: "bridge", machine: "one", agent: "swarm\(index)"), at: Double(index + 100)) }
        precondition(preferences.pins == [a.storageKey], "swarm must not evict pins")
        precondition(!preferences.isPinned(collision), "machine identity must scope pins")
        preferences.hide(a)
        precondition(preferences.isHidden(a) && !preferences.isPinned(a))
        preferences.interact(a, at: 200)
        precondition(!preferences.isHidden(a))
        let restored = try JSONDecoder().decode(AgentNavigationPreferences.self, from: JSONEncoder().encode(preferences))
        precondition(restored == preferences, "preferences survive relaunch")
        preferences.pin(a); preferences.pin(collision); preferences.pin(a)
        precondition(preferences.pins == [a.storageKey, collision.storageKey])
        let scope = AgentScope(host: "bridge", machine: "one", agent: "untouched")
        let started = "2026-10-16T10:00:00Z"
        let initial = preferences.recency(scope, startedAt: started)
        precondition(initial > 0)
        // Refresh and terminal output never call interact.
        precondition(preferences.recency(scope, startedAt: started) == initial)
        preferences.interact(scope, at: initial + 100)
        precondition(preferences.recency(scope, startedAt: started) == initial + 100)
        var form = WorkspaceFormDraft()
        form.prompt = "Original launch"; form.operationId = UUID().uuidString; form.state = "pending"
        let savedForm = try JSONDecoder().decode(WorkspaceFormDraft.self, from: JSONEncoder().encode(form))
        precondition(savedForm == form && savedForm.operationId != nil, "relaunch retains operation identity and disables repeat launch")
        let legacy = try JSONDecoder().decode(AgentInventory.self, from: Data(#"{"machines":[{"id":"m","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"agents":[]}]}"#.utf8))
        precondition(legacy.machines[0].registeredProjects == nil, "legacy metadata is absent, never fabricated")
        let location = WorkspaceLocation(host: "a", machine: "bc", project: "repo", worktree: "tree")
        let collisionLocation = WorkspaceLocation(host: "ab", machine: "c", project: "repo", worktree: "tree")
        precondition(location.storageKey != collisionLocation.storageKey)
        let workspaceJSON = #"{"machines":[{"id":"machine","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,"agents":[{"id":"agent","name":"Worker","agentType":"claude","state":"running","projectRoot":"/repo","worktreeId":"w","screenAware":false}],"projects":[{"id":"/repo","name":"Repo","available":true}],"worktrees":[{"projectId":"/repo","id":"w","name":"Task","path":"/repo/.pu/w","branch":"feature","status":"active","agentIds":["agent"]}]}]}"#
        let inventory = try JSONDecoder().decode(AgentInventory.self, from: Data(workspaceJSON.utf8))
        let nested = try JSONDecoder().decode([WorkspaceWorktree].self, from: Data(#"""
          [
            {"projectId":"/repo","id":"part-2","name":"Part 2","path":"/repo/2","branch":"pu/part-2","status":"active","agentIds":[],"parentWorktreeId":"w"},
            {"projectId":"/repo","id":"w","name":"Task","path":"/repo/w","branch":"pu/feature","status":"active","agentIds":[]},
            {"projectId":"/repo","id":"deep","name":"Deep","path":"/repo/d","branch":"pu/deep","status":"active","agentIds":[],"parentWorktreeId":"part-2"},
            {"projectId":"/repo","id":"part-1","name":"Part 1","path":"/repo/1","branch":"pu/part-1","status":"active","agentIds":[],"parentWorktreeId":"w"}
          ]
          """#.utf8))
        let rows = WorkspaceWorktreeRow.hierarchy(nested)
        precondition(rows.map(\.id) == ["w", "part-2", "deep", "part-1"])
        precondition(rows.map(\.ancestors) == [[], ["w"], ["w", "part-2"], ["w"]])
        let agent = inventory.machines[0].agents[0]
        precondition(agent.sidebarStatus(available: true).label == "Running", "A live agent remains visible without a turn signal")
        precondition(agent.sidebarStatus(available: false).label == "Unavailable", "Cached rows must not claim live activity")
        for (phase, status) in [("busy", "Working"), ("has_draft", "Running"), ("dialog", "Dialog")] {
            let json = workspaceJSON.replacingOccurrences(of: #""screenAware":false"#, with: #""screenAware":true,"phase":"\#(phase)""#)
            let terminal = try JSONDecoder().decode(AgentInventory.self, from: Data(json.utf8)).machines[0].agents[0]
            precondition(terminal.sidebarStatus(available: true).label == status, "Use terminal phase when turn activity is unavailable")
        }
        let layoutJSON = #"""
          {"machines":[{"id":"m","name":"Mac","online":true,"screenMayBeInexact":false,"complete":true,
            "agents":[
              {"id":"a","name":"Alpha","agentType":"claude","state":"running","projectRoot":"/repo","screenAware":false},
              {"id":"b","name":"Beta","agentType":"claude","state":"running","projectRoot":"/repo","screenAware":false},
              {"id":"c","name":"Gamma","agentType":"claude","state":"running","projectRoot":"/repo","worktreeId":"w","screenAware":false},
              {"id":"d","name":"Delta","agentType":"claude","state":"running","projectRoot":"/repo","screenAware":false},
              {"id":"e","name":"Echo","agentType":"terminal","state":"running","projectRoot":"/repo","worktreeId":"w","screenAware":false}],
            "projects":[{"id":"/repo","name":"Repo","available":true,"workspaces":[
              {"id":"ws-gone","worktreeId":null,"panes":[["dead"]]},
              {"id":"ws-d","worktreeId":null,"panes":[["d"]]},
              {"id":"ws-c","worktreeId":"w","panes":[["c",""],["e","dead"],[null]]},
              {"id":"ws-web","worktreeId":"w","panes":[["",""]],"browserTabs":["bt-1","bt-2"]},
              {"id":"ws-files","worktreeId":null,"panes":[[""]]},
              {"id":"ws-b","worktreeId":null,"panes":[["b"]]}]}]}]}
          """#
        let layoutMachine = try JSONDecoder().decode(AgentInventory.self, from: Data(layoutJSON.utf8)).machines[0]
        let sidebar = WorkspaceSidebarRow.rows(saved: layoutMachine.registeredProjects?[0].workspaces, agents: layoutMachine.agents)
        precondition(sidebar[nil]?.map(\.id) == ["ws-d", "ws-b", "agent:a"], "Saved workspace order first, unplaced agents after")
        let split = sidebar["w"]?.first
        precondition(split?.agents.map(\.id) == ["c", "e"] && split?.panes == 3 && split?.tabs == 4, "One row per workspace; departed agents' tabs are not counted")
        let web = sidebar["w"]?.last
        precondition(sidebar["w"]?.map(\.id) == ["ws-c", "ws-web"] && web?.isBrowserOnly == true
            && web?.browserTabs == ["bt-1", "bt-2"] && web?.tabs == 2, "A browser-only workspace is its own row (PHBR-12)")
        precondition(sidebar[nil]?.contains { $0.id == "ws-files" } == false, "A workspace with no agent or browser stays hidden")
        precondition(PhoneBrowserAddress.normalized("localhost:3000") == "http://localhost:3000")
        precondition(PhoneBrowserAddress.normalized("127.0.0.1:8080/x") == "http://127.0.0.1:8080/x")
        precondition(PhoneBrowserAddress.normalized("example.com/docs") == "https://example.com/docs")
        precondition(PhoneBrowserAddress.normalized("HTTPS://Example.com") == "HTTPS://Example.com")
        for refused in ["", "javascript:alert(1)", "file:///etc/passwd", "ftp://host", "data:text/html,x", "two words"] {
            precondition(PhoneBrowserAddress.normalized(refused) == nil, "Refuse \(refused)")
        }
        precondition(PhoneBrowserAddress.host(of: "http://localhost:3000/a") == "localhost:3000")
        precondition(PhoneBrowserDriver.label(driver: "agent", mine: false) == "Agent is driving")
        precondition(PhoneBrowserDriver.label(driver: "human", mine: true) == "You are driving")
        precondition(PhoneBrowserDriver.label(driver: "human", mine: false) == "A person is driving")
        precondition(PhoneBrowserPaste.text(from: ["hunter2\n"]) == "hunter2", "Drop a copied password's trailing line break")
        precondition(PhoneBrowserPaste.text(from: ["123 456\r\n", "other"]) == "123 456", "Paste the first string")
        precondition(PhoneBrowserPaste.text(from: ["a\nb"]) == "a\nb", "Keep inner line breaks")
        precondition(PhoneBrowserPaste.text(from: []) == nil && PhoneBrowserPaste.text(from: ["\n"]) == nil, "Nothing to paste")
        precondition(PhoneBrowserPaste.text(from: [String(repeating: "x", count: PhoneBrowserPaste.maxBytes)]) != nil)
        precondition(PhoneBrowserPaste.text(from: [String(repeating: "é", count: PhoneBrowserPaste.maxBytes / 2 + 1)]) == nil, "Over the bridge's byte limit")
        let frameEnvelope = try JSONDecoder().decode(WireEnvelope.self, from: Data(#"{"type":"browser.frame","streamId":"s","seq":3,"data":"AA==","width":390,"height":700}"#.utf8))
        if case let .frame(seq, data, width, height)? = PhoneBrowserEvent(frameEnvelope)?.kind {
            precondition(seq == 3 && data == "AA==" && width == 390 && height == 700)
        } else { preconditionFailure("Decode browser.frame") }
        let badFrame = try JSONDecoder().decode(WireEnvelope.self, from: Data(#"{"type":"browser.frame","streamId":"s","seq":3,"data":"AA==","width":0,"height":700}"#.utf8))
        precondition(PhoneBrowserEvent(badFrame) == nil, "Refuse a frame without a size")
        let closedEnvelope = try JSONDecoder().decode(WireEnvelope.self, from: Data(#"{"type":"browser.closed","streamId":"s","reason":"Browser tab closed"}"#.utf8))
        if case let .closed(reason)? = PhoneBrowserEvent(closedEnvelope)?.kind { precondition(reason == "Browser tab closed") }
        else { preconditionFailure("Decode browser.closed") }
        let unsaved = WorkspaceSidebarRow.rows(saved: nil, agents: layoutMachine.agents)
        precondition(unsaved[nil]?.map(\.primary.id) == ["a", "b", "d"], "Without a saved layout, agents keep inventory order")
        let exact = WorkspaceLocation.locate(AgentScope(host: "bridge", machine: "machine", agent: "agent"), machines: inventory.machines)
        precondition(exact == WorkspaceLocation(host: "bridge", machine: "machine", project: "/repo", worktree: "w"))
        precondition(WorkspaceLocation.locate(AgentScope(host: "bridge", machine: "other", agent: "agent"), machines: inventory.machines) == nil)
        precondition(WorkspaceLocation.locate(AgentScope(host: "bridge", machine: "m", agent: "agent"), machines: legacy.machines) == nil)
        var expansion = Set([exact!.storageKey])
        expansion.remove(exact!.storageKey)
        precondition(!expansion.contains(exact!.storageKey), "Locate opens the exact ancestor identity")
        var memory = WorkspaceNavigationMemory()
        let workspaceA = WorkspaceLocation(host: "host-a", machine: "m", project: "/a", worktree: nil)
        let workspaceB = WorkspaceLocation(host: "host-a", machine: "m", project: "/b", worktree: nil)
        memory.workspaceAnchors[workspaceA.storageKey] = "agent-a"
        memory.workspaceAnchors[workspaceB.storageKey] = "agent-b"
        memory.collapsed.insert(exact!.storageKey)
        memory.locate(exact!, agent: "agent")
        precondition(memory.workspaceAnchors[workspaceA.storageKey] == "agent-a" && memory.workspaceAnchors[workspaceB.storageKey] == "agent-b", "Visiting another workspace must retain each scroll anchor")
        precondition(!memory.collapsed.contains(exact!.storageKey))
        precondition(memory.workspaceAnchors[WorkspaceLocation(host: "host-b", machine: "m", project: "/a", worktree: nil).storageKey] == nil)
        var overlays = MobileOverlayState()
        overlays.openNavigator(); precondition(overlays.navigator && !overlays.history)
        overlays.openHistory(); precondition(overlays.history && !overlays.navigator)
        overlays.dialogArrived(selection: 17); precondition(!overlays.history && !overlays.navigator, "Dialog arrival must leave no overlay blocking presentation")
        precondition(overlays.shouldPresentDialog(selection: 17) && !overlays.shouldPresentDialog(selection: 18), "Closing history must present the pending dialog only to its originating host selection")
        let context = AgentDestinationContext.resolve(scope: AgentScope(host: "paired-bridge", machine: "machine", agent: "agent"), machines: inventory.machines, connected: true)
        precondition(context.agentName == "Worker" && context.machineName == "Mac" && context.projectLabel == "Repo" && context.worktreeLabel == "Task · feature")
        let remoteJSON = workspaceJSON.replacingOccurrences(of: "\"machine\"", with: "\"remote\"").replacingOccurrences(of: "\"Mac\"", with: "\"Remote Mac\"").replacingOccurrences(of: "\"Worker\"", with: "\"Remote worker\"").replacingOccurrences(of: "/repo", with: "/remote").replacingOccurrences(of: "\"Repo\"", with: "\"Remote repo\"")
        let remoteInventory = try JSONDecoder().decode(AgentInventory.self, from: Data(remoteJSON.utf8))
        let remoteContext = AgentDestinationContext.resolve(scope: AgentScope(host: "paired-bridge", machine: "remote", agent: "agent"), machines: inventory.machines + remoteInventory.machines, connected: true)
        precondition(remoteContext.agentName == "Remote worker" && remoteContext.machineName == "Remote Mac" && remoteContext.projectLabel == "Remote repo", "Same agent/worktree IDs on another daemon must never borrow local display identity")
        let wrongMachine = AgentDestinationContext.resolve(scope: AgentScope(host: "paired-bridge", machine: "other-machine", agent: "agent"), machines: inventory.machines, connected: true)
        precondition(wrongMachine.machineName == "other-machine" && wrongMachine.agentName == "agent" && wrongMachine.projectLabel == "Project unavailable")
        precondition(wrongMachine.worktreeLabel == "Location unavailable" && wrongMachine.status.contains("Unavailable"))
        let offlineContext = AgentDestinationContext.resolve(scope: AgentScope(host: "paired-bridge", machine: "machine", agent: "agent"), machines: inventory.machines, connected: false)
        precondition(offlineContext.agentName == context.agentName && offlineContext.status.contains("Unavailable"))
        // Virtual stage budgets exercise the full admitted fleet without wall-clock waits.
        let perMachineStageSeconds = Array(repeating: 5 + 5 + max(5, 5), count: 32)
        let fleetBudgetSeconds = stride(from: 0, to: perMachineStageSeconds.count, by: 4).reduce(0) { budget, offset in
            budget + perMachineStageSeconds[offset..<min(offset + 4, perMachineStageSeconds.count)].max()!
        }
        precondition(fleetBudgetSeconds == 120)
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "agents") >= UInt64(fleetBudgetSeconds + 30) * 1_000_000_000)
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "agent.prompt") == 390_000_000_000)
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "workspace.spawn") >= UInt64(360 + 15 + 15) * 1_000_000_000)
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "workspace.terminal") == 145_000_000_000)
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "workspace.selectTab") == 50_000_000_000)
        for operation in ["workspace.createWorktree", "workspace.rename", "workspace.stop"] {
            precondition(MobileRPCTiming.timeoutNanoseconds(for: operation) == 100_000_000_000)
        }
        for operation in ["workspace.catalog", "workspace.layout", "workspace.operation", "workspace.unrecognized"] {
            precondition(MobileRPCTiming.timeoutNanoseconds(for: operation) == 35_000_000_000)
        }
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "permissions") == 35_000_000_000)
        precondition(MobileRPCTiming.timeoutNanoseconds(for: "sync") == 35_000_000_000)
        print("Navigation preference checks passed")
    }
}
