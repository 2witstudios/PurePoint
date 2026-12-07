import Foundation
import Observation
import Testing
@testable import PurePoint

// PERF-NAV-3 and PERF-NAV-4: a revisited worktree shows its last Files rows and review from
// an app-owned cache on the first frame, then refreshes in the background.

/// Records whether an observed property was written.
private final class ChangeFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var fired = false
    var value: Bool { lock.withLock { fired } }
    func set() { lock.withLock { fired = true } }
}

@MainActor
private func publishes(_ read: () -> Void, during action: () async throws -> Void) async rethrows -> Bool {
    let flag = ChangeFlag()
    withObservationTracking(read) { flag.set() }
    try await action()
    return flag.value
}

#if os(macOS)
// Real git fixtures: no `Process` on iOS, where every tree is remote.
private func git(_ args: [String], at path: String) throws {
    let process = Process()
    process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
    process.arguments = ["-C", path] + args
    process.standardOutput = FileHandle.nullDevice
    process.standardError = FileHandle.nullDevice
    try process.run()
    process.waitUntilExit()
    #expect(process.terminationStatus == 0, "git \(args)")
}

private func makeRepo(files: [String: String] = [:]) throws -> String {
    let root = NSTemporaryDirectory() + "NavigationCacheTests-\(UUID().uuidString)"
    try FileManager.default.createDirectory(atPath: root, withIntermediateDirectories: true)
    try git(["init", "-q", "-b", "main"], at: root)
    try git(["config", "user.email", "test@example.test"], at: root)
    try git(["config", "user.name", "Test"], at: root)
    for (name, contents) in files {
        let path = (root as NSString).appendingPathComponent(name)
        try FileManager.default.createDirectory(
            atPath: (path as NSString).deletingLastPathComponent, withIntermediateDirectories: true)
        try contents.write(toFile: path, atomically: true, encoding: .utf8)
    }
    return root
}

#endif

@MainActor
private func waitUntil(timeout: Duration = .seconds(5), _ predicate: () -> Bool) async throws {
    let clock = ContinuousClock()
    let deadline = clock.now + timeout
    while !predicate() && clock.now < deadline { try await Task.sleep(for: .milliseconds(10)) }
    #expect(predicate())
}

// MARK: - LRU

@MainActor
struct LRUCacheTests {
    final class Box { let name: String; init(_ name: String) { self.name = name } }

    @Test func givenCachedKeyShouldReturnTheSameValueWithoutCreatingAnother() {
        let cache = LRUCache<String, Box>(capacity: 8)
        var created = 0
        let first = cache.value(for: "a") { created += 1; return Box("a") }
        let again = cache.value(for: "a") { created += 1; return Box("a") }
        let other = cache.value(for: "b") { created += 1; return Box("b") }
        #expect(first === again)
        #expect(first !== other)
        #expect(created == 2)
        #expect(cache.cachedValue(for: "c") == nil)
    }

    @Test func givenAFullCacheShouldEvictTheLeastRecentlyUsedEntry() {
        var evicted: [String] = []
        let cache = LRUCache<String, Box>(capacity: 2) { evicted.append($0.name) }
        let a = cache.value(for: "a") { Box("a") }
        _ = cache.value(for: "b") { Box("b") }
        // Visiting `a` again makes `b` the oldest.
        #expect(cache.value(for: "a") { Box("a2") } === a)
        _ = cache.value(for: "c") { Box("c") }
        #expect(evicted == ["b"])
        #expect(cache.count == 2)
        #expect(cache.cachedValue(for: "a") === a)
        #expect(cache.cachedValue(for: "b") == nil)
        #expect(cache.cachedValue(for: "c") != nil)
    }
}

// MARK: - Files panel (PERF-NAV-3)

@MainActor
struct WorkspaceFilesCacheHostTests {
    @Test func givenTheSamePathOnAnotherHostShouldNotShareState() {
        let cache = WorkspaceFilesCache()
        let local = cache.state(rootPath: "/srv/app", host: LocalProjectHost.shared)
        let remote = cache.state(rootPath: "/srv/app", host: UnavailableProjectHost())
        #expect(local !== remote)
        #expect(remote.host.identity == "unavailable")
    }

