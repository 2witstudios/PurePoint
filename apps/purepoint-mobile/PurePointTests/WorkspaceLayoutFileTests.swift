import XCTest
@testable import PurePoint

/// The saved workspaces a phone or tablet reads and changes, on the files every client shares
/// (docs/reference/fixtures/workspaces).
final class WorkspaceLayoutFileTests: XCTestCase {
    private static let fixtures = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("docs/reference/fixtures/workspaces")

    private func fixture(_ version: Int) throws -> [String: Any] {
        let url = Self.fixtures.appendingPathComponent("v\(version).json")
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: url.path), "the shared files are only readable from the source tree")
        return try XCTUnwrap(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
    }
    private func file(_ document: [String: Any]) throws -> WorkspaceLayoutFile {
        try WorkspaceLayoutFile(JSONSerialization.data(withJSONObject: document))
    }
    private func object(_ file: WorkspaceLayoutFile) throws -> [String: Any] {
        try XCTUnwrap(JSONSerialization.jsonObject(with: file.encoded()) as? [String: Any])
    }
    private func workspaces(_ document: [String: Any]) -> [[String: Any]] { document["workspaces"] as! [[String: Any]] }
    private func leaf(_ id: Int, _ tabs: [[String: Any]]) -> [String: Any] {
        ["type": "leaf", "leafId": id, "activeTabId": tabs.first?["id"] as Any, "tabs": tabs]
    }
    private func refuses(_ message: String, line: UInt = #line, _ body: () throws -> Any) {
        XCTAssertThrowsError(try body(), line: line) {
            XCTAssertTrue(($0 as? AgentControlFailure)?.message.contains(message) == true, "\($0)", line: line)
        }
    }
    private func placement(_ anchor: String, _ leaf: Int, _ action: AgentWorkspacePlacement.Action, workspace: String = "ws-ag-a") -> AgentWorkspacePlacement {
        AgentWorkspacePlacement(workspaceId: workspace, anchorAgentId: anchor, leafId: leaf, action: action)
    }

    func testGivenAProjectRootThePathShouldFollowItsMachinesOwnRules() {
        XCTAssertEqual(WorkspaceLayoutFile.path(project: "/projects/demo/"), "/projects/demo/.pu/workspaces.json")
        XCTAssertEqual(WorkspaceLayoutFile.path(project: "/projects/demo\\"), "/projects/demo\\/.pu/workspaces.json", "a Unix name may end in a backslash")
        XCTAssertEqual(WorkspaceLayoutFile.path(project: #"C:\demo\"#), #"C:\demo/.pu/workspaces.json"#)
    }

    func testGivenVersion2ItsPanesShouldGetTabs() throws {
        let layout = try file(fixture(2)).layout(agent: "ag-a", worktree: "wt-1")
        XCTAssertEqual(layout.id, "ws-ag-a")
        XCTAssertEqual(layout.panes.map { $0.tabs.map(\.kind) }, [["agent"], ["file"], ["empty"]])
        XCTAssertEqual(try file(fixture(2)).layout(agent: "ag-unrelated", worktree: "wt-1").id, "ws-ag-unrelated", "an agent in no workspace is alone in its own")
    }

    func testGivenVersion2sImplicitIDsTheyShouldFollowTheSavedCounters() throws {
        let old = try file(["version": 2, "workspaces": [[
            "id": "ws-ag-a", "nextLeafId": 9, "focusedLeafId": 9, "nextSurfaceId": 13, "filePanes": [["leafId": 9, "path": "notes.md"]],
            "tree": ["type": "split", "axis": "horizontal", "ratio": 0.3,
                     "first": ["type": "leaf", "leafId": 0, "agentId": "ag-a"], "second": ["type": "leaf"]] as [String: Any],
        ] as [String: Any]]])
        let layout = old.layout(agent: "ag-a", worktree: nil)
        XCTAssertEqual(layout.focusedLeafId, 9)
        XCTAssertEqual(layout.panes, [
            .init(leafId: 0, activeTabId: 13, tabs: [.init(id: 13, kind: "agent", agentId: "ag-a", path: nil)]),
            .init(leafId: 9, activeTabId: 14, tabs: [.init(id: 14, kind: "file", agentId: nil, path: "notes.md")]),
        ])
        let saved = workspaces(try object(old))[0]
        XCTAssertEqual(saved["nextSurfaceId"] as? Int, 15)
        XCTAssertEqual(saved["nextLeafId"] as? Int, 10)
        XCTAssertNil(saved["filePanes"])
    }

    func testGivenSavedWorkspacesTheSummariesShouldKeepTheirOrderAndNameNoFile() throws {
        var document = try fixture(4)
        document["workspaces"] = workspaces(document) + [["id": "ws-ag-c", "tree": leaf(0, [["id": 0, "kind": "agent", "agentId": "ag-c"]])]]
        let summaries = try file(document).summaries
        XCTAssertEqual(summaries, [
            SavedWorkspace(id: "ws-ag-a", worktreeId: "wt-1", panes: [["ag-a", ""], ["ag-b"], [nil, ""]], browserTabs: [], simulators: []),
            SavedWorkspace(id: "ws-ag-c", worktreeId: nil, panes: [["ag-c"]], browserTabs: [], simulators: []),
        ], "Point Guard's old workspace isn't listed")
    }

    func testGivenBrowserTabsAWorkspaceWithoutAgentsShouldOpenByItsID() throws {
        var document = try fixture(4)
        document["workspaces"] = workspaces(document) + [[
            "id": "ws-browser", "worktreeId": "wt-1", "focusedLeafId": 0,
            "tree": ["type": "split",
                     "first": leaf(0, [["id": 0, "kind": "browser", "browserTab": "T-1", "url": "http://localhost:3000/"]]),
                     // A browser tab that has not opened its daemon tab yet names none.
                     "second": leaf(1, [["id": 1, "kind": "browser", "browserTab": "T-2", "url": "https://example.com/"], ["id": 2, "kind": "browser"]])] as [String: Any],
        ] as [String: Any]]
        let saved = try file(document)
        XCTAssertEqual(saved.summaries.last, SavedWorkspace(id: "ws-browser", worktreeId: "wt-1", panes: [[""], ["", ""]], browserTabs: ["T-1", "T-2"], simulators: []))
        let layout = try saved.layout(workspace: "ws-browser")
        XCTAssertEqual(layout.panes[0].tabs[0].url, "http://localhost:3000/")
        XCTAssertEqual(layout.panes[1].tabs.map(\.browserTab), ["T-2", nil])
        refuses("no longer saved") { try saved.layout(workspace: "ws-missing") }
        refuses("no longer saved") { try saved.layout(workspace: "ws-point-guard:/Users/dev/project") }
    }

    func testGivenSimulatorTabsTheyShouldBeReadAndKeptAsTheDesktopSavedThem() throws {
        let document = try fixture(5)
        let saved = try file(document)
        XCTAssertEqual(saved.summaries, [
            SavedWorkspace(id: "ws-ag-a", worktreeId: nil, panes: [["ag-a"], ["", ""]], browserTabs: [], simulators: ["S1"]),
        ])
        let tabs = try saved.layout(workspace: "ws-ag-a").panes[1].tabs
        XCTAssertEqual(tabs.map(\.kind), ["simulator", "simulator"])
        XCTAssertEqual(tabs.map(\.simId), ["S1", nil], "the second is still choosing")
        XCTAssertEqual(tabs[0].simName, "iPhone 17")
        XCTAssertEqual(try object(saved) as NSDictionary, document as NSDictionary)
    }

    func testGivenASelectionItShouldBeSavedOnceAndCheckedAgainstTheLayout() throws {
        let saved = try file(fixture(4))
        let selection = AgentWorkspaceLayout.Selection(leafId: 0, surfaceId: 3)
        XCTAssertTrue(try saved.select(selection, workspace: "ws-ag-a", anchor: "ag-b", worktree: "wt-1"))
        let reopened = try file(object(saved))
        let after = reopened.layout(agent: "ag-a", worktree: "wt-1")
        XCTAssertEqual(after.focusedLeafId, 0)
        XCTAssertEqual(after.panes[0].activeTabId, 3)
        XCTAssertEqual(after.panes.map(\.tabs), try file(fixture(4)).layout(agent: "ag-a", worktree: "wt-1").panes.map(\.tabs))
        XCTAssertFalse(try reopened.select(selection, workspace: "ws-ag-a", anchor: "ag-b", worktree: "wt-1"), "nothing to write")
        refuses("tab changed") { try reopened.select(.init(leafId: 1, surfaceId: 3), workspace: "ws-ag-a", anchor: "ag-b", worktree: "wt-1") }
        refuses("workspace changed") { try reopened.select(selection, workspace: "ws-ag-a", anchor: "ag-b", worktree: "wt-other") }
    }

    func testGivenATabPlacementItShouldGoAfterTheOpenOneAndOnlyOnce() throws {
        let saved = try file(fixture(4))
        XCTAssertTrue(try saved.validate(placement("ag-a", 0, .tab), worktree: "wt-1"), "it is saved")
        XCTAssertEqual(try object(saved) as NSDictionary, try object(file(fixture(4))) as NSDictionary, "checking changes nothing")
        XCTAssertTrue(try saved.place("ag-new", placement("ag-a", 0, .tab), worktree: "wt-1", requireSaved: true))
        let restored = try file(object(saved))
        let layout = restored.layout(agent: "ag-new", worktree: "wt-1")
        XCTAssertEqual(layout.focusedLeafId, 0)
        XCTAssertEqual(layout.panes[0].tabs.map(\.id), [0, 3, 5])
        XCTAssertEqual(layout.panes[0].activeTabId, 5)
        XCTAssertFalse(try restored.place("ag-new", placement("ag-a", 0, .tab), worktree: "wt-1", requireSaved: true))
    }

    func testGivenASplitOnlyItsPaneShouldChange() throws {
        let saved = try file(fixture(4))
        XCTAssertTrue(try saved.place("ag-new", placement("ag-b", 1, .splitBelow), worktree: "wt-1", requireSaved: true))
        let layout = saved.layout(agent: "ag-new", worktree: "wt-1")
        XCTAssertEqual(layout.panes.map(\.leafId), [0, 1, 3, 2])
        XCTAssertEqual(layout.focusedLeafId, 3)
        XCTAssertEqual(layout.panes[2].tabs[0].agentId, "ag-new")
        XCTAssertEqual(workspaces(try object(saved))[1] as NSDictionary, workspaces(try fixture(4))[1] as NSDictionary, "other workspaces stay as they were")
    }

    /// The desktop gives an agent it hears of first a workspace of its own.
    func testGivenTheDesktopPlacedTheAgentAloneItsOwnWorkspaceShouldGo() throws {
        var document = try fixture(4)
        document["workspaces"] = workspaces(document) + [["id": "ws-ag-new", "worktreeId": "wt-1", "tree": leaf(0, [["id": 0, "kind": "agent", "agentId": "ag-new"]])]]
        document["activeWorkspaceId"] = "ws-ag-new"
        let saved = try file(document)
        XCTAssertTrue(try saved.place("ag-new", placement("ag-a", 0, .tab), worktree: "wt-1", requireSaved: true))
        let written = try object(saved)
        XCTAssertFalse(workspaces(written).contains { $0["id"] as? String == "ws-ag-new" })
        XCTAssertEqual(written["activeWorkspaceId"] as? String, "ws-ag-a")
        refuses("another workspace") { try saved.place("ag-b", placement("ag-x", 0, .tab, workspace: "ws-ag-x"), worktree: "wt-1", requireSaved: false) }
    }

    func testGivenNoFileAPlacementShouldSaveTheAnchorsWorkspace() throws {
        let empty = try WorkspaceLayoutFile(nil)
        XCTAssertFalse(try empty.validate(placement("ag-a", 0, .splitBelow), worktree: nil), "it isn't saved")
        refuses("workspace changed") { try empty.place("ag-new", placement("ag-a", 0, .splitBelow), worktree: nil, requireSaved: true) }
        XCTAssertTrue(try empty.place("ag-new", placement("ag-a", 0, .splitBelow), worktree: nil, requireSaved: false))
        let written = try object(empty)
        XCTAssertEqual(written["version"] as? Int, 5)
        XCTAssertEqual(try file(written).summaries.map(\.panes), [[["ag-a"], ["ag-new"]]])
    }

    func testGivenAChangedTargetOrAFullWorkspaceThePlacementShouldBeRefused() throws {
        let saved = try file(fixture(4))
        refuses("pane changed") { try saved.validate(placement("ag-a", 99, .tab), worktree: "wt-1") }
        refuses("workspace changed") { try saved.validate(placement("ag-a", 0, .tab), worktree: "wt-other") }
        for index in 0..<3 { _ = try saved.place("ag-\(index)", placement("ag-a", 0, .splitBelow), worktree: "wt-1", requireSaved: true) }
        XCTAssertFalse(saved.layout(agent: "ag-a", worktree: "wt-1").canSplit)
        refuses("six panes") { try saved.validate(placement("ag-a", 0, .splitBelow), worktree: "wt-1") }
        XCTAssertTrue(try saved.validate(placement("ag-a", 0, .tab), worktree: "wt-1"))
    }

    func testGivenAFileThisAppCannotReadItShouldBeRefusedWhole() throws {
        refuses("can't read") { try self.file(["version": 6, "workspaces": [Any]()]) }
        refuses("can't read") { try self.file(["version": 4]) }
        for version in 2...5 {
            for counter in ["nextLeafId", "nextSurfaceId"] {
                for bad: Any in ["invalid", -1, 0.5, true, 9_007_199_254_740_992] {
                    var document = try fixture(4)
                    var all = workspaces(document)
                    all[0][counter] = bad
                    document["workspaces"] = all
                    document["version"] = version
                    refuses("invalid pane or tab") { try self.file(document) }
                }
            }
        }
        for counter in ["nextLeafId", "nextSurfaceId"] {
            var document = try fixture(4)
            var all = workspaces(document)
            all[0][counter] = 9_007_199_254_740_991
            document["workspaces"] = all
            refuses("invalid pane or tab") { try self.file(document).validate(self.placement("ag-a", 0, .splitBelow), worktree: "wt-1") }
        }
    }
}
