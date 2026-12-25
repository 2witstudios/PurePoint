import Darwin
import Foundation

/// Codable representation of a PaneSplitNode tree for disk persistence.
/// Uses a class to break the value-type recursion for Codable.
///
/// A leaf carries its pane's tab stack (`tabs` + `activeTabId`). Version 2 files stored a
/// single `agentId` on the leaf instead; it is still decoded so they migrate in place.
nonisolated final class GridLayoutNode: Codable, Sendable {
    enum NodeType: String, Codable, Sendable {
        case leaf
        case split
    }

    let type: NodeType
    /// Persisted pane ID. Optional so layouts written before pane IDs were stored still load.
    let leafId: Int?
    /// Version 2 only: the one agent a leaf held before panes had tabs.
    let agentId: String?
    let activeTabId: Int?
    let tabs: [PersistedSurface]?
    let axis: PaneSplitNode.Axis?
    let ratio: CGFloat?
    let first: GridLayoutNode?
    let second: GridLayoutNode?

    init(
        type: NodeType, leafId: Int?, agentId: String? = nil, activeTabId: Int? = nil,
        tabs: [PersistedSurface]? = nil, axis: PaneSplitNode.Axis?, ratio: CGFloat?,
        first: GridLayoutNode?, second: GridLayoutNode?
    ) {
        self.type = type
        self.leafId = leafId
        self.agentId = agentId
        self.activeTabId = activeTabId
        self.tabs = tabs
        self.axis = axis
        self.ratio = ratio
        self.first = first
        self.second = second
    }
}

/// One tab as written to disk. `kind` is `agent`, `file`, `browser`, `simulator` or `empty`; an unknown kind
/// (a newer app's file) loads as an empty tab rather than failing the whole document.
nonisolated struct PersistedSurface: Codable, Sendable, Equatable {
    let id: Int
    let kind: String
    let agentId: String?
    let path: String?
    /// Browser tabs: the daemon's tab id and the last page shown.
    let browserTab: String?
    let url: String?
    /// Simulator tabs: the daemon's simulator id and its name. Both absent while choosing one.
    let simId: String?
    let simName: String?
    /// The agent that opened the tab with a workspace command, and when (ms since the epoch).
    let openedBy: String?
    let openedAtMs: Int64?

    init(_ surface: Surface) {
        id = surface.id
        openedBy = surface.openedBy
        openedAtMs = surface.openedAtMs
        if case .simulator(let simId, let name) = surface.content {
            (self.simId, simName) = (simId, name)
        } else {
            (simId, simName) = (nil, nil)
        }
        switch surface.content {
        case .empty: (kind, agentId, path, browserTab, url) = ("empty", nil, nil, nil, nil)
        case .agent(let agentId): (kind, self.agentId, path, browserTab, url) = ("agent", agentId, nil, nil, nil)
        case .file(let path): (kind, agentId, self.path, browserTab, url) = ("file", nil, path, nil, nil)
        case .browser(let tabId, let url):
            (kind, agentId, path, browserTab, self.url) = ("browser", nil, nil, tabId, url)
        case .simulator: (kind, agentId, path, browserTab, url) = ("simulator", nil, nil, nil, nil)
        }
    }

    var surface: Surface {
        let content: SurfaceContent =
            switch kind {
            case "agent": agentId.map { .agent($0) } ?? .empty
            case "file": .file(path: path)
            case "browser": .browser(tabId: browserTab, url: url)
            case "simulator": .simulator(simId: simId, name: simName)
            default: .empty
            }
        return Surface(id: id, content: content, openedBy: openedBy, openedAtMs: openedAtMs)
    }
}

/// One workspace as written to `.pu/workspaces.json`.
nonisolated struct PersistedWorkspace: Codable, Sendable {
    let id: String
    /// `nil` means the workspace lives in the project root rather than a worktree.
    let worktreeId: String?
    let focusedLeafId: Int
    let nextLeafId: Int
    /// Optional so version 2 documents, written before tabs existed, still decode.
    let nextSurfaceId: Int?
    let tree: GridLayoutNode
    /// Version 2 only: leaves showing files, before a file became a kind of tab. Never written.
    let filePanes: [PersistedFilePane]?
}

