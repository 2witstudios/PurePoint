#if os(macOS)
import Foundation
import Testing

@testable import PurePoint

/// PERF-LAUNCH-1: the sidebar and last workspace are drawn from disk before the daemon answers.
struct LaunchSnapshotTests {
    // MARK: - Project registry

    @Test func givenDaemonRegistryShouldListRegisteredProjectsInItsOrder() {
        let data = Data(#"{"registered":["/b","/a","/c"],"removed":["/z"]}"#.utf8)
        #expect(LaunchSnapshot.registeredProjects(from: data) == ["/b", "/a", "/c"])
    }

    @Test func givenLegacyRegistryShouldListItsProjects() {
        let data = Data(#"["/b","/a"]"#.utf8)
        #expect(LaunchSnapshot.registeredProjects(from: data) == ["/b", "/a"])
    }

    @Test func givenRepeatedOrRelativeRootsShouldKeepTheFirstOfEachAbsoluteRoot() {
        let data = Data(#"{"registered":["/b","/a","/b","relative"],"removed":[]}"#.utf8)
        #expect(LaunchSnapshot.registeredProjects(from: data) == ["/b", "/a"])
    }

    @Test func givenUnreadableRegistryShouldListNothing() {
        #expect(LaunchSnapshot.registeredProjects(from: Data("not json".utf8)).isEmpty)
    }

    // MARK: - Manifest

    @Test func givenObjectShouldReadItsKeysInDocumentOrder() {
        let data = Data(
            #"{"a":1,"worktreesById":{"wt-z":{"k":"}{\"x"},"wt-a":{"n":[1,{"wt-q":2}]},"wt-m":{}},"b":{"wt-no":1}}"#.utf8)
        #expect(LaunchSnapshot.orderedKeys(ofObject: "worktreesById", in: data) == ["wt-z", "wt-a", "wt-m"])
    }

    @Test func givenManifestShouldListWorktreesInTheDaemonsOrderAndRootAgentsByStart() throws {
        let snapshot = try #require(LaunchSnapshot.workspaceSnapshot(manifestData: Self.manifest))
        // The daemon reports worktrees in manifest order and root agents by start time.
        #expect(snapshot.worktrees.map(\.id) == ["wt-z", "wt-a"])
        #expect(snapshot.rootAgents.map(\.id) == ["ag-early", "ag-late"])
        #expect(snapshot.worktrees[0].agents.map(\.id) == ["ag-wt"])
        #expect(snapshot.rootAgents[1].suspended)
    }

    @Test func givenManifestFromAnotherVersionShouldGiveNoSnapshot() {
        let data = Data(#"{"version":1,"projectRoot":"/p","worktreesById":{},"createdAt":"","updatedAt":""}"#.utf8)
        #expect(LaunchSnapshot.workspaceSnapshot(manifestData: data) == nil)
    }

    // MARK: - Reading a launch from disk

    @Test func givenProjectsOnDiskShouldReadEachWithoutWritingAnything() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("launch-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        let project = dir.appendingPathComponent("project")
        let pu = project.appendingPathComponent(".pu")
        try FileManager.default.createDirectory(at: pu, withIntermediateDirectories: true)
        try Self.manifest.write(to: pu.appendingPathComponent(DaemonWorkspaceService.manifestFilename))
        let missing = dir.appendingPathComponent("unmounted").path
        let registry = dir.appendingPathComponent("daemon.sock.projects.json")
        try Data(#"{"registered":["\#(project.path)","\#(missing)"],"removed":[]}"#.utf8).write(to: registry)
        let before = try Self.listing(dir)

        // A generous deadline: this checks what is read, not how fast (a loaded CI host can
        // start the read late).
        let launch = LaunchSnapshot.read(registryPath: registry.path, deadline: .seconds(30), isTooBroad: { _ in false })

        #expect(launch.map(\.root) == [project.path])
        #expect(launch.first?.snapshot?.worktrees.map(\.id) == ["wt-z", "wt-a"])
        #expect(try Self.listing(dir) == before)
    }

    @Test func givenOneProjectOnAHungVolumeShouldReadTheOthersByTheDeadline() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("launch-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: dir) }
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let registry = dir.appendingPathComponent("daemon.sock.projects.json")
        try Data(#"{"registered":["/hung","/a","/b"],"removed":[]}"#.utf8).write(to: registry)
        let release = DispatchSemaphore(value: 0)
        defer { release.signal() }

        let started = ContinuousClock.now
        let launch = LaunchSnapshot.read(
            registryPath: registry.path, deadline: .seconds(10), isTooBroad: { _ in false },
            readProject: { root in
                if root == "/hung" { release.wait() }
                return LaunchSnapshot.Project(root: root, snapshot: nil, layout: nil)
            })

        #expect(launch.map(\.root) == ["/a", "/b"])
        // The hung read never returns; the launch still ends near the deadline.
        #expect(ContinuousClock.now - started < .seconds(20))
    }

    private static func listing(_ dir: URL) throws -> [String: Date] {
        var result: [String: Date] = [:]
        let enumerator = FileManager.default.enumerator(at: dir, includingPropertiesForKeys: [.contentModificationDateKey])
        while let url = enumerator?.nextObject() as? URL {
            result[url.path] = try url.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        }
        return result
    }

    private static let manifest = Data(
        #"""
        {"version":2,"projectRoot":"/p","createdAt":"2026-01-01T00:00:00Z","updatedAt":"2026-01-01T00:00:00Z",
         "worktreesById":{
           "wt-z":{"id":"wt-z","name":"z","path":"/p/.pu/worktrees/wt-z","branch":"pu/z","status":"active",
                   "createdAt":"2026-01-02T00:00:00Z",
                   "agents":{"ag-wt":{"id":"ag-wt","name":"w","agentType":"claude","status":"suspended",
                                      "startedAt":"2026-01-02T00:00:00Z","suspended":true}}},
           "wt-a":{"id":"wt-a","name":"a","path":"/p/.pu/worktrees/wt-a","branch":"pu/a","status":"active",
                   "createdAt":"2026-01-01T00:00:00Z","agents":{}}},
         "agents":{
           "ag-late":{"id":"ag-late","name":"l","agentType":"claude","status":"suspended",
                      "startedAt":"2026-01-03T00:00:00Z","suspended":true},
           "ag-early":{"id":"ag-early","name":"e","agentType":"claude","status":"suspended",
                       "startedAt":"2026-01-01T00:00:00Z","suspended":true}}}
        """#.utf8)
}
#endif
