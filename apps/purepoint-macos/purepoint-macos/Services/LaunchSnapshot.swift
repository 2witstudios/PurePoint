import Foundation

/// What the last session left on disk, read before the daemon answers so the sidebar and the
/// last workspace are drawn at launch (PERF-LAUNCH-1). Everything here only reads: the
/// daemon's project registry, each project's manifest and its `workspaces.json`. The daemon
/// owns all three; the app never writes the daemon's state.
///
/// Only the Mac has a local daemon to read; the types are shared with iOS, whose
/// `openProject` takes the same arguments.
///
/// The result is provisional. It is what the daemon reports once it is up, except for live
/// agent status, so the app shows it until the daemon's first report replaces it
/// (`ProjectState.isProvisional`).
nonisolated enum LaunchSnapshot {
    /// One project as the last session left it.
    struct Project: Sendable {
        let root: String
        /// Its worktrees and agents, nil when the manifest could not be read.
        let snapshot: WorkspaceSnapshot?
        /// Its layout and the layout file's modification time when read, nil when only the
        /// normal (writing) load can restore it.
        let layout: Layout?
    }

    struct Layout: Sendable {
        let workspaces: [Workspace]
        let modifiedMs: Int64?
    }

    #if os(macOS)
    /// The local daemon's project registry: beside its socket, as
    /// `pu_core::paths::project_registry_path` names it.
    static var localRegistryPath: String {
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent(".pu/daemon.sock.projects.json").path
    }
    #endif

    /// Read every registered project that exists, in the registry's order. Blocking: call
    /// off the main thread. `isTooBroad` drops roots the app never opens.
    static func read(registryPath: String, isTooBroad: (String) -> Bool) -> [Project] {
        guard let data = FileManager.default.contents(atPath: registryPath) else { return [] }
        let roots = registeredProjects(from: data).filter {
            FileManager.default.fileExists(atPath: $0) && !isTooBroad($0)
        }
        var projects = [Project?](repeating: nil, count: roots.count)
        // Each project's reads are independent; a slow volume only delays its own project.
        projects.withUnsafeMutableBufferPointer { slots in
            let slots = UnsafeMutableBufferPointerBox(slots)
            DispatchQueue.concurrentPerform(iterations: roots.count) { index in
                slots.buffer[index] = readProject(roots[index])
            }
        }
        return projects.compactMap { $0 }
    }

    static func readProject(_ root: String) -> Project {
        let manifestPath = URL(fileURLWithPath: root)
            .appendingPathComponent(".pu").appendingPathComponent(DaemonWorkspaceService.manifestFilename).path
        let snapshot = FileManager.default.contents(atPath: manifestPath).flatMap { workspaceSnapshot(manifestData: $0) }
        // Stamped before the read, as `WorkspaceRegistry` does: a write landing in between
        // then shows as a change to adopt.
        let stamp = WorkspacePersistence.localModifiedMs(projectRoot: root)
        let layout = WorkspacePersistence.readOnlyLayout(projectRoot: root).map { Layout(workspaces: $0, modifiedMs: stamp) }
        return Project(root: root, snapshot: snapshot, layout: layout)
    }

    // MARK: - Parsing

    /// The registered roots, current (`{"registered": [...]}`) or legacy (`[...]`) format, in
    /// the daemon's order with repeats and relative roots dropped, as the daemon loads them.
    static func registeredProjects(from data: Data) -> [String] {
        struct Current: Decodable { let registered: [String] }
        let roots =
            (try? JSONDecoder().decode(Current.self, from: data).registered)
            ?? (try? JSONDecoder().decode([String].self, from: data))
            ?? []
        var seen = Set<String>()
        return roots.filter { $0.hasPrefix("/") && seen.insert($0).inserted }
    }

    /// The project's worktrees and root agents as the daemon reports them: worktrees in
    /// manifest order, root agents by start time, worktree agents by start time (as
    /// `DaemonWorkspaceService.parseWorktrees` orders them). Signals are left out: they are
    /// live state the daemon reports, and a stale one would flash a badge.
    static func workspaceSnapshot(manifestData data: Data) -> WorkspaceSnapshot? {
        guard let manifest = try? JSONDecoder().decode(ManifestModel.self, from: data) else { return nil }
        let order = orderedKeys(ofObject: "worktreesById", in: data)
        let ordered = order.compactMap { manifest.worktrees[$0] }
        let rest = manifest.worktrees.values.filter { !order.contains($0.id) }.sorted { $0.createdAt < $1.createdAt }
        var worktrees = DaemonWorkspaceService.parseWorktrees(ordered + rest)
        for index in worktrees.indices {
            for agent in worktrees[index].agents.indices { worktrees[index].agents[agent].signal = nil }
        }
        let rootAgents = manifest.agents.values
            .map { entry -> AgentModel in
                var model = AgentModel(from: entry)
                model.signal = nil
                return model
            }
            .sorted { $0.startedAt < $1.startedAt }
        return WorkspaceSnapshot(worktrees: worktrees, rootAgents: rootAgents)
    }

    /// The keys of the object that top-level member `name` holds, in document order, which
    /// `JSONDecoder` does not keep. The daemon reports worktrees in this order.
    static func orderedKeys(ofObject name: String, in data: Data) -> [String] {
        let bytes = [UInt8](data)
        var index = 0
        var depth = 0
        var keys: [String] = []
        /// Depth of the object whose keys are collected, once found.
        var targetDepth: Int?
        var expectingKey = false

        /// Reads the string at `index` (its opening quote); decodes it only when `decode`.
        func readString(decode: Bool) -> String? {
            var value = [UInt8]()
            index += 1
            while index < bytes.count {
                let byte = bytes[index]
                if byte == UInt8(ascii: "\\") {
                    if decode {
                        value.append(byte)
                        if index + 1 < bytes.count { value.append(bytes[index + 1]) }
                    }
                    index += 2
                    continue
                }
                if byte == UInt8(ascii: "\"") {
                    index += 1
                    guard decode else { return "" }
                    let quoted = Data([UInt8(ascii: "\"")] + value + [UInt8(ascii: "\"")])
                    return try? JSONDecoder().decode(String.self, from: quoted)
                }
                if decode { value.append(byte) }
                index += 1
            }
            return nil
        }

        var lastTopLevelKey: String?
        while index < bytes.count {
            let byte = bytes[index]
            switch byte {
            case UInt8(ascii: "{"):
                depth += 1
                if targetDepth == nil, depth == 2, lastTopLevelKey == name { targetDepth = depth }
                expectingKey = true
                index += 1
            case UInt8(ascii: "}"):
                if depth == targetDepth { return keys }
                depth -= 1
                expectingKey = false
                index += 1
            case UInt8(ascii: "["), UInt8(ascii: "]"):
                depth += byte == UInt8(ascii: "[") ? 1 : -1
                expectingKey = false
                index += 1
            case UInt8(ascii: ","):
                // A comma directly inside an object starts the next key.
                expectingKey = true
                index += 1
            case UInt8(ascii: "\""):
                let wasKey = expectingKey
                let needed = wasKey && (depth == 1 || depth == targetDepth)
                guard let string = readString(decode: needed) else { return [] }
                if wasKey {
                    if depth == 1 { lastTopLevelKey = string }
                    if let targetDepth, depth == targetDepth { keys.append(string) }
                }
                expectingKey = false
                if depth == 1, !wasKey { lastTopLevelKey = nil }
            default:
                index += 1
            }
        }
        return keys
    }
}

/// Lets `concurrentPerform` write each result into its own slot.
nonisolated private struct UnsafeMutableBufferPointerBox<Element>: @unchecked Sendable {
    let buffer: UnsafeMutableBufferPointer<Element>
    init(_ buffer: UnsafeMutableBufferPointer<Element>) { self.buffer = buffer }
}
