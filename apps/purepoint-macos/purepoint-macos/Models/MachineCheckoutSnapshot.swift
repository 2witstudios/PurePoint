import Foundation

/// What a computer last reported, kept so its checkouts are shown (greyed, "Not connected yet")
/// from launch until it answers, rather than missing (MESH-TREE.1: offline is never hidden).
/// Only the tree's shape is kept: each checkout's root, the identity fields the rows need
/// (project ID, remote key, repository name, branch, head; never the remote URL) and its worktrees. Agents and
/// terminals are not: they appear when the computer reconnects (D-H23). It is bounded:
/// `maxCheckouts` per computer and `maxWorktrees` per checkout.
nonisolated struct MachineCheckoutSnapshot: Codable, Equatable, Sendable {
    struct Worktree: Codable, Equatable, Sendable {
        let id: String
        let branch: String
        let parentWorktreeId: String?
        let path: String

        enum CodingKeys: String, CodingKey {
            case id, branch, path
            case parentWorktreeId = "parent_worktree_id"
        }
    }

    struct Checkout: Codable, Equatable, Sendable {
        let root: String
        let projectId: String?
        let remoteKey: String?
        let currentBranch: String?
        let head: String?
        /// The project's title in its original case (C1 Rev 2.1.2); absent in older snapshots.
        let repoName: String?
        let worktrees: [Worktree]

        enum CodingKeys: String, CodingKey {
            case root, head, worktrees
            case projectId = "project_id"
            case remoteKey = "remote_key"
            case currentBranch = "current_branch"
            case repoName = "repo_name"
        }

        init(root: String, identity: ProjectIdentity?, worktrees: [Worktree]) {
            self.root = root
            projectId = identity?.projectId
            remoteKey = identity?.remoteKey
            currentBranch = identity?.currentBranch
            head = identity?.head
            repoName = identity?.repoName
            self.worktrees = worktrees
        }

        /// What the seeded row groups and titles by; nil when the daemon reported none.
        var identity: ProjectIdentity? {
            let identity = ProjectIdentity(
                projectId: projectId, remoteKey: remoteKey, currentBranch: currentBranch, head: head, repoName: repoName)
            return identity.isReported ? identity : nil
        }
    }

    nonisolated static let maxCheckouts = 500
    nonisolated static let maxWorktrees = 200

    var checkouts: [Checkout]

    /// A computer's report, bounded: the first `maxCheckouts` checkouts in the order it reported
    /// them (all seen in this report), each with its first `maxWorktrees` worktrees.
    init(checkouts: [Checkout]) {
        self.checkouts = checkouts.prefix(Self.maxCheckouts).map { checkout in
            guard checkout.worktrees.count > Self.maxWorktrees else { return checkout }
            return Checkout(
                root: checkout.root, identity: checkout.identity,
                worktrees: Array(checkout.worktrees.prefix(Self.maxWorktrees)))
        }
    }
}

extension MachineCheckoutSnapshot.Worktree {
    init(_ worktree: WorktreeModel) {
        self.init(id: worktree.id, branch: worktree.branch, parentWorktreeId: worktree.parentWorktreeId, path: worktree.path)
    }

    /// The worktree row it stands for until the computer reports the live one.
    var model: WorktreeModel {
        WorktreeModel(
            id: id, name: (path as NSString).lastPathComponent, path: path, branch: branch, status: "unknown",
            agents: [], parentWorktreeId: parentWorktreeId)
    }
}

/// Every computer's last snapshot, in one versioned UserDefaults entry. A version this build does
/// not know (a newer app wrote it) reads as absent and is never overwritten, so a downgrade
/// loses nothing.
@MainActor
final class MachineCheckoutSnapshotStore {
    static let shared = MachineCheckoutSnapshotStore()

    nonisolated static let storageKey = "PurePointMachineCheckouts"
    nonisolated static let currentVersion = 1

    /// The stored form: `machines` keyed by lowercased machine UUID.
    nonisolated struct Envelope: Codable, Equatable, Sendable {
        var version: Int
        var machines: [String: MachineCheckoutSnapshot]
    }

    /// Nil keeps the snapshots in memory only (the sidebar fixtures).
    private let defaults: UserDefaults?
    private let key: String
    private var machines: [String: MachineCheckoutSnapshot]
    /// A newer build wrote the stored entry: this one reads nothing from it and writes nothing.
    private let isNewerOnDisk: Bool

    init(defaults: UserDefaults? = .standard, key: String = MachineCheckoutSnapshotStore.storageKey) {
        self.defaults = defaults
        self.key = key
        let data = defaults?.data(forKey: key)
        machines = Self.migrate(data)?.machines ?? [:]
        isNewerOnDisk = Self.storedVersion(data).map { $0 > Self.currentVersion } ?? false
    }

    /// The version a stored entry declares, read even when the rest is a format this build
    /// does not know.
    nonisolated static func storedVersion(_ data: Data?) -> Int? {
        struct Version: Decodable { let version: Int }
        return data.flatMap { try? JSONDecoder().decode(Version.self, from: $0).version }
    }

    /// The stored envelope brought to `currentVersion`, or nil when there is none, it cannot be
    /// read, or a newer build wrote it. Version 1 is the first; later versions migrate here.
    nonisolated static func migrate(_ data: Data?) -> Envelope? {
        guard let data, let envelope = try? JSONDecoder().decode(Envelope.self, from: data) else { return nil }
        switch envelope.version {
        case currentVersion: return envelope
        default: return nil
        }
    }

    func snapshot(for machineId: UUID) -> MachineCheckoutSnapshot? {
        machines[Self.id(machineId)]
    }

    func save(_ snapshot: MachineCheckoutSnapshot, for machineId: UUID) {
        guard machines[Self.id(machineId)] != snapshot else { return }
        machines[Self.id(machineId)] = snapshot
        write()
    }

    /// Forgets the computers no longer registered (removed here, by the CLI or elsewhere). With
    /// `keepingMesh`, a mesh computer's snapshot stays whether or not it is listed: before the
    /// roster has been read, a mesh computer missing from `machineIds` has not left.
    func retain(machineIds: Set<UUID>, keepingMesh: Bool = false) {
        let kept = Set(machineIds.map(Self.id))
        let before = machines.count
        machines = machines.filter { key, _ in
            kept.contains(key) || (keepingMesh && UUID(uuidString: key).map(MeshMachines.isMachineId) == true)
        }
        if machines.count != before { write() }
    }

    /// Remove Computer forgets what it last reported.
    func remove(_ machineId: UUID) {
        guard machines.removeValue(forKey: Self.id(machineId)) != nil else { return }
        write()
    }

    private func write() {
        guard !isNewerOnDisk else { return }
        let envelope = Envelope(version: Self.currentVersion, machines: machines)
        guard let defaults, let data = try? JSONEncoder().encode(envelope) else { return }
        defaults.set(data, forKey: key)
    }

    private nonisolated static func id(_ machineId: UUID) -> String { machineId.uuidString.lowercased() }
}
