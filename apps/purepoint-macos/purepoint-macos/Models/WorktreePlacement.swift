import Foundation

// The daemon's answers about where a new worktree goes (MESH-PROJ.5, MESH-PLACE).

/// `worktree_fetch_failed` (C6): a `fetch_base` worktree whose base could not be fetched from
/// the identifying remote. The daemon created nothing.
nonisolated struct WorktreeFetchFailure: Decodable, Equatable, Sendable {
    let projectRoot: String
    let base: String
    let reason: String
    /// The local base's commit, offered as the explicit "Use local <base>" choice; nil when
    /// there is no local base to fall back to.
    let localTip: String?

    enum CodingKeys: String, CodingKey {
        case base, reason
        case projectRoot = "project_root"
        case localTip = "local_tip"
    }

    init(projectRoot: String, base: String, reason: String, localTip: String?) {
        self.projectRoot = projectRoot
        self.base = base
        self.reason = reason
        self.localTip = localTip
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        projectRoot = try c.decode(String.self, forKey: .projectRoot)
        base = try c.decode(String.self, forKey: .base)
        reason = (try? c.decodeIfPresent(String.self, forKey: .reason)) ?? ""
        let tip = (try? c.decodeIfPresent(String.self, forKey: .localTip)) ?? nil
        localTip = tip?.isEmpty == false ? tip : nil
    }

    /// The inline message: never a silent fallback to a stale local tip.
    func message(computer: String) -> String {
        "Couldn't fetch \(base) from the remote on \(computer). \(reason)"
    }

    /// The explicit fallback's button, or nil when there is no local base to use.
    var useLocalTitle: String? {
        localTip.map { "Use local \(base) at \(String($0.prefix(7)))" }
    }
}

/// `ProjectLocations`' answer (MESH-PLACE): this computer and each mesh computer, with its C31
/// state, whether this computer may spawn there, and whether the checkout is in a folder macOS
/// protects. `default_location` is not read: the picker's seed is the client's last location.
nonisolated struct ProjectLocationsReport: Decodable, Equatable, Sendable {
    nonisolated struct Location: Decodable, Equatable, Sendable {
        /// `local`, or the computer's member ID.
        let key: String
        let state: String
        let canSpawn: Bool
        let tccProtected: Bool

        enum CodingKeys: String, CodingKey {
            case key, state
            case canSpawn = "can_spawn"
            case tccProtected = "tcc_protected"
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            key = try c.decode(String.self, forKey: .key)
            state = try c.decode(String.self, forKey: .state)
            canSpawn = try c.decode(Bool.self, forKey: .canSpawn)
            // Left off the wire when false.
            tccProtected = try c.decodeIfPresent(Bool.self, forKey: .tccProtected) ?? false
        }
    }

    let locations: [Location]
}
