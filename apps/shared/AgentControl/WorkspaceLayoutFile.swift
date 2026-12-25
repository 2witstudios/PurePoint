import Foundation

// A project's saved workspaces, `<root>/.pu/workspaces.json`, which the desktops own (macOS:
// `WorkspaceStore`; Windows: `ui/src/model/workspaceLayout.ts`): what an iPhone or iPad reads of it
// for the sidebar and the agent screen, and the changes it makes there: a launch placed in a
// pane, the selected tab, and the daemon tab a browser tab shows. Fields it doesn't know stay as they were. The iPhone and the iPad both
// compile this.

nonisolated struct WorkspaceLayoutFile {
    static let version = 5
    static let maxPanes = 6
    /// Larger than any real layout; a longer file is refused rather than read in part.
    static let maxReadBytes = 4 * 1024 * 1024
    static let maxWriteBytes = 180 * 1024
    /// Point Guard's workspace was never a sidebar row; old files may still hold one.
    private static let hiddenPrefix = "ws-point-guard:"
    private static let maxID = (1 << 53) - 1

    private let document: NSMutableDictionary

    private var workspaces: NSMutableArray { document["workspaces"] as! NSMutableArray }
    private var all: [NSMutableDictionary] { workspaces.compactMap { $0 as? NSMutableDictionary } }

    /// Where the file is, under a project root as the machine's inventory gives it.
    static func path(project root: String) -> String {
        let windows = root.range(of: #"^([A-Za-z]:[/\\]|\\\\)"#, options: .regularExpression) != nil
        var root = Substring(root)
        while let last = root.last, last == "/" || (windows && last == "\\") { root.removeLast() }
        return root + "/.pu/workspaces.json"
    }

    /// The layout in `data`, or an empty one when there is no file yet. An older version is
    /// brought up to this one.
    init(_ data: Data?) throws {
        guard let data else {
            document = ["version": Self.version, "workspaces": NSMutableArray()]
            return
        }
        guard let document = try JSONSerialization.jsonObject(with: data, options: [.mutableContainers]) as? NSMutableDictionary,
              let version = Self.integer(document["version"]), (2...Self.version).contains(version),
              document["workspaces"] is NSMutableArray
        else { throw AgentControlFailure(message: "This project's saved workspaces are in a format this app can't read.") }
        self.document = document
        for workspace in all { try Self.prepare(workspace, from: version) }
        document["version"] = Self.version
    }

    func encoded() throws -> Data {
        let data = try JSONSerialization.data(withJSONObject: document)
        guard data.count <= Self.maxWriteBytes else {
            throw AgentControlFailure(message: "The saved layout is too large to update from this device.")
        }
        return data
    }

    // MARK: Reading

    /// The saved workspaces in sidebar order, as the desktop lists them: each pane's tabs in order.
    var summaries: [SavedWorkspace] {
        all.compactMap { workspace in
            guard let id = workspace["id"] as? String, !id.hasPrefix(Self.hiddenPrefix) else { return nil }
            let panes = Self.panes(of: workspace).map(Self.tabs)
            return SavedWorkspace(
                id: id, worktreeId: workspace["worktreeId"] as? String,
                panes: panes.map { $0.map { tab in
                    if tab["kind"] as? String == "agent", let agent = tab["agentId"] as? String { return agent }
                    return tab["kind"] as? String == "empty" ? nil : ""
                } },
                browserTabs: panes.joined().compactMap(Self.browserTab),
                simulators: panes.joined().compactMap(Self.simulator))
        }
    }

    /// The workspace holding `agent`; an agent in none is shown alone in one of its own.
    func layout(agent: String, worktree: String?) -> AgentWorkspaceLayout {
        Self.projected(find(agent: agent, worktree: worktree).workspace)
    }

    /// A saved workspace by its ID, for one that holds no agent (only browser or simulator tabs, say).
    func layout(workspace id: String) throws -> AgentWorkspaceLayout {
        guard !id.hasPrefix(Self.hiddenPrefix), let workspace = all.first(where: { $0["id"] as? String == id }) else {
            throw AgentControlFailure(message: "That workspace is no longer saved. Refresh and choose it again.")
        }
        return Self.projected(workspace)
    }

    /// A workspace's browser tab: the daemon tab it names, its page, and the daemon tabs that the
    /// layout's other browser tabs show.
    func browser(at place: BrowserPlace) throws -> (tab: String?, url: String?, others: Set<String>) {
        let found = try browserNode(place)
        let others = all.flatMap(Self.panes).flatMap(Self.tabs).filter { $0 !== found }.compactMap(Self.browserTab)
        return (Self.browserTab(found), found["url"] as? String, Set(others))
    }

    private func browserNode(_ place: BrowserPlace) throws -> NSMutableDictionary {
        let workspace = all.first { $0["id"] as? String == place.workspace }
        guard let tab = workspace.map(Self.panes)?.flatMap(Self.tabs).first(where: { Self.integer($0["id"]) == place.surface }),
              tab["kind"] as? String == "browser"
        else { throw AgentControlFailure(message: "This browser tab is no longer in its workspace.") }
        return tab
    }

    // MARK: Changing

    /// Shows the daemon tab `tab` in a browser tab.
    func setBrowser(_ tab: String, at place: BrowserPlace) throws {
        try browserNode(place)["browserTab"] = tab
    }

    /// Shows a tab. False when it is already the one shown.
    func select(_ selection: AgentWorkspaceLayout.Selection, workspace: String, anchor: String, worktree: String?) throws -> Bool {
        let (target, pane, _) = try self.target(workspace: workspace, anchor: anchor, leaf: selection.leafId, worktree: worktree)
        guard Self.tabs(pane).contains(where: { Self.integer($0["id"]) == selection.surfaceId }) else {
            throw AgentControlFailure(message: "The target tab changed. Refresh and choose it again.")
        }
        if Self.integer(target["focusedLeafId"]) == selection.leafId, Self.integer(pane["activeTabId"]) == selection.surfaceId {
            return false
        }
        target["focusedLeafId"] = selection.leafId
        pane["activeTabId"] = selection.surfaceId
        return true
    }

    /// Whether a launch can go where `placement` says, and whether that workspace is saved.
    func validate(_ placement: AgentWorkspacePlacement, worktree: String?) throws -> Bool {
        // On a copy, with the longest agent ID a launch can answer, so the write is sure to fit.
        let copy = try Self(JSONSerialization.data(withJSONObject: document))
        let (workspace, pane, saved) = try copy.target(
            workspace: placement.workspaceId, anchor: placement.anchorAgentId, leaf: placement.leafId,
            worktree: worktree, splitting: placement.action == .splitBelow)
        try Self.insert(String(repeating: "a", count: 128), in: workspace, pane, placement.action)
        if !saved { copy.workspaces.add(workspace) }
        _ = try copy.encoded()
        return saved
    }

    /// Puts a launched agent where `placement` says. False when it is there already, so repeating a
    /// write never makes another pane or undoes a later move.
    func place(_ agent: String, _ placement: AgentWorkspacePlacement, worktree: String?, requireSaved: Bool) throws -> Bool {
        let current = all.first { Self.holds($0, agent: agent) }
        if let current {
            if current["id"] as? String == placement.workspaceId { return false }
            // The desktop may have given the new agent a workspace of its own first; that one goes.
            guard current["id"] as? String == "ws-\(agent)", let leaf = current["tree"] as? NSMutableDictionary,
                  leaf["type"] as? String == "leaf", Self.tabs(leaf).count == 1, current["worktreeId"] as? String == worktree
            else { throw AgentControlFailure(message: "The new agent already belongs to another workspace.") }
        }
        let (workspace, pane, saved) = try target(
            workspace: placement.workspaceId, anchor: placement.anchorAgentId, leaf: placement.leafId,
            worktree: worktree, splitting: placement.action == .splitBelow, requireSaved: requireSaved)
        try Self.insert(agent, in: workspace, pane, placement.action)
        if let current {
            workspaces.removeObject(identicalTo: current)
            if let id = current["id"] as? String, document["activeWorkspaceId"] as? String == id {
                document["activeWorkspaceId"] = workspace["id"]
            }
        }
        if !saved { workspaces.add(workspace) }
        return true
    }

    private func target(
        workspace id: String, anchor: String, leaf: Int, worktree: String?, splitting: Bool = false, requireSaved: Bool = false
    ) throws -> (workspace: NSMutableDictionary, pane: NSMutableDictionary, saved: Bool) {
        let (workspace, saved) = find(agent: anchor, worktree: worktree)
        guard workspace["id"] as? String == id,
              saved || !(requireSaved || all.contains { $0["id"] as? String == id })
        else { throw AgentControlFailure(message: "The target workspace changed. Refresh and choose it again.") }
        let panes = Self.panes(of: workspace)
        guard let pane = panes.first(where: { Self.integer($0["leafId"]) == leaf }) else {
            throw AgentControlFailure(message: "The target pane changed. Refresh and choose it again.")
        }
        guard !splitting || panes.count < Self.maxPanes else {
            throw AgentControlFailure(message: "This workspace already has six panes.")
        }
        return (workspace, pane, saved)
    }

    private func find(agent: String, worktree: String?) -> (workspace: NSMutableDictionary, saved: Bool) {
        if let saved = all.first(where: { $0["worktreeId"] as? String == worktree && Self.holds($0, agent: agent) }) {
            return (saved, true)
        }
        let leaf: NSMutableDictionary = [
            "type": "leaf", "leafId": 0, "activeTabId": 0,
            "tabs": NSMutableArray(object: ["id": 0, "kind": "agent", "agentId": agent] as NSMutableDictionary),
        ]
        let own: NSMutableDictionary = ["id": "ws-\(agent)", "focusedLeafId": 0, "nextLeafId": 1, "nextSurfaceId": 1, "tree": leaf]
        if let worktree { own["worktreeId"] = worktree }
        return (own, false)
    }

    // MARK: Nodes

    private static func panes(of workspace: NSMutableDictionary) -> [NSMutableDictionary] {
        func leaves(_ node: Any?) -> [NSMutableDictionary] {
            guard let node = node as? NSMutableDictionary else { return [] }
            return node["type"] as? String == "leaf" ? [node] : leaves(node["first"]) + leaves(node["second"])
        }
        return leaves(workspace["tree"])
    }

    private static func tabs(_ pane: NSMutableDictionary) -> [NSMutableDictionary] {
        (pane["tabs"] as? NSMutableArray)?.compactMap { $0 as? NSMutableDictionary } ?? []
    }

    private static func holds(_ workspace: NSMutableDictionary, agent: String) -> Bool {
        panes(of: workspace).contains { tabs($0).contains { $0["kind"] as? String == "agent" && $0["agentId"] as? String == agent } }
    }

    /// The daemon tab a browser tab shows, once it has opened one.
    private static func browserTab(_ tab: NSMutableDictionary) -> String? {
        guard tab["kind"] as? String == "browser", let id = tab["browserTab"] as? String, !id.isEmpty else { return nil }
        return id
    }

    /// The simulator a simulator tab shows, once one is chosen.
    private static func simulator(_ tab: NSMutableDictionary) -> String? {
        guard tab["kind"] as? String == "simulator", let id = tab["simId"] as? String, !id.isEmpty else { return nil }
        return id
    }

    private static func projected(_ workspace: NSMutableDictionary) -> AgentWorkspaceLayout {
        let panes = panes(of: workspace)
        return AgentWorkspaceLayout(
            id: workspace["id"] as? String ?? "", focusedLeafId: integer(workspace["focusedLeafId"]) ?? 0,
            canSplit: panes.count < maxPanes,
            panes: panes.map { pane in
                AgentWorkspaceLayout.Pane(
                    leafId: integer(pane["leafId"]) ?? 0, activeTabId: integer(pane["activeTabId"]),
                    tabs: tabs(pane).map { tab in
                        let browser = browserTab(tab), simulator = simulator(tab)
                        return AgentWorkspaceLayout.Tab(
                            id: integer(tab["id"]) ?? 0, kind: tab["kind"] as? String ?? "empty",
                            agentId: tab["agentId"] as? String, path: tab["path"] as? String,
                            browserTab: browser, url: browser == nil ? nil : tab["url"] as? String,
                            simId: simulator, simName: simulator == nil ? nil : tab["simName"] as? String)
                    })
            })
    }

    private static func insert(
        _ agent: String, in workspace: NSMutableDictionary, _ pane: NSMutableDictionary, _ action: AgentWorkspacePlacement.Action
    ) throws {
        let tabID = try allocate("nextSurfaceId", in: workspace)
        let tab: NSMutableDictionary = ["id": tabID, "kind": "agent", "agentId": agent]
        switch action {
        case .splitBelow:
            let leafID = try allocate("nextLeafId", in: workspace)
            let original = NSMutableDictionary(dictionary: pane)
            pane.removeAllObjects()
            pane.addEntries(from: [
                "type": "split", "axis": "horizontal", "ratio": 0.5, "first": original,
                "second": ["type": "leaf", "leafId": leafID, "activeTabId": tabID, "tabs": NSMutableArray(object: tab)] as NSMutableDictionary,
            ])
            workspace["focusedLeafId"] = leafID
        case .tab:
            let active = tabs(pane).firstIndex { integer($0["id"]) == integer(pane["activeTabId"]) }
            let list = pane["tabs"] as? NSMutableArray ?? NSMutableArray()
            list.insert(tab, at: active.map { $0 + 1 } ?? list.count)
            pane["tabs"] = list
            pane["activeTabId"] = tabID
            workspace["focusedLeafId"] = pane["leafId"]
        }
    }

    private static func allocate(_ counter: String, in workspace: NSMutableDictionary) throws -> Int {
        guard let next = integer(workspace[counter]), next < maxID else { throw unreadable }
        workspace[counter] = next + 1
        return next
    }

    /// Checks a workspace's IDs, moves its counters past them, and gives version 2's panes tabs.
    private static func prepare(_ workspace: NSMutableDictionary, from version: Int) throws {
        func counter(_ key: String) throws -> Int {
            guard let value = workspace[key] else { return 0 }
            guard let id = integer(value), (0...maxID).contains(id) else { throw unreadable }
            return id
        }
        func after(_ id: Any?) throws -> Int {
            guard let id = integer(id), (0...maxID).contains(id) else { throw unreadable }
            return min(id + 1, maxID)
        }
        var leaf = try counter("nextLeafId"), surface = try counter("nextSurfaceId")
        for pane in panes(of: workspace) {
            if version == 2, pane["leafId"] == nil || pane["leafId"] is NSNull { pane["leafId"] = leaf }
            leaf = max(leaf, try after(pane["leafId"]))
            if version == 2 {
                if let first = tabs(pane).first {
                    if integer(pane["activeTabId"]) == nil { pane["activeTabId"] = first["id"] }
                } else {
                    let file = (workspace["filePanes"] as? [NSDictionary])?.first { integer($0["leafId"]) == integer(pane["leafId"]) }
                    let tab: NSMutableDictionary = ["id": surface, "kind": "empty"]
                    if let agent = pane["agentId"] as? String { tab.addEntries(from: ["kind": "agent", "agentId": agent]) }
                    else if let path = file?["path"] { tab.addEntries(from: ["kind": "file", "path": path]) }
                    pane["activeTabId"] = surface
                    pane["tabs"] = NSMutableArray(object: tab)
                }
                pane.removeObject(forKey: "agentId")
            }
            guard let list = pane["tabs"] as? NSMutableArray else { throw unreadable }
            for tab in list { surface = max(surface, try after((tab as? NSMutableDictionary)?["id"])) }
        }
        workspace["nextLeafId"] = leaf
        workspace["nextSurfaceId"] = surface
        if version == 2 { workspace.removeObject(forKey: "filePanes") }
    }

    private static let unreadable = AgentControlFailure(message: "This project's saved workspaces have an invalid pane or tab.")

    private static func integer(_ value: Any?) -> Int? {
        guard let number = value as? NSNumber, CFGetTypeID(number) != CFBooleanGetTypeID() else { return nil }
        return number as? Int
    }
}
