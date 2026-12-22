import Testing
import Foundation
@testable import PurePoint

struct DaemonWorkspaceServiceTests {

    #if os(macOS)
    @MainActor @Test(.timeLimit(.minutes(1)))
    func givenMissingV2ManifestShouldWatchItsCreationAndAtomicReplacement() async throws {
        let project = FileManager.default.temporaryDirectory.appendingPathComponent("manifest-watch-\(UUID())")
        defer { try? FileManager.default.removeItem(at: project) }
        let folder = project.appendingPathComponent(".pu")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let manifest = URL(fileURLWithPath: DaemonWorkspaceService().manifestPath(projectRoot: project.path))
        #expect(manifest.lastPathComponent == "manifest-v2.json")
        var snapshots: [String] = []
        let watcher = ManifestWatcher(path: manifest.path) {
            if let snapshot = try? String(contentsOf: manifest, encoding: .utf8) { snapshots.append(snapshot) }
        }
        defer { watcher.stop() }

        for expected in ["migrated", "updated"] {
            try Data(expected.utf8).write(to: manifest, options: .atomic)
            try await waitUntil { snapshots.contains(expected) }
            #expect(snapshots.contains(expected))
        }
    }

    /// Five seconds, then one more look: a blocked main thread can use them all up while the
    /// watcher's report waits for that same thread.
    @MainActor private func waitUntil(_ done: () -> Bool) async throws {
        let deadline = ContinuousClock.now + .seconds(5)
        while !done(), ContinuousClock.now < deadline { try await Task.sleep(for: .milliseconds(10)) }
        if !done() { try await Task.sleep(for: .milliseconds(500)) }
    }

    /// The kernel watches a file only some time after the watcher asks. Holding the watcher's queue
    /// makes that time long enough to write in.
    @MainActor @Test(.timeLimit(.minutes(1)), arguments: [false, true], [false, true])
    func givenAWriteBeforeTheKernelWatchesShouldStillReportIt(exists: Bool, atomic: Bool) async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent("manifest-watch-\(UUID())")
        defer { try? FileManager.default.removeItem(at: folder) }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let file = folder.appendingPathComponent("manifest-v2.json")
        if exists { try Data("old".utf8).write(to: file) }
        var snapshots: [String] = []
        let queue = DispatchQueue(label: "manifest-watch-test")
        queue.suspend()
        let watcher = ManifestWatcher(path: file.path, queue: queue) {
            if let snapshot = try? String(contentsOf: file, encoding: .utf8) { snapshots.append(snapshot) }
        }
        let written = Result { try Data("written".utf8).write(to: file, options: atomic ? .atomic : []) }
        queue.resume()
        defer { watcher.stop() }
        try written.get()
        try await waitUntil { snapshots.contains("written") }
        #expect(snapshots.contains("written"))
    }

    @MainActor @Test func givenAFileThatDoesNotChangeShouldReportNothing() async throws {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent("manifest-watch-\(UUID())")
        defer { try? FileManager.default.removeItem(at: file) }
        try Data("old".utf8).write(to: file)
        var reports = 0
        let watcher = ManifestWatcher(path: file.path) { reports += 1 }
        defer { watcher.stop() }
        try await Task.sleep(for: .milliseconds(500))
        #expect(reports == 0, "a report restarts the daemon or reloads a project")
    }
    #endif

    // Helper: decode a WorktreeEntry array from JSON
    private func decodeWorktrees(_ json: String) throws -> [WorktreeEntry] {
        try JSONDecoder().decode([WorktreeEntry].self, from: json.data(using: .utf8)!)
    }

    @Test func testParseWorktreesValid() throws {
        let entries = try decodeWorktrees(
            """
            [{"id":"wt-1","name":"feature-auth","path":"/tmp/project/.pu/worktrees/wt-1","branch":"pu/feature-auth","baseBranch":"release/next","parentWorktreeId":"wt-parent","status":"active","agents":{"ag-1":{"id":"ag-1","name":"claude-1","agentType":"claude","status":"running","prompt":"add auth","startedAt":"2026-01-01T00:00:00Z"}},"createdAt":"2026-01-01T00:00:00Z"}]
            """)

        let models = DaemonWorkspaceService.parseWorktrees(entries)
        #expect(models.count == 1)
        #expect(models[0].id == "wt-1")
        #expect(models[0].name == "feature-auth")
        #expect(models[0].branch == "pu/feature-auth")
        #expect(models[0].baseBranch == "release/next")
        #expect(models[0].parentWorktreeId == "wt-parent")
        #expect(models[0].status == "active")
        #expect(models[0].agents.count == 1)
        #expect(models[0].agents[0].id == "ag-1")
    }

    @Test func testParseWorktreesMissingFieldsFailsDecode() {
        // Missing required "branch" field — entire status_report fails to decode
        let json = """
            {"type":"status_report","worktrees":[{"id":"wt-1","name":"test","path":"/tmp","status":"active","agents":{},"createdAt":"2026-01-01T00:00:00Z"}],"agents":[]}
            """.data(using: .utf8)!

        let response = DaemonClient.parse(json)
        guard case .unknown(let type) = response else {
            Issue.record("expected parse_error for malformed worktree, got \(response)")
            return
        }
        #expect(type == "parse_error")
    }

    @Test func testParseWorktreesEmpty() {
        let models = DaemonWorkspaceService.parseWorktrees([])
        #expect(models.isEmpty)
    }

    @Test func testParseWorktreesNoAgents() throws {
        let entries = try decodeWorktrees(
            """
            [{"id":"wt-1","name":"empty-wt","path":"/tmp/project/.pu/worktrees/wt-1","branch":"pu/empty","status":"active","agents":{},"createdAt":"2026-01-01T00:00:00Z"}]
            """)

        let models = DaemonWorkspaceService.parseWorktrees(entries)
        #expect(models.count == 1)
        #expect(models[0].agents.isEmpty)
    }
}
