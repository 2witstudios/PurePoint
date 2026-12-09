import Foundation

/// What a computer last reported, kept so its checkouts are shown (greyed, "Not connected yet")
/// from launch until it answers, rather than missing (MESH-TREE.1: offline is never hidden).
/// Only the tree's shape is kept: each checkout's root, git identity and worktrees. Agents and
/// terminals are not: they appear when the computer reconnects (D-H23).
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
        let identity: ProjectIdentity?
        let worktrees: [Worktree]
    }

    var checkouts: [Checkout]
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
/// not know (a newer app wrote it) reads as empty and is left untouched until the next write.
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

    init(defaults: UserDefaults? = .standard, key: String = MachineCheckoutSnapshotStore.storageKey) {
        self.defaults = defaults
        self.key = key
        machines = Self.migrate(defaults?.data(forKey: key))?.machines ?? [:]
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

    /// Remove Computer forgets what it last reported.
    func remove(_ machineId: UUID) {
        guard machines.removeValue(forKey: Self.id(machineId)) != nil else { return }
        write()
    }

    private func write() {
        let envelope = Envelope(version: Self.currentVersion, machines: machines)
        guard let defaults, let data = try? JSONEncoder().encode(envelope) else { return }
        defaults.set(data, forKey: key)
    }

    private nonisolated static func id(_ machineId: UUID) -> String { machineId.uuidString.lowercased() }
}
