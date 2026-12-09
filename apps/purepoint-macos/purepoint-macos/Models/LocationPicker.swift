import Foundation
import Observation

// New worktree's location picker and fetch-first creation (MESH-PROJ.5, contract C6).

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

/// One location New worktree can create at: a checkout of the project.
struct WorktreeLocationOption: Identifiable, Equatable {
    /// `local`, or the computer's machine ID: the value `lastLocation.<project_id>` stores.
    let id: String
    let name: String
    /// The checkout's `ProjectState.projectId` (its `ProjectKey` ID).
    let checkoutId: String
    /// Why this location cannot be chosen now, or nil when it can.
    let unavailableReason: String?
    /// The checkout has a remote but its daemon is older than protocol 24, so it cannot fetch
    /// first: the worktree starts from its local base, and the picker says so.
    var baseIsLocal = false

    var isEnabled: Bool { unavailableReason == nil }

    /// The picker's row: the location, then "base is local" below protocol 24, then why it
    /// cannot be chosen.
    var label: String {
        ([name + (baseIsLocal ? " (base is local)" : "")] + [unavailableReason].compactMap { $0 })
            .joined(separator: " — ")
    }
}

/// The per-client "last location chosen" in each project (C6): `lastLocation.<project_id>` =
/// a machine ID or `local`, until a hub stores it (MESH-PROJ.6). In memory when `defaults` is nil.
final class LastLocationStore {
    static let shared = LastLocationStore(defaults: .standard)
    static let localValue = "local"

    private let defaults: UserDefaults?
    private var memory: [String: String] = [:]

    init(defaults: UserDefaults?) {
        self.defaults = defaults
    }

    static func key(projectId: String) -> String { "lastLocation.\(projectId)" }

    func location(projectId: String) -> String? {
        guard let defaults else { return memory[Self.key(projectId: projectId)] }
        return defaults.string(forKey: Self.key(projectId: projectId))
    }

    func save(_ location: String, projectId: String) {
        guard let defaults else {
            memory[Self.key(projectId: projectId)] = location
            return
        }
        defaults.set(location, forKey: Self.key(projectId: projectId))
    }
}

enum WorktreeLocationPicker {
    /// The value a location is stored as.
    static func locationId(_ location: CheckoutLocation) -> String {
        location.machineId?.uuidString ?? LastLocationStore.localValue
    }

    /// One option per checkout, in the project's location order (Local first, then by
    /// computer name); a location that cannot be reached is shown, disabled, with its reason.
    /// `speaksProjectPlacement` says whether a location's daemon (nil: Local) is protocol 24 or
    /// later; below that a checkout with a remote is labelled "base is local".
    static func options(
        for group: ProjectGroup, speaksProjectPlacement: (UUID?) -> Bool
    ) -> [WorktreeLocationOption] {
        group.checkouts.map { checkout in
            let reason = checkout.location.unreachableReason
                ?? (checkout.project.isProvisional ? "\(checkout.location.name) is still loading" : nil)
            return WorktreeLocationOption(
                id: locationId(checkout.location), name: checkout.location.name,
                checkoutId: checkout.project.projectId, unavailableReason: reason,
                baseIsLocal: checkout.project.identity?.remoteKey != nil
                    && !speaksProjectPlacement(checkout.location.machineId))
        }
    }

    /// The picker appears only when the project has checkouts at more than one location.
    static func showsPicker(for group: ProjectGroup) -> Bool { group.checkouts.count > 1 }

    /// The stored location while it still has a reachable checkout, else the pinned checkout
    /// of the project-row selection, else the first reachable one.
    static func defaultOption(
        _ options: [WorktreeLocationOption], stored: String?, pinnedCheckout: String?
    ) -> WorktreeLocationOption? {
        if let stored, let option = options.first(where: { $0.id == stored && $0.isEnabled }) { return option }
        if let pinnedCheckout, let option = options.first(where: { $0.checkoutId == pinnedCheckout && $0.isEnabled }) {
            return option
        }
        return options.first(where: \.isEnabled)
    }

    /// Fetch the base first only for a project with an identifying remote (C6), on a daemon that
    /// speaks protocol 24 (C7): an older one ignores `fetch_base` and creates from its local base,
    /// so nothing is sent and the picker says the base is local. Otherwise the worktree is created
    /// from the local base as before.
    static func fetchesBase(_ identity: ProjectIdentity?, speaksProjectPlacement: Bool) -> Bool {
        identity?.remoteKey != nil && speaksProjectPlacement
    }
}

/// What New worktree creates once a location is chosen.
enum NewWorktreeKind: Equatable {
    case worktree(name: String?)
    case agent(agent: String, prompt: String, name: String?, command: String?)
}

/// The New worktree sheet (MESH-PROJ.5): the location picker, then a fetch failure's message
/// and its explicit "Use local <base>" choice. The same model on the Mac and the iPad.
@MainActor @Observable
final class NewWorktreeModel: Identifiable {
    let id = UUID()
    let projectId: String
    let projectName: String
    let kind: NewWorktreeKind
    let options: [WorktreeLocationOption]
    let showsPicker: Bool
    var selectedId: String?
    /// The last fetch failure, shown inline; the sheet stays open.
    private(set) var failure: WorktreeFetchFailure?
    /// The location the failure came from, by name.
    private(set) var failedAt: String?
    private(set) var isCreating = false

    init(
        projectId: String, projectName: String, kind: NewWorktreeKind,
        options: [WorktreeLocationOption], showsPicker: Bool, selectedId: String?
    ) {
        self.projectId = projectId
        self.projectName = projectName
        self.kind = kind
        self.options = options
        self.showsPicker = showsPicker
        self.selectedId = selectedId
    }

    var title: String {
        switch kind {
        case .worktree: "New Worktree in \(projectName)"
        case .agent: "New Agent in \(projectName)"
        }
    }

    var selected: WorktreeLocationOption? {
        options.first { $0.id == selectedId && $0.isEnabled }
    }

    var canCreate: Bool { selected != nil && !isCreating }

    var errorMessage: String? {
        guard let failure, let failedAt else { return nil }
        return failure.message(computer: failedAt)
    }

    /// "Use local <base> at <sha>", only after a failure that reported a local tip.
    var useLocalTitle: String? { failure?.useLocalTitle }

    /// A new choice clears the last location's failure.
    func choose(_ optionId: String) {
        guard optionId != selectedId else { return }
        selectedId = optionId
        failure = nil
        failedAt = nil
    }

    func beginCreate() { isCreating = true }

    func failed(_ failure: WorktreeFetchFailure, at location: String) {
        isCreating = false
        self.failure = failure
        failedAt = location
    }

    func finished() { isCreating = false }
}
