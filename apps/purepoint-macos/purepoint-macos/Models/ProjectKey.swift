import Foundation

/// Project identity: `(machineId, projectRoot)` (MACH-005). `machineId == nil` is the local machine.
///
/// The string form (`id`) is what the registry, sidebar, selection and persisted UI state key
/// projects by. A local key is the bare root — exactly the string those places used before
/// machines existed, so saved layouts and selections keep working. A remote key
/// is `machine:<uuid>:<root>`, which can never collide with a local root (roots are absolute).
nonisolated struct ProjectKey: Hashable, Sendable {
    let machineId: UUID?
    /// Absolute path of the project root on the machine that owns it.
    let root: String

    init(machineId: UUID? = nil, root: String) {
        self.machineId = machineId
        self.root = root
    }

    static let remotePrefix = "machine:"

    var isRemote: Bool { machineId != nil }

    var id: String {
        guard let machineId else { return root }
        return Self.remotePrefix + machineId.uuidString.lowercased() + ":" + root
    }

    /// Parse a key's string form. Anything that is not a well-formed remote key is a local root.
    init(id: String) {
        if id.hasPrefix(Self.remotePrefix) {
            let rest = id.dropFirst(Self.remotePrefix.count)
            if let colon = rest.firstIndex(of: ":"),
                let uuid = UUID(uuidString: String(rest[rest.startIndex..<colon]))
            {
                self.init(machineId: uuid, root: String(rest[rest.index(after: colon)...]))
                return
            }
        }
        self.init(machineId: nil, root: id)
    }

    var projectName: String { Self.name(ofRoot: root) }

    /// The last component of a root, from the string alone. `URL(fileURLWithPath:)` would
    /// `lstat` the path to decide whether it is a directory, on the main thread, for every
    /// sidebar rebuild and project row (and for a remote root, against the wrong machine).
    static func name(ofRoot root: String) -> String { (root as NSString).lastPathComponent }
}

/// Where a project's daemon listens. Local is `~/.pu/daemon.sock`; a machine's endpoint is the
/// local end of its SSH forward, `~/.pu/machines/<id>/daemon.sock`.
nonisolated struct DaemonEndpoint: Hashable, Sendable {
    let machineId: UUID?
    let socketPath: String

    var isLocal: Bool { machineId == nil }

    static var local: DaemonEndpoint {
        DaemonEndpoint(machineId: nil, socketPath: localSocketPath)
    }

    static var localSocketPath: String {
        #if os(macOS)
        FileManager.default.homeDirectoryForCurrentUser.path + "/.pu/daemon.sock"
        #else
        // iOS has no local daemon; this path inside the app container never answers.
        NSHomeDirectory() + "/.pu/daemon.sock"
        #endif
    }

    /// A machine's endpoint: its SSH forward's socket, or for a mesh computer the local
    /// daemon's virtual socket for that member (C41).
    static func machine(_ id: UUID) -> DaemonEndpoint {
        DaemonEndpoint(machineId: id, socketPath: MachinePaths.socketPath(machineId: id))
    }

    /// Whether this endpoint is a mesh computer's virtual socket, served by the local daemon.
    var isMesh: Bool {
        MeshMachines.memberId(socketPath: socketPath, puDirectory: MachinePaths.puDirectory) != nil
    }

    /// How this endpoint is reached. With no provider installed (macOS) it is the Unix socket
    /// at `socketPath`; a platform that reaches machines another way (the iPad, over SSH)
    /// installs `transportProvider` and every client made from an endpoint uses it. The iPad
    /// reaches a mesh machine over its mesh session instead.
    var transport: any DaemonTransport {
        if let provided = Self.transportOverride?(self) { return provided }
        #if os(iOS)
        // A mesh machine is reached over this iPad's own mesh session.
        if let machineId, MeshMachines.isMachineId(machineId) { return MeshMachineTransport(machineId: machineId) }
        #endif
        if let provided = Self.transportProvider?(self) { return provided }
        #if os(iOS)
        // iOS has no Unix-socket daemon: a machine is always reached over its SSH session (the
        // provider's transport, also when no provider is installed yet, as in unit tests), and
        // the local endpoint never answers.
        guard let machineId else { return UnreachableLocalTransport() }
        return SSHExecTransport(machineId: machineId, sessions: SSHMachineSessions.shared)
        #else
        return UnixSocketTransport(socketPath: socketPath)
        #endif
    }

    func makeClient() -> DaemonClient { DaemonClient(socketPath: socketPath, transport: transport) }

    typealias TransportProvider = @Sendable (DaemonEndpoint) -> any DaemonTransport

    /// A provider scoped to the current task and its children, consulted before
    /// `transportProvider`. Tests use it so nothing outside the test observes their transport.
    @TaskLocal static var transportOverride: TransportProvider?

    /// The platform's transport hook. Nil on macOS.
    static var transportProvider: TransportProvider? {
        get { providerLock.withLock { installedProvider } }
        set { providerLock.withLock { installedProvider = newValue } }
    }

    private static let providerLock = NSLock()
    nonisolated(unsafe) private static var installedProvider: TransportProvider?
}

