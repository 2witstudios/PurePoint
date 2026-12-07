import Foundation
import Observation

/// A listed directory entry. Trees are built from these off the main thread, then compared
/// with the published tree so an unchanged poll publishes nothing.
nonisolated struct FileTreeEntry: Sendable, Equatable {
    let name: String
    let absolutePath: String
    let relativePath: String
    let isDirectory: Bool
    var children: [FileTreeEntry] = []
}

@Observable
@MainActor
final class FileTreeState {
    var rootNodes: [FileTreeNode] = []
    var selectedFilePath: String?
    var searchQuery: String = ""

    private var worktreePath: String?
    private var expandedPaths: Set<String> = []
    private var watcher: (any HostDirectoryWatcher)?
    /// Where the tree's files live. Remote trees are listed through the machine's daemon.
    private(set) var host: any ProjectHost = LocalProjectHost.shared
    var isLocal: Bool { host.isLocal }
    /// Listings are numbered as they are requested and published in that order. A finished
    /// listing publishes unless a newer one already has, so frequent watcher events cannot
    /// keep superseding each other and starve the tree.
    private var refreshGeneration = 0
    private var publishedGeneration = 0
    /// Listings up to here were invalidated (stopped watching, or another root loaded).
    private var discardedThrough = 0
    /// The tree behind `rootNodes`, to skip publishing an identical listing.
    @ObservationIgnored private var publishedTree: [FileTreeEntry]?

    /// Show `worktreePath`. Its rows arrive from a listing made off the main thread; await the
    /// returned task to wait for them.
    @discardableResult
    func load(worktreePath: String, host: any ProjectHost = LocalProjectHost.shared) -> Task<Void, Never> {
        self.worktreePath = worktreePath
        self.host = host
        discardedThrough = refreshGeneration
        expandedPaths.removeAll()
        publishedTree = nil
        if !rootNodes.isEmpty { rootNodes = [] }
        startWatching()
        return refresh()
    }

    /// Watch and refresh again after `stopWatching()`, keeping the rows and expanded folders.
    func resume() {
        guard worktreePath != nil else { return }
        startWatching()
        refresh()
    }

    func expandNode(_ node: FileTreeNode) {
        guard node.isDirectory, worktreePath != nil else { return }
        expandedPaths.insert(node.absolutePath)
        refresh()
        watcher?.watchDirectory(path: node.absolutePath)
    }

    func collapseNode(_ node: FileTreeNode) {
        expandedPaths.remove(node.absolutePath)
        node.children = []
        refresh()
        watcher?.unwatchDirectory(path: node.absolutePath)
    }

    /// List the tree off the main thread and publish it if it changed. When the returned task
    /// completes, the tree reflects a listing made after this call (or a newer one).
    @discardableResult
    func refresh() -> Task<Void, Never> {
        guard let root = worktreePath else { return Task {} }
        refreshGeneration += 1
        let generation = refreshGeneration
        let expanded = expandedPaths
        let host = self.host
        return Task {
            // Build and filter a replacement before publishing it. Never expose
            // an unfiltered polling scan, even briefly, in the visible tree.
            let tree = await HostIO.value { FileTreeState.listTree(root: root, expanded: expanded, host: host) }
            guard generation > discardedThrough, generation > publishedGeneration, worktreePath == root else { return }
            publishedGeneration = generation
            guard tree != publishedTree else { return }
            publishedTree = tree
            rootNodes = Self.nodes(tree)
        }
    }

    func stopWatching() {
        discardedThrough = refreshGeneration
        watcher?.stopAll()
        watcher = nil
    }

    // MARK: - Private

    private func startWatching() {
        guard let root = worktreePath else { return }
        watcher?.stopAll()
        watcher = host.makeWatcher { [weak self] in
            let captured = self
            Task { @MainActor in
                captured?.refresh()
            }
        }
        watcher?.watchDirectory(path: root)
        for path in expandedPaths { watcher?.watchDirectory(path: path) }
    }

    private static func nodes(_ entries: [FileTreeEntry]) -> [FileTreeNode] {
        entries.map {
            FileTreeNode(
                name: $0.name, absolutePath: $0.absolutePath, relativePath: $0.relativePath,
                isDirectory: $0.isDirectory, children: nodes($0.children))
        }
    }