/// Version 2 only: a file pane's leaf and the file it had open.
nonisolated struct PersistedFilePane: Codable, Sendable, Equatable {
    let leafId: Int
    let path: String?
}

/// The whole per-project layout document. This file is the only place pane grouping
/// is stored — there is no second copy to drift from.
nonisolated struct PersistedWorkspaceDocument: Codable, Sendable {
    // Version 5 added simulator tabs. A build that reads version 4 would load one as an empty tab
    // and save that, so it must not overwrite a version 5 document.
    static let currentVersion = 5

    let version: Int
    let workspaces: [PersistedWorkspace]
    /// The workspace on screen when this was written. The app restores selection from
    /// UserDefaults; this records it for other readers of the file.
    var activeWorkspaceId: String? = nil
}

/// Just the version, readable from any document — including one too new to decode.
nonisolated private struct PersistedVersionProbe: Decodable {
    let version: Int
}

/// Legacy `.pu/grid-layout.json` — a single app-wide grid owned by one agent.
private nonisolated struct LegacyPersistedGridLayout: Codable {
    let ownerAgentId: String?
    let tree: GridLayoutNode
}

/// Reads and writes `.pu/workspaces.json`.
///
/// Loading never fabricates grouping: a missing or unreadable file yields an empty list,
/// and `WorkspaceReconciler` then adopts every manifest agent into its own workspace.
/// That is a deterministic outcome, not a drifted one.
nonisolated enum WorkspacePersistence {

    static func filePath(projectRoot: String) -> String {
        (projectRoot as NSString).appendingPathComponent(".pu").appending("/workspaces.json")
    }

    private static func legacyFilePath(projectRoot: String) -> String {
        (projectRoot as NSString).appendingPathComponent(".pu").appending("/grid-layout.json")
    }

    // MARK: - Save

    /// Write the layout — unless the file on disk was written by a newer build. Overwriting it
    /// would downgrade it and silently drop whatever that build stored (an older build reading
    /// a v3 file this way is how tab groupings would be lost), so a newer file is left alone.
    static func save(_ workspaces: [Workspace], projectRoot: String, activeWorkspaceId: String? = nil) {
        guard let data = documentData(workspaces, activeWorkspaceId: activeWorkspaceId) else { return }
        _ = try? withLocalLayoutLock(projectRoot: projectRoot) { url in
            guard !isNewerThanSupported(projectRoot: projectRoot) else { return }
            _ = try writeLocalLayout(data, to: url)
        }
    }

    /// The daemon and Windows use this same file. Hold it from the revision comparison through rename.
    private static func withLocalLayoutLock<T>(projectRoot: String, body: (URL) throws -> T) throws -> T {
        let root = URL(fileURLWithPath: projectRoot, isDirectory: true).resolvingSymlinksInPath()
        let url = URL(fileURLWithPath: filePath(projectRoot: root.path))
        let directory = url.deletingLastPathComponent()
        try validateLayoutDestination(url)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let lock = directory.appendingPathComponent(".workspaces.lock")
        let fd = open(lock.path, O_CREAT | O_RDWR | O_NOFOLLOW | O_NONBLOCK, mode_t(0o600))
        guard fd >= 0 else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        defer { close(fd) }
        var info = Darwin.stat()
        guard fstat(fd, &info) == 0, info.st_mode & S_IFMT == S_IFREG, info.st_uid == geteuid() else {
            throw CocoaError(.fileLocking)
        }
        while flock(fd, LOCK_EX) != 0 {
            guard errno == EINTR else { throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO) }
        }
        try validateLayoutDestination(url)
        return try body(url)
    }

    private static func validateLayoutDestination(_ url: URL) throws {
        for entry in [url.deletingLastPathComponent(), url] {
            var info = Darwin.stat()
            if lstat(entry.path, &info) == 0 {
                guard info.st_mode & S_IFMT != S_IFLNK else {
                    throw CocoaError(.fileWriteInvalidFileName, userInfo: [NSFilePathErrorKey: entry.path])
                }
            } else if errno != ENOENT {
                throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
            }
        }
    }

    private static func writeLocalLayout(_ data: Data, to url: URL) throws -> Int64 {
        let fm = FileManager.default
        let attributes = try? fm.attributesOfItem(atPath: url.path)
        let previous = ((attributes?[.modificationDate] as? Date)?.timeIntervalSince1970 ?? 0) * 1000
        let revision = max(Date(), Date(timeIntervalSince1970: (Double(previous) + 2) / 1000))
        let scratch = url.deletingLastPathComponent().appendingPathComponent(".workspaces-\(UUID()).tmp")
        try data.write(to: scratch, options: .withoutOverwriting)
        defer { try? fm.removeItem(at: scratch) }
        var updated: [FileAttributeKey: Any] = [.modificationDate: revision]
        if let permissions = attributes?[.posixPermissions] { updated[.posixPermissions] = permissions }
        try fm.setAttributes(updated, ofItemAtPath: scratch.path)
        let host = LocalProjectHost.shared
        if Double(try host.stat(path: scratch.path).modifiedMs) <= previous.rounded(.down) {
            try fm.setAttributes([.modificationDate: revision.addingTimeInterval(2)], ofItemAtPath: scratch.path)
        }
        guard Double(try host.stat(path: scratch.path).modifiedMs) > previous.rounded(.down) else {
            throw CocoaError(.fileWriteUnknown, userInfo: [NSFilePathErrorKey: scratch.path])
        }
        guard rename(scratch.path, url.path) == 0 else {
            throw POSIXError(POSIXErrorCode(rawValue: errno) ?? .EIO)
        }
        return try host.stat(path: url.path).modifiedMs
    }

    /// A revision changed on the owning machine is returned to the registry for a layout merge.
    static func saveLocal(_ data: Data, projectRoot: String, expectedModifiedMs: Int64?) -> RemoteSaveOutcome {
        (try? withLocalLayoutLock(projectRoot: projectRoot) { url in
            let host = LocalProjectHost.shared
            let stat = try host.stat(path: url.path)
            if stat.exists, stat.modifiedMs != expectedModifiedMs {
                let current = try host.read(path: url.path, maxBytes: maxRemoteLayoutBytes)
                guard !current.truncated, !isNewerThanSupported(data: current.data) else { return .skipped }
                return .conflict(current.data, modifiedMs: current.modifiedMs)
            }
            guard !isNewerThanSupported(projectRoot: projectRoot) else { return .skipped }
            return .written(modifiedMs: try writeLocalLayout(data, to: url))
        }) ?? .skipped
    }

    /// Modification time of a local project's layout document, nil when there is none.
    static func localModifiedMs(projectRoot: String) -> Int64? {
        guard let stat = try? LocalProjectHost.shared.stat(path: filePath(projectRoot: projectRoot)), stat.exists
        else { return nil }
        return stat.modifiedMs
    }

    /// The encoded layout document. Shared by local saves and saves through a remote host.
    static func documentData(_ workspaces: [Workspace], activeWorkspaceId: String?) -> Data? {
        let document = PersistedWorkspaceDocument(
            version: PersistedWorkspaceDocument.currentVersion,
            workspaces: workspaces.map { workspace in
                PersistedWorkspace(
                    id: workspace.id,
                    worktreeId: workspace.container.worktreeId,
                    focusedLeafId: workspace.focusedLeafId,
                    nextLeafId: workspace.nextLeafId,
                    nextSurfaceId: workspace.nextSurfaceId,
                    tree: layoutNode(workspace.root, panes: workspace.panes),
                    filePanes: nil
                )
            },
            activeWorkspaceId: activeWorkspaceId
        )

        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys]
        return try? encoder.encode(document)
    }

    static func isNewerThanSupported(projectRoot: String) -> Bool {
        let url = URL(fileURLWithPath: filePath(projectRoot: projectRoot))
        guard let data = try? Data(contentsOf: url) else { return false }
        return isNewerThanSupported(data: data)
    }

    static func isNewerThanSupported(data: Data) -> Bool {
        guard let probe = try? JSONDecoder().decode(PersistedVersionProbe.self, from: data) else { return false }
        return probe.version > PersistedWorkspaceDocument.currentVersion
    }

    /// Decode a layout document, without anything Point Guard left in it.
    static func workspaces(from data: Data) -> [Workspace] {
        let current = droppingPointGuard(data) ?? data
        guard let document = try? JSONDecoder().decode(PersistedWorkspaceDocument.self, from: current) else { return [] }
        return document.workspaces.map(workspace(from:))
    }

    // MARK: - Point Guard removal

    /// Point Guard was removed: `data` without its workspaces (`ws-point-guard:<project>`) and
    /// its chat tabs, or nil when it holds none. A pane that held only the chat closes, and a
    /// workspace with no pane left goes; agents that ran in either get a workspace of their own
    /// from the reconciler. Edits the raw JSON, so the version and any field or tab kind this
    /// build does not know are kept.
    static func droppingPointGuard(_ data: Data) -> Data? {
        // Every layout read passes here; only one naming Point Guard is worth parsing.
        guard data.range(of: Data("point-guard".utf8)) != nil || data.range(of: Data("point_guard".utf8)) != nil,
            var document = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            let stored = document["workspaces"] as? [[String: Any]]
        else { return nil }
        var changed = false
        let kept = stored.compactMap { workspace -> [String: Any]? in
            if (workspace["id"] as? String)?.hasPrefix("ws-point-guard:") == true {
                changed = true
                return nil
            }
            guard let tree = workspace["tree"] as? [String: Any] else { return workspace }
            var dropped = false
            guard let remaining = droppingPointGuardTabs(from: tree, dropped: &dropped) else {
                changed = true
                return nil
            }
            guard dropped else { return workspace }
            changed = true
            var workspace = workspace
            workspace["tree"] = remaining
            let leaves = leafIds(in: remaining)
            if let focused = workspace["focusedLeafId"] as? Int, !leaves.contains(focused), let first = leaves.first {
                workspace["focusedLeafId"] = first
            }
            return workspace
        }
        guard changed else { return nil }
        document["workspaces"] = kept
        if let active = document["activeWorkspaceId"] as? String, !kept.contains(where: { $0["id"] as? String == active }) {
            document["activeWorkspaceId"] = nil
        }
        return try? JSONSerialization.data(withJSONObject: document, options: [.prettyPrinted, .sortedKeys])
    }

    /// One layout node without its Point Guard tabs; nil when nothing else was in it. A split
    /// with one side gone becomes the other side.
    private static func droppingPointGuardTabs(from node: [String: Any], dropped: inout Bool) -> [String: Any]? {
        if let first = node["first"] as? [String: Any], let second = node["second"] as? [String: Any] {
            let kept = (
                droppingPointGuardTabs(from: first, dropped: &dropped),
                droppingPointGuardTabs(from: second, dropped: &dropped)
            )
            guard let first = kept.0, let second = kept.1 else { return kept.0 ?? kept.1 }
            var node = node
            node["first"] = first
            node["second"] = second
            return node
        }
        guard let tabs = node["tabs"] as? [[String: Any]] else { return node }
        let isPointGuard = { (tab: [String: Any]) in tab["kind"] as? String == "point_guard" }
        let kept = tabs.filter { !isPointGuard($0) }
        guard kept.count < tabs.count else { return node }
        dropped = true
        guard !kept.isEmpty else { return nil }
        var node = node
        node["tabs"] = kept
        if let active = tabs.firstIndex(where: { $0["id"] as? Int == node["activeTabId"] as? Int }), isPointGuard(tabs[active]) {
            // The tab on its left becomes active, as when a tab is closed.
            node["activeTabId"] = (tabs[..<active].last { !isPointGuard($0) } ?? kept[0])["id"]
        }
        return node
    }

    private static func leafIds(in node: [String: Any]) -> [Int] {
        guard let first = node["first"] as? [String: Any], let second = node["second"] as? [String: Any] else {
            return [node["leafId"] as? Int].compactMap { $0 }
        }
        return leafIds(in: first) + leafIds(in: second)
    }

    // MARK: - Remote hosts

    /// Load a remote project's layout through its host. Blocking: call off the main thread.
    /// Only a missing file is an empty layout. Any other failure throws, because an empty
    /// layout adopted after a failed read would be saved over the real one.
    static func loadRemote(projectRoot: String, host: any ProjectHost) throws -> RemoteLayout {
        let read: HostFileData
        do {
            read = try host.read(path: filePath(projectRoot: projectRoot), maxBytes: maxRemoteLayoutBytes)
        } catch HostError.notFound {
            return RemoteLayout(workspaces: [], modifiedMs: nil)
        }
        guard !read.truncated else { throw RemoteLayoutError.tooLarge }
        return RemoteLayout(workspaces: workspaces(from: read.data), modifiedMs: read.modifiedMs)
    }

    static let maxRemoteLayoutBytes = 4 * 1_048_576

    /// Save a remote project's layout through its host, never downgrading a newer document.
    /// The write is conditional on the modification time of the document this app last read
    /// or wrote (`expectedModifiedMs`, nil when there was none). When the document changed
    /// meanwhile (another Mac) nothing is written: the outcome
    /// carries that document so the caller adopts it instead of reverting it. Nothing is
    /// written either when the current document cannot be read (anything but a missing file).
    /// Blocking: call off the main thread.
    @discardableResult
    static func saveRemote(
        _ data: Data, projectRoot: String, host: any ProjectHost, expectedModifiedMs: Int64?
    ) -> RemoteSaveOutcome {
        let path = filePath(projectRoot: projectRoot)
        let onDisk: Int64?
        do {
            let existing = try host.read(path: path, maxBytes: maxRemoteLayoutBytes)
            if existing.truncated || isNewerThanSupported(data: existing.data) { return .skipped }
            // A document this app has not seen (none when it last read) is someone else's.
            if existing.modifiedMs != expectedModifiedMs {
                return .conflict(existing.data, modifiedMs: existing.modifiedMs)
            }
            onDisk = existing.modifiedMs
        } catch HostError.notFound {
            onDisk = nil
        } catch {
            return .skipped
        }
        do {
            return .written(
                // `onDisk` equals `expectedModifiedMs` when both are known. A document deleted
                // since it was read has nothing to adopt, so it is written again.
                modifiedMs: try host.write(
                    path: path, data: data, expectedModifiedMs: onDisk ?? -1, createDirectories: true
                ).modifiedMs)
        } catch HostError.conflict {
            // Changed between the read and the write: adopt what is there now.
            guard let current = try? host.read(path: path, maxBytes: maxRemoteLayoutBytes), !current.truncated,
                !isNewerThanSupported(data: current.data)
            else { return .skipped }
            return .conflict(current.data, modifiedMs: current.modifiedMs)
        } catch {
            return .skipped
        }
    }

    // MARK: - Load

    static func load(projectRoot: String) -> [Workspace] {
        (try? loadForRegistry(projectRoot: projectRoot)) ?? []
    }

    /// A project's layout for the registry. The first load after Point Guard was removed writes
    /// the document back without it. Throws when a legacy layout could not be migrated, which
    /// must not be taken for a project with no layout.
    static func loadForRegistry(projectRoot: String) throws -> [Workspace] {
        let url = URL(fileURLWithPath: filePath(projectRoot: projectRoot))
        if let data = try? Data(contentsOf: url), isDecodable(data) {
            guard droppingPointGuard(data) != nil else { return workspaces(from: data) }
            // Read again under the lock: another app may have written since. If it can't be
            // written now, the next layout save drops Point Guard from the file.
            let current = try? withLocalLayoutLock(projectRoot: projectRoot) { url in
                let current = try Data(contentsOf: url)
                if let migrated = droppingPointGuard(current) { _ = try writeLocalLayout(migrated, to: url) }
                return current
            }
            return workspaces(from: current ?? data)
        } else if !FileManager.default.fileExists(atPath: legacyFilePath(projectRoot: projectRoot)) {
            return []
        }
        return try withLocalLayoutLock(projectRoot: projectRoot) { url in
            if let data = try? Data(contentsOf: url) {
                if isDecodable(data) { return workspaces(from: data) }
                // Even a version whose schema we cannot decode owns this destination.
                guard !isNewerThanSupported(data: data) else { return [] }
            }
            return try migrateLegacyLayout(projectRoot: projectRoot, layoutURL: url)
        }
    }

    /// `loadForRegistry` without its writes, for drawing the layout before the daemon
    /// answers (PERF-LAUNCH-1). Nil when the layout needs a migration (a legacy file, or
    /// Point Guard to drop), which only `loadForRegistry` may write; `[]` when there is no
    /// layout. Blocking: call off the main thread.
    static func readOnlyLayout(projectRoot: String) -> [Workspace]? {
        let url = URL(fileURLWithPath: filePath(projectRoot: projectRoot))
        guard let data = try? Data(contentsOf: url) else {
            return FileManager.default.fileExists(atPath: legacyFilePath(projectRoot: projectRoot)) ? nil : []
        }
        guard isDecodable(data), droppingPointGuard(data) == nil else { return nil }
        return workspaces(from: data)
    }

    private static func isDecodable(_ data: Data) -> Bool {
        (try? JSONDecoder().decode(PersistedWorkspaceDocument.self, from: data)) != nil
    }

    private static func workspace(from persisted: PersistedWorkspace) -> Workspace {
        var nextLeafId = persisted.nextLeafId
        var nextSurfaceId = persisted.nextSurfaceId ?? 0
        let filePaths = Dictionary(
            (persisted.filePanes ?? []).map { ($0.leafId, $0.path) }, uniquingKeysWith: { first, _ in first })
        var panes: [Int: Pane] = [:]
        let root = tree(
            from: persisted.tree, panes: &panes, legacyFilePaths: filePaths,
            nextLeafId: &nextLeafId, nextSurfaceId: &nextSurfaceId)
        return Workspace(
            id: persisted.id,
            container: persisted.worktreeId.map { .worktree($0) } ?? .projectRoot,
            root: root,
            panes: panes,
            focusedLeafId: persisted.focusedLeafId,
            nextLeafId: nextLeafId,
            nextSurfaceId: nextSurfaceId
        )
    }

    // MARK: - Tree Coding

    /// Leaf IDs are written to disk. They are the pane ids (`p<id>`) workspace commands
    /// address, so a restart that renumbered them would silently retarget an agent's next
    /// `pu pane` command. Surface IDs (`t<id>`) are written for the same reason.
    static func layoutNode(_ node: PaneSplitNode, panes: [Int: Pane]) -> GridLayoutNode {
        switch node {
        case .leaf(let id):
            let pane = panes[id]
            return GridLayoutNode(
                type: .leaf, leafId: id, activeTabId: pane?.activeTabId,
                tabs: (pane?.tabs ?? []).map(PersistedSurface.init), axis: nil, ratio: nil, first: nil, second: nil)
        case .split(let axis, let ratio, let first, let second):
            return GridLayoutNode(
                type: .split, leafId: nil, axis: axis, ratio: ratio,
                first: layoutNode(first, panes: panes), second: layoutNode(second, panes: panes))
        }
    }

    /// Rebuild geometry and tab stacks from disk. Persisted IDs are reused; the counters only
    /// supply IDs for older files that lack them. A version 2 leaf becomes a single tab: its
    /// agent, else its file pane, else an empty tab.
    static func tree(
        from node: GridLayoutNode, panes: inout [Int: Pane], legacyFilePaths: [Int: String?] = [:],
        nextLeafId: inout Int, nextSurfaceId: inout Int
    ) -> PaneSplitNode {
        if node.type == .split, let axis = node.axis, let ratio = node.ratio,
            let first = node.first, let second = node.second
        {
            return .split(
                axis: axis,
                ratio: ratio,
                first: tree(
                    from: first, panes: &panes, legacyFilePaths: legacyFilePaths,
                    nextLeafId: &nextLeafId, nextSurfaceId: &nextSurfaceId),
                second: tree(
                    from: second, panes: &panes, legacyFilePaths: legacyFilePaths,
                    nextLeafId: &nextLeafId, nextSurfaceId: &nextSurfaceId)
            )
        }

        let id = node.leafId ?? nextLeafId
        nextLeafId = max(nextLeafId, id + 1)

        if let stored = node.tabs, !stored.isEmpty {
            let tabs = stored.map(\.surface)
            nextSurfaceId = max(nextSurfaceId, (tabs.map(\.id).max() ?? -1) + 1)
            panes[id] = Pane(tabs: tabs, activeTabId: node.activeTabId ?? tabs[0].id)
        } else {
            let content: SurfaceContent
            if let agentId = node.agentId {
                content = .agent(agentId)
            } else if let path = legacyFilePaths[id] {
                content = .file(path: path)
            } else {
                content = .empty
            }
            let surface = Surface(id: nextSurfaceId, content: content)
            nextSurfaceId += 1
            panes[id] = Pane(tabs: [surface], activeTabId: surface.id)
        }
        return .leaf(id: id)
    }

    /// Fold a pre-workspace `grid-layout.json` into a single workspace, then retire the file.
    /// Agents that file never mentioned are adopted by the reconciler, so nothing is lost.
    private static func migrateLegacyLayout(projectRoot: String, layoutURL: URL) throws -> [Workspace] {
        let legacyURL = URL(fileURLWithPath: legacyFilePath(projectRoot: projectRoot))
        guard let data = try? Data(contentsOf: legacyURL) else { return [] }

        let tree: GridLayoutNode
        let ownerAgentId: String?
        if let legacy = try? JSONDecoder().decode(LegacyPersistedGridLayout.self, from: data) {
            tree = legacy.tree
            ownerAgentId = legacy.ownerAgentId
        } else if let bare = try? JSONDecoder().decode(GridLayoutNode.self, from: data) {
            tree = bare
            ownerAgentId = nil
        } else {
            return []
        }

        var nextLeafId = 0
        var nextSurfaceId = 0
        var panes: [Int: Pane] = [:]
        let root = self.tree(from: tree, panes: &panes, nextLeafId: &nextLeafId, nextSurfaceId: &nextSurfaceId)
        let firstAgentId = root.allLeafIds.lazy.compactMap { panes[$0]?.tabs.first?.content.agentId }.first
        guard let anchorAgentId = ownerAgentId ?? firstAgentId else {
            try? FileManager.default.removeItem(at: legacyURL)
            return []
        }

        let workspace = Workspace(
            id: "ws-\(anchorAgentId)",
            container: .projectRoot,  // reconcile corrects this from the manifest
            root: root,
            panes: panes,
            focusedLeafId: root.firstLeafId,
            nextLeafId: nextLeafId,
            nextSurfaceId: nextSurfaceId
        )

        let migrated = [workspace]
        if let data = documentData(migrated, activeWorkspaceId: nil) {
            _ = try writeLocalLayout(data, to: layoutURL)
        }
        try? FileManager.default.removeItem(at: legacyURL)
        return migrated
    }

    static func clear(projectRoot: String) {
        _ = try? withLocalLayoutLock(projectRoot: projectRoot) { url in
            try FileManager.default.removeItem(at: url)
        }
    }
}