    @Test func givenATreeLoadShouldListDirectoriesOffTheMainThread() async throws {
        let host = ThreadRecordingHost(entries: [
            "/srv/app": [("Sources", true), ("README.md", false)],
            "/srv/app/Sources": [("main.swift", false)],
        ])
        let tree = FileTreeState()
        defer { tree.stopWatching() }
        await tree.load(worktreePath: "/srv/app", host: host).value
        tree.expandNode(try #require(tree.rootNodes.first { $0.name == "Sources" }))
        await tree.refresh().value
        #expect(tree.rootNodes.first { $0.name == "Sources" }?.children.map(\.name) == ["main.swift"])
        #expect(!host.listedOnMain.isEmpty)
        #expect(host.listedOnMain.allSatisfy { !$0 })
    }
}

#if os(macOS)
@MainActor
struct WorkspaceFilesCacheTests {
    @Test func givenARevisitShouldShowTheLastRowsAndKeepModeAndExpansion() async throws {
        let first = try makeRepo(files: ["one.txt": "1\n", "Sources/two.swift": "2\n"])
        let second = try makeRepo(files: ["other.txt": "x\n"])
        defer {
            try? FileManager.default.removeItem(atPath: first)
            try? FileManager.default.removeItem(atPath: second)
        }
        let cache = WorkspaceFilesCache()
        let a = cache.state(rootPath: first, host: LocalProjectHost.shared)
        await a.refresh()
        a.mode = .files
        a.toggleFile(try #require(a.files.first))

        let b = cache.state(rootPath: second, host: LocalProjectHost.shared)
        #expect(b !== a)
        #expect(b.rootPath == second)
        // A workspace not yet visited starts on its own defaults.
        #expect(b.mode == .changes)
        #expect(b.files.isEmpty)
        #expect(b.expandedFiles.isEmpty)

        // The return trip is synchronous: no git runs before the rows are there.
        let back = cache.state(rootPath: first, host: LocalProjectHost.shared)
        #expect(back === a)
        #expect(!back.isLoading)
        #expect(back.files.map(\.filename) == ["one.txt", "Sources/two.swift"])
        #expect(back.mode == .files)
        #expect(back.expandedFiles == ["one.txt"])
    }

    @Test func givenAnInFlightReadShouldNeverPopulateAnotherRootsPanel() async throws {
        let first = try makeRepo(files: ["a.txt": "a\n", "b.txt": "b\n"])
        let second = try makeRepo()
        defer {
            try? FileManager.default.removeItem(atPath: first)
            try? FileManager.default.removeItem(atPath: second)
        }
        let cache = WorkspaceFilesCache()
        let a = cache.state(rootPath: first, host: LocalProjectHost.shared)
        let read = Task { await a.refresh() }
        // Switch while the read for `first` is still running.
        let b = cache.state(rootPath: second, host: LocalProjectHost.shared)
        await read.value
        #expect(a.files.count == 2)
        #expect(b.files.isEmpty)
        #expect(b.isLoading)
    }

    @Test func givenAnUnchangedPollShouldNotRepublishRows() async throws {
        let root = try makeRepo(files: ["one.txt": "1\n", "two.txt": "2\n"])
        defer { try? FileManager.default.removeItem(atPath: root) }
        let state = WorkspaceFilesState(rootPath: root)
        await state.refresh()
        let file = try #require(state.files.first)
        state.toggleFile(file)
        await state.loadDiff(file)

        let quiet = await publishes({
            _ = state.files; _ = state.isLoading; _ = state.error
            _ = state.diffs; _ = state.expandedFiles; _ = state.fileErrors
        }) { await state.refresh() }
        #expect(!quiet)

        try "3\n".write(toFile: root + "/three.txt", atomically: true, encoding: .utf8)
        let changed = await publishes({ _ = state.files }) { await state.refresh() }
        #expect(changed)
        #expect(state.files.map(\.filename) == ["one.txt", "three.txt", "two.txt"])
    }

    @Test func givenAnUnchangedTreeRefreshShouldKeepTheSameNodes() async throws {
        let root = try makeRepo(files: ["one.txt": "1\n", "Sources/two.swift": "2\n"])
        defer { try? FileManager.default.removeItem(atPath: root) }
        let tree = FileTreeState()
        defer { tree.stopWatching() }
        await tree.load(worktreePath: root).value
        let nodes = tree.rootNodes
        #expect(nodes.map(\.name) == ["Sources", "one.txt"])

        let quiet = await publishes({ _ = tree.rootNodes }) { await tree.refresh().value }
        #expect(!quiet)
        #expect(zip(nodes, tree.rootNodes).allSatisfy { $0 === $1 })

        try "3\n".write(toFile: root + "/three.txt", atomically: true, encoding: .utf8)
        let changed = await publishes({ _ = tree.rootNodes }) { await tree.refresh().value }
        #expect(changed)
        #expect(tree.rootNodes.map(\.name) == ["Sources", "one.txt", "three.txt"])
    }

    @Test func givenARevisitShouldKeepExpandedFoldersInTheFilesTree() async throws {
        let root = try makeRepo(files: ["Sources/two.swift": "2\n", "one.txt": "1\n"])
        defer { try? FileManager.default.removeItem(atPath: root) }
        let cache = WorkspaceFilesCache()
        let state = cache.state(rootPath: root, host: LocalProjectHost.shared)
        state.mode = .files
        state.loadTreeIfNeeded()
        try await waitUntil { !state.fileTree.rootNodes.isEmpty }
        state.toggleFolder(try #require(state.fileTree.rootNodes.first { $0.name == "Sources" }))
        await state.fileTree.refresh().value

        // Leaving the workspace unmounts its sidebar, which stops observing.
        let mounted = Task { await state.observe() }
        try await Task.sleep(for: .milliseconds(50))
        mounted.cancel()
        await mounted.value

        let back = cache.state(rootPath: root, host: LocalProjectHost.shared)
        #expect(back === state)
        #expect(back.mode == .files)
        #expect(back.expandedFolders == ["Sources"])
        #expect(back.fileTree.rootNodes.first { $0.name == "Sources" }?.children.map(\.name) == ["two.swift"])
    }
}

#endif

/// A remote-style host that records which thread each listing runs on.
private final class ThreadRecordingHost: ProjectHost, @unchecked Sendable {
    private let lock = NSLock()
    private let entries: [String: [(String, Bool)]]
    private var threads: [Bool] = []

    init(entries: [String: [(String, Bool)]]) { self.entries = entries }

    var listedOnMain: [Bool] { lock.withLock { threads } }
    var isLocal: Bool { false }
    var identity: String { "machine:threads" }

    func list(directory: String) throws -> [HostFileEntry] {
        lock.withLock { threads.append(Thread.isMainThread) }
        return (entries[directory] ?? []).map { name, isDirectory in
            HostFileEntry(
                name: name, path: directory + "/" + name, isDirectory: isDirectory, isSymlink: false, size: 0,
                modifiedMs: 0, ignored: false)
        }
    }
    func listRecursive(root: String, limit: Int) throws -> (entries: [HostFileEntry], truncated: Bool) { ([], false) }
    func stat(path: String) throws -> HostFileStat { .missing }
    func read(path: String, maxBytes: Int) throws -> HostFileData { throw HostError.notFound(path) }
    func write(path: String, data: Data, expectedModifiedMs: Int64?, createDirectories: Bool) throws -> HostFileStat {
        throw HostError.notFound(path)
    }
    func delete(path: String) throws {}
    func run(_ command: HostCommand) -> CommandResult { CommandResult(stdout: "", stderr: "", exitCode: 1) }
    func makeWatcher(onChange: @escaping @Sendable () -> Void) -> any HostDirectoryWatcher { InertDirectoryWatcher() }
}

// MARK: - Worktree review (PERF-NAV-4)

@MainActor
struct WorktreeReviewCacheKeyTests {
    private func worktree(_ id: String, path: String) -> WorktreeModel {
        WorktreeModel(
            id: id, name: id, path: path, branch: "feature", status: "active", agents: [], baseBranch: "main")
    }

    @Test func givenARevisitShouldReturnTheSameReviewState() {
        let cache = WorktreeReviewCache()
        let a = cache.state(for: worktree("a", path: "/tmp/a"), host: LocalProjectHost.shared)
        let b = cache.state(for: worktree("b", path: "/tmp/b"), host: LocalProjectHost.shared)
        #expect(a !== b)
        #expect(cache.state(for: worktree("a", path: "/tmp/a"), host: LocalProjectHost.shared) === a)
        // The same id at another path, or on another host, is a different review.
        #expect(cache.state(for: worktree("a", path: "/tmp/moved"), host: LocalProjectHost.shared) !== a)
        #expect(cache.state(for: worktree("a", path: "/tmp/a"), host: UnavailableProjectHost()) !== a)
    }

    @Test func givenAParentReevaluationShouldNotConstructReviewState() {
        let model = worktree("a", path: "/tmp/a")
        let before = DiffState.instancesCreated
        for _ in 0..<3 { _ = WorktreeDetailView(worktree: model, project: nil) }
        #expect(DiffState.instancesCreated == before)
    }
}

#if os(macOS)
@MainActor
struct WorktreeReviewCacheTests {
    private func worktree(_ id: String, path: String) -> WorktreeModel {
        WorktreeModel(
            id: id, name: id, path: path, branch: "feature", status: "active", agents: [], baseBranch: "main")
    }

    /// A repository on `feature` with two commits over `main` and one uncommitted file.
    private func featureRepo() throws -> String {
        let root = try makeRepo(files: ["root.txt": "root\n"])
        try git(["add", "--all"], at: root)
        try git(["commit", "-q", "-m", "root"], at: root)
        try git(["checkout", "-q", "-b", "feature"], at: root)
        for name in ["first", "second"] {
            try "\(name)\n".write(toFile: root + "/\(name).txt", atomically: true, encoding: .utf8)
            try git(["add", "--all"], at: root)
            try git(["commit", "-q", "-m", name], at: root)
        }
        try "local\n".write(toFile: root + "/local.txt", atomically: true, encoding: .utf8)
        return root
    }

    private func settle(_ state: DiffState) async throws {
        try await waitUntil(timeout: .seconds(10)) {
            !state.isLoadingBranch && !state.isLoadingUnstaged && !state.isLoadingPRs && !state.isLoadingPRDiff
        }
    }

    @Test func givenARevisitShouldShowTheLastReviewAtOnceAndRefreshInPlace() async throws {
        let root = try featureRepo()
        defer { try? FileManager.default.removeItem(atPath: root) }
        let model = worktree("review", path: root)
        let state = DiffState(gitService: GitService(ghPath: "/usr/bin/false"), observeChanges: false)
        state.loadForWorktree(model)
        try await settle(state)
        #expect(state.commits.count == 2)
        #expect(Set(state.branchDiff.map(\.filename)) == ["first.txt", "second.txt"])
        #expect(state.untrackedDiff.map(\.filename) == ["local.txt"])
        state.activeTab = .commits

        // An unchanged poll publishes nothing, so the review does not re-render.
        let quiet = try await publishes({
            _ = state.branchDiff; _ = state.commits; _ = state.stagedDiff; _ = state.unstagedDiff
            _ = state.untrackedDiff; _ = state.comparisonBase; _ = state.availableBases
            _ = state.isInitiallyLoadingBranch; _ = state.isInitiallyLoadingUnstaged; _ = state.localError
        }) {
            state.refresh()
            try await settle(state)
        }
        #expect(!quiet)

        // Leave, then come back.
        state.stopWatching()
        state.loadForWorktree(model)
        #expect(state.commits.count == 2)
        #expect(state.untrackedDiff.map(\.filename) == ["local.txt"])
        #expect(!state.isInitiallyLoadingBranch)
        #expect(!state.isInitiallyLoadingUnstaged)
        #expect(state.activeTab == .commits)

        try "third\n".write(toFile: root + "/third.txt", atomically: true, encoding: .utf8)
        try git(["add", "third.txt"], at: root)
        try git(["commit", "-q", "-m", "third"], at: root)
        try await settle(state)
        #expect(state.commits.count == 3)
    }

    @Test func givenAFirstVisitShouldPublishTheLocalReviewWithoutWaitingForThePRList() async throws {
        let root = try featureRepo()
        defer { try? FileManager.default.removeItem(atPath: root) }
        let slowGh = root + "/slow-gh"
        try "#!/bin/sh\nsleep 10\necho '[]'\n".write(toFile: slowGh, atomically: true, encoding: .utf8)
        try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: slowGh)
        let state = DiffState(gitService: GitService(ghPath: slowGh), observeChanges: false)
        state.loadForWorktree(worktree("first-visit", path: root))
        try await waitUntil(timeout: .seconds(8)) { !state.isLoadingBranch && !state.isLoadingUnstaged }
        #expect(state.commits.count == 2)
        #expect(state.untrackedDiff.map(\.filename).contains("local.txt"))
        // The PR list is still on its way.
        #expect(state.isLoadingPRs)
        state.stopWatching()
    }
}
#endif
