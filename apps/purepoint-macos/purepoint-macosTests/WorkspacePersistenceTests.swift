import Foundation
import Testing

@testable import PurePoint

/// How `.pu/workspaces.json` is read, migrated and written on this computer.
@MainActor @Suite struct WorkspacePersistenceTests {
    private func withRegistry(_ body: (WorkspaceRegistry, String) throws -> Void) rethrows {
        let root = NSTemporaryDirectory() + "pp-workspace-persistence-" + UUID().uuidString
        let registry = WorkspaceRegistry()
        defer {
            registry.forgetProject(root)
            try? FileManager.default.removeItem(atPath: root)
        }
        try body(registry, root)
    }

    @Test func versionThreeTabLayoutsStillLoadAndUpgradeWithoutLosingIds() throws {
        try withRegistry { _, root in
            var original = Workspace.adopting(agentId: "ag-existing", container: .projectRoot)
            original.newTab(leafId: 0, content: .file(path: root + "/notes.md"))
            original.split(leafId: 0, axis: .vertical, content: .agent("ag-sibling"))
            let url = URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: root))
            WorkspacePersistence.save([original], projectRoot: root, activeWorkspaceId: original.id)
            var document = try #require(JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
            document["version"] = 3
            try JSONSerialization.data(withJSONObject: document).write(to: url)