/// A remote layout as read: its workspaces and the document's modification time (nil when
/// there is no document yet).
nonisolated struct RemoteLayout {
    let workspaces: [Workspace]
    let modifiedMs: Int64?
}

nonisolated enum RemoteLayoutError: LocalizedError {
    case tooLarge

    var errorDescription: String? {
        switch self {
        case .tooLarge: "The layout file on the remote machine is larger than 4 MB."
        }
    }
}

/// What a conditional layout save (remote, or local via `saveLocal`) did.
nonisolated enum RemoteSaveOutcome: Equatable, Sendable {
    case written(modifiedMs: Int64)
    /// The machine's document changed since this app last read or wrote it; it was not
    /// overwritten. Carries that document for the caller to adopt.
    case conflict(Data, modifiedMs: Int64)
    /// Nothing written: the document could not be read safely, or is a newer version.
    case skipped
}

/// Writes a remote project's layout through its host on a serial queue. Quit and disconnect
/// wait (bounded) for the writes already queued, so disconnecting cannot cut off
/// the last layout change.
nonisolated final class RemoteLayoutSaver: @unchecked Sendable {
    private let queue = DispatchQueue(label: "purepoint.remote-layout-save")
    private let group = DispatchGroup()
    /// Writes `data` given the document's last known modification time.
    private let write: @Sendable (Data, Int64?) -> RemoteSaveOutcome
    /// Modification time of the document as this app last read or wrote it. Queue-confined.
    private var knownModifiedMs: Int64?
    private let conflictLock = NSLock()
    nonisolated(unsafe) private var conflictHandler: (@Sendable (Data, Int64) -> Void)?

    convenience init(projectRoot: String, host: any ProjectHost) {
        self.init { data, expected in
            WorkspacePersistence.saveRemote(data, projectRoot: projectRoot, host: host, expectedModifiedMs: expected)
        }
    }

    init(write: @escaping @Sendable (Data, Int64?) -> RemoteSaveOutcome) {
        self.write = write
    }

    /// Called (off the main thread) with the machine's document and its modification time
    /// when a save found it changed. The handler adopts it and then calls `loaded`, so
    /// writes already queued behind the conflict conflict too instead of reverting it.
    func onConflict(_ handler: @escaping @Sendable (Data, Int64) -> Void) {
        conflictLock.lock()
        conflictHandler = handler
        conflictLock.unlock()
    }

    /// The document as just loaded, so the next save is conditional on it.
    func loaded(modifiedMs: Int64?) {
        queue.async { self.knownModifiedMs = modifiedMs }
    }

    /// Queue a write of `workspaces`; `onWritten` runs (off the main thread) once it lands.
    func save(
        _ workspaces: [Workspace], activeWorkspaceId: String?, onWritten: (@Sendable () -> Void)? = nil
    ) {
        guard let data = WorkspacePersistence.documentData(workspaces, activeWorkspaceId: activeWorkspaceId) else { return }
        enqueue(data, onWritten: onWritten)
    }

    func enqueue(_ data: Data, onWritten: (@Sendable () -> Void)? = nil) {
        let group = self.group
        group.enter()
        queue.async {
            switch self.write(data, self.knownModifiedMs) {
            case .written(let modified):
                self.knownModifiedMs = modified
                onWritten?()
            case .conflict(let document, let modified):
                // The stamp advances only once the document is adopted (`loaded`).
                self.conflictLock.lock()
                let handler = self.conflictHandler
                self.conflictLock.unlock()
                handler?(document, modified)
            case .skipped:
                break
            }
            group.leave()
        }
    }

    /// Wait until every queued write finished or `deadline` passed; false on timeout.
    @discardableResult
    func flush(until deadline: DispatchTime) -> Bool {
        group.wait(timeout: deadline) == .success
    }
}