nonisolated extension DaemonEndpoint {
    /// The endpoint a socket path names: a machine's when it is `MachinePaths.socketPath` for
    /// that machine (an SSH forward or a mesh computer's virtual socket), otherwise the local one
    /// (unreachable on iOS).
    init(socketPath: String) {
        let parts = socketPath.split(separator: "/")
        if let member = MeshMachines.memberId(socketPath: socketPath, puDirectory: MachinePaths.puDirectory) {
            self.init(machineId: MeshMachines.uuid(memberId: member), socketPath: socketPath)
        } else if parts.count >= 2, parts.last == "daemon.sock", let id = UUID(uuidString: String(parts[parts.count - 2])),
            MachinePaths.socketPath(machineId: id) == socketPath
        {
            self.init(machineId: id, socketPath: socketPath)
        } else {
            self.init(machineId: nil, socketPath: socketPath)
        }
    }
}

/// Filesystem locations shared with the CLI (`crates/pu-core/src/paths.rs`).
nonisolated enum MachinePaths {
    #if os(macOS)
    static var puDirectory: String { FileManager.default.homeDirectoryForCurrentUser.path + "/.pu" }
    #else
    static var puDirectory: String { NSHomeDirectory() + "/.pu" }
    #endif
    #if os(macOS)
    static var registryPath: String { puDirectory + "/machines.json" }
    #else
    /// The iPad keeps its own registry in its container, not synced with any Mac (MACH-011).
    static var registryPath: String {
        let support = FileManager.default.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0]
        return support.appendingPathComponent("PurePoint/machines.json").path
    }
    #endif
    static var machinesDirectory: String { puDirectory + "/machines" }

    /// Machine ids are written lowercase, as the CLI's UUID formatter does, so both name the
    /// same directory.
    static func directory(machineId: UUID) -> String {
        machinesDirectory + "/" + machineId.uuidString.lowercased()
    }

    /// An SSH machine's forward socket, or a mesh computer's virtual socket
    /// (`~/.pu/mesh/machines/<member-id>/daemon.sock`, C41), which the local daemon creates.
    static func socketPath(machineId: UUID) -> String {
        if let member = MeshMachines.memberId(for: machineId) {
            return MeshMachines.socketPath(memberId: member, puDirectory: puDirectory)
        }
        return directory(machineId: machineId) + "/daemon.sock"
    }

    /// Create `~/.pu/machines/<id>` with both levels at mode 0700.
    static func ensureDirectory(machineId: UUID) throws -> String {
        let fm = FileManager.default
        for dir in [machinesDirectory, directory(machineId: machineId)] {
            try fm.createDirectory(
                atPath: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
            try fm.setAttributes([.posixPermissions: 0o700], ofItemAtPath: dir)
        }
        return directory(machineId: machineId)
    }
}