            let restored = WorkspacePersistence.load(projectRoot: root)
            #expect(restored == [original])
            WorkspacePersistence.save(restored, projectRoot: root, activeWorkspaceId: original.id)
            let upgraded = try JSONDecoder().decode(PersistedWorkspaceDocument.self, from: Data(contentsOf: url))
            #expect(upgraded.version == 4)
            #expect(upgraded.activeWorkspaceId == original.id)
            #expect(WorkspacePersistence.load(projectRoot: root) == [original])
        }
    }

    @Test func unsupportedNewerLayoutKeepsBothWorkspaceAndLegacyFiles() throws {
        try withRegistry { _, root in
            let layout = URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: root))
            let directory = layout.deletingLastPathComponent()
            let legacy = directory.appendingPathComponent("grid-layout.json")
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
            let newer = Data(#"{"version":900,"workspaces":{"future":"opaque"}}"#.utf8)
            let old = Data(#"{"type":"leaf","leafId":0,"agentId":"ag-old"}"#.utf8)
            try newer.write(to: layout)
            try old.write(to: legacy)

            #expect(try WorkspacePersistence.loadForRegistry(projectRoot: root).isEmpty)
            #expect(try Data(contentsOf: layout) == newer)
            #expect(try Data(contentsOf: legacy) == old)
        }
    }

    @Test func localLayoutSaveRefusesALinkedDestination() throws {
        try withRegistry { _, root in
            let layout = URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: root))
            let target = layout.deletingLastPathComponent().appendingPathComponent("saved-layout.json")
            try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
            let original = Data(#"{"version":4,"workspaces":[]}"#.utf8)
            try original.write(to: target)
            try FileManager.default.createSymbolicLink(at: layout, withDestinationURL: target)

            let revision = try LocalProjectHost.shared.stat(path: target.path).modifiedMs
            #expect(WorkspacePersistence.saveLocal(Data(), projectRoot: root, expectedModifiedMs: revision) == .skipped)
            WorkspacePersistence.clear(projectRoot: root)
            #expect(try Data(contentsOf: target) == original)
            #expect(try FileManager.default.destinationOfSymbolicLink(atPath: layout.path) == target.path)
        }
    }

    @Test func aFailedLayoutLoadPublishesNothingAndTheNextManifestRetriesIt() {
        struct Unreadable: Error {}
        var fails = true
        let registry = WorkspaceRegistry { _ in
            if fails { throw Unreadable() }
            return []
        }
        func agent(_ id: String) -> AgentModel {
            AgentModel(id: id, name: id, agentType: "terminal", status: .running, prompt: "", startedAt: "")
        }
        let root = "/tmp/pp-workspace-persistence-retry"
        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-previous")], worktrees: [])
        #expect(registry.workspacesByProject[root] == nil)
        #expect(registry.layoutErrorsByProject[root] != nil)

        fails = false
        registry.reconcile(projectRoot: root, rootAgents: [agent("ag-current")], worktrees: [])
        #expect(registry.workspaceId(forAgent: "ag-previous") == nil)
        #expect(registry.workspaceId(forAgent: "ag-current") != nil)
        #expect(registry.layoutErrorsByProject[root] == nil)
        registry.forgetProject(root)
    }

    // MARK: - Point Guard removal

    private func document(_ workspaces: String, active: String = "ws-kept", version: Int = 4) -> Data {
        Data(#"{"version":\#(version),"activeWorkspaceId":"\#(active)","future":1,"workspaces":[\#(workspaces)]}"#.utf8)
    }

    private func workspace(_ id: String, focused: Int = 0, tree: String) -> String {
        #"{"id":"\#(id)","focusedLeafId":\#(focused),"nextLeafId":9,"nextSurfaceId":90,"tree":\#(tree)}"#
    }

    private func leaf(_ id: Int, active: Int, _ tabs: String) -> String {
        #"{"type":"leaf","leafId":\#(id),"activeTabId":\#(active),"tabs":[\#(tabs)]}"#
    }

    private let chat = #"{"id":1,"kind":"point_guard"}"#
    private let agentTab = #"{"id":2,"kind":"agent","agentId":"ag-a"}"#
    private let fileTab = #"{"id":3,"kind":"file","path":"/p/a.md"}"#

    @Test func aLayoutWithoutPointGuardIsLeftAlone() {
        #expect(WorkspacePersistence.droppingPointGuard(
            document(workspace("ws-kept", tree: leaf(0, active: 2, agentTab)))) == nil)
        // Its name alone, in a file's path, is not one of its tabs.
        #expect(WorkspacePersistence.droppingPointGuard(document(workspace(
            "ws-kept", tree: leaf(0, active: 4, #"{"id":4,"kind":"file","path":"/p/point_guard.rs"}"#)))) == nil)
    }

    @Test func pointGuardWorkspacesAreDroppedWithTheirSelection() throws {
        let data = document(
            workspace("ws-kept", tree: leaf(0, active: 2, agentTab)) + ","
                + workspace("ws-point-guard:/p", tree: leaf(0, active: 1, chat + "," + fileTab)),
            active: "ws-point-guard:/p", version: 7)
        #expect(WorkspacePersistence.workspaces(from: data).map(\.id) == ["ws-kept"])

        let dropped = try #require(WorkspacePersistence.droppingPointGuard(data))
        let json = try #require(JSONSerialization.jsonObject(with: dropped) as? [String: Any])
        #expect(json["activeWorkspaceId"] == nil)
        // The version and what this build doesn't know are kept.
        #expect(json["version"] as? Int == 7)
        #expect(json["future"] as? Int == 1)
        #expect(WorkspacePersistence.droppingPointGuard(dropped) == nil)
    }

    @Test func pointGuardTabsCloseAsIfTheyHadBeenClosed() throws {
        // The active chat gives way to the tab on its left.
        let tabs = document(workspace("ws-kept", tree: leaf(0, active: 1, agentTab + "," + chat + "," + fileTab)))
        let pane = try #require(WorkspacePersistence.workspaces(from: tabs).first?.panes[0])
        #expect(pane.tabs.map(\.id) == [2, 3])
        #expect(pane.activeTabId == 2)

        // A pane that held only the chat closes, and focus moves to one that is left.
        let split = #"{"type":"split","axis":"vertical","ratio":0.5,"first":\#(leaf(0, active: 2, agentTab)),"second":\#(leaf(1, active: 1, chat))}"#
        let kept = try #require(
            WorkspacePersistence.workspaces(from: document(workspace("ws-kept", focused: 1, tree: split))).first)
        #expect(kept.root == .leaf(id: 0))
        #expect(kept.focusedLeafId == 0)
        #expect(kept.agentIds == ["ag-a"])

        // A workspace that held only the chat goes.
        let only = document(workspace("ws-chat", tree: leaf(0, active: 1, chat)), active: "ws-chat")
        #expect(WorkspacePersistence.workspaces(from: only).isEmpty)
    }

    @Test func pointGuardIsDroppedFromTheFileOnceAndItsAgentsKeepAWorkspace() throws {
        try withRegistry { registry, root in
            let url = URL(fileURLWithPath: WorkspacePersistence.filePath(projectRoot: root))
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try document(workspace("ws-point-guard:/elsewhere", tree: leaf(0, active: 1, chat + "," + agentTab))).write(to: url)
            // Drawing the last session must not write, so it waits for the registry's load.
            #expect(WorkspacePersistence.readOnlyLayout(projectRoot: root) == nil)

            let live = AgentModel(id: "ag-a", name: "a", agentType: "claude", status: .running, prompt: "", startedAt: "")
            registry.reconcile(projectRoot: root, rootAgents: [live], worktrees: [])

            #expect(registry.workspaces(forProject: root).map(\.id) == ["ws-ag-a"])
            #expect(WorkspacePersistence.droppingPointGuard(try Data(contentsOf: url)) == nil)
            #expect(WorkspacePersistence.readOnlyLayout(projectRoot: root) != nil)
        }
    }
}