    private nonisolated static let hiddenNames: Set<String> = [
        ".git", ".DS_Store", ".build", ".swiftpm", "xcuserdata",
        "DerivedData", "__pycache__", ".tsbuildinfo", "node_modules",
    ]

    /// Blocking: run on `HostIO`, never the main thread. A local directory is filtered with
    /// `git check-ignore`; a remote listing carries the daemon's own verdict per entry.
    private nonisolated static func listTree(root: String, expanded: Set<String>, host: any ProjectHost)
        -> [FileTreeEntry]
    {
        listDirectory(root, root: root, expanded: expanded, host: host)
    }

    private nonisolated static func listDirectory(
        _ directory: String, root: String, expanded: Set<String>, host: any ProjectHost
    ) -> [FileTreeEntry] {
        guard let listed = try? host.list(directory: directory) else { return [] }
        let candidates = listed.filter { !hiddenNames.contains($0.name) }
        func relative(_ entry: HostFileEntry) -> String {
            entry.path.hasPrefix(root + "/") ? String(entry.path.dropFirst(root.count + 1)) : entry.name
        }
        let ignored =
            host.isLocal
            ? gitIgnored(candidates.filter { !$0.name.hasPrefix(".") }.map(relative), worktreeRoot: root) : []
        var entries = candidates.compactMap { entry -> FileTreeEntry? in
            let relativePath = relative(entry)
            if host.isLocal ? ignored.contains(relativePath) : (entry.ignored == true && !entry.name.hasPrefix(".")) {
                return nil
            }
            return FileTreeEntry(
                name: entry.name, absolutePath: entry.path, relativePath: relativePath, isDirectory: entry.isDirectory)
        }
        // Directories first, then by name (as `FileTreeNode.sorted`).
        entries.sort { a, b in
            if a.isDirectory != b.isDirectory { return a.isDirectory }
            return a.name.localizedCaseInsensitiveCompare(b.name) == .orderedAscending
        }
        for index in entries.indices where entries[index].isDirectory && expanded.contains(entries[index].absolutePath) {
            entries[index].children = listDirectory(
                entries[index].absolutePath, root: root, expanded: expanded, host: host)
        }
        return entries
    }

    // MARK: - Git Ignore

    /// Which of `relativePaths` git ignores. Blocking; called off the main thread.
    private nonisolated static func gitIgnored(_ relativePaths: [String], worktreeRoot: String) -> Set<String> {
        #if os(macOS)
        guard !relativePaths.isEmpty else { return [] }
        let process = Process()
        process.executableURL = URL(fileURLWithPath: "/usr/bin/git")
        process.arguments = ["-C", worktreeRoot, "check-ignore", "--stdin"]
        process.currentDirectoryURL = URL(fileURLWithPath: worktreeRoot)
        process.environment = ProcessInfo.processInfo.environment.merging(["GIT_OPTIONAL_LOCKS": "0"]) { _, value in value }

        let inputPipe = Pipe()
        let outputPipe = Pipe()
        process.standardInput = inputPipe
        process.standardOutput = outputPipe
        process.standardError = FileHandle.nullDevice

        do {
            try process.run()
            inputPipe.fileHandleForWriting.write(Data(relativePaths.joined(separator: "\n").utf8))
            inputPipe.fileHandleForWriting.closeFile()
            let outputData = outputPipe.fileHandleForReading.readDataToEndOfFile()
            process.waitUntilExit()
            let output = String(data: outputData, encoding: .utf8) ?? ""
            return Set(output.split(separator: "\n").map { String($0) })
        } catch {
            return []
        }
        #else
        // No `/usr/bin/git` on iOS, and every iPad tree is remote: `listDirectory` takes each
        // entry's verdict from the daemon's own `git check-ignore` (`fs_list`), the same
        // hardened git `git_exec` runs, in the one round trip that lists the directory.
        // (`git_exec`'s allowlist has no `check-ignore`.) A local tree shows every file.
        []
        #endif
    }
}
