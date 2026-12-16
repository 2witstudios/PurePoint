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

/// One place New worktree can create at: a checkout of the project. Options are keyed by
/// checkout, not by location, so two clones on one computer are both offered.
struct WorktreeLocationOption: Identifiable, Equatable {
    /// `local`, or the computer's machine ID: the value `lastLocation.<project_id>` stores.
    let locationId: String
    let name: String
    /// The checkout's `ProjectState.projectId` (its `ProjectKey` ID): what the picker selects.
    let checkoutId: String
    /// Why this location cannot be chosen now, or nil when it can.
    var unavailableReason: String?
    /// The checkout's folder, shown when its computer holds another checkout of the project.
    var root: String?
    /// The checkout has a remote but its daemon is older than protocol 24, so it cannot fetch
    /// first: the worktree starts from its local base, and the picker says so.
    var baseIsLocal = false
    /// A caution that leaves the option enabled (a folder macOS protects); nil without one.
    var warning: String?

    var id: String { checkoutId }

    var isEnabled: Bool { unavailableReason == nil }

    /// The picker's row: the location, then "base is local" below protocol 24, then why it
    /// cannot be chosen.
    var label: String {
        let place = name + (root.map { " (\($0))" } ?? "") + (baseIsLocal ? " (base is local)" : "")
        return ([place] + [unavailableReason].compactMap { $0 }).joined(separator: " — ")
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
        let perLocation = Dictionary(grouping: group.checkouts, by: { locationId($0.location) }).mapValues(\.count)
        return group.checkouts.map { checkout in
            let reason = checkout.location.unreachableReason
                ?? (checkout.project.isProvisional ? "\(checkout.location.name) is still loading" : nil)
            let location = locationId(checkout.location)
            return WorktreeLocationOption(
                locationId: location, name: checkout.location.name,
                checkoutId: checkout.project.projectId, unavailableReason: reason,
                root: (perLocation[location] ?? 0) > 1 ? checkout.project.projectRoot : nil,
                baseIsLocal: checkout.project.identity?.remoteKey != nil
                    && !speaksProjectPlacement(checkout.location.machineId))
        }
    }

    /// The picker appears only when the project has checkouts at more than one location.
    static func showsPicker(for group: ProjectGroup) -> Bool { group.checkouts.count > 1 }

    /// The stored location while it still has a reachable checkout (the pinned checkout when it
    /// is there, else that location's first), else the pinned checkout of the project-row
    /// selection, else the first reachable one.
    static func defaultOption(
        _ options: [WorktreeLocationOption], stored: String?, pinnedCheckout: String?
    ) -> WorktreeLocationOption? {
        let enabled = options.filter(\.isEnabled)
        let pinned = pinnedCheckout.flatMap { id in enabled.first { $0.checkoutId == id } }
        if let stored {
            let there = enabled.filter { $0.locationId == stored }
            if let option = there.first(where: { $0 == pinned }) ?? there.first { return option }
        }
        return pinned ?? enabled.first
    }

    /// Why `ProjectLocations` says a location can't be used, by its C31 state; nil for `self`/`ok`.
    static func stateReason(_ state: String, name: String) -> String? {
        switch state {
        case "self", "ok": nil
        case "unreachable": "Can't reach \(name)"
        case "timeout": "\(name) didn't answer in time"
        case "not_granted": "Not allowed on \(name)"
        case "revoked": "\(name) was removed from the mesh"
        case "identity": "\(name) answered with the wrong identity"
        case "version": "\(name) runs an older PurePoint"
        case "expired": "\(name)'s certificate expired"
        default: "\(name) reported an error"
        }
    }

    static func spawnNotGrantedReason(_ name: String) -> String {
        "This computer isn't allowed to start agents on \(name)"
    }

    static func tccWarning(_ name: String) -> String {
        "This checkout on \(name) is in a folder macOS protects (Desktop, Documents, Downloads, iCloud "
            + "Drive or a removable volume). Agents there may stop at a permission prompt no one can answer."
    }

    /// `options` with the report laid over them: a location whose C31 state is not `self`/`ok` is
    /// disabled with that reason; for an agent (`forSpawn`), one whose policy doesn't grant `spawn`
    /// is too; a TCC-protected checkout keeps its option with a warning. `reportKey` maps an
    /// option's `locationId` to its report key (`local`, or the computer's member ID); a location
    /// with none, or one the report doesn't name (an SSH computer), is left as it was.
    static func applying(
        _ report: ProjectLocationsReport, to options: [WorktreeLocationOption], forSpawn: Bool,
        reportKey: (String) -> String?
    ) -> [WorktreeLocationOption] {
        options.map { option in
            guard let key = reportKey(option.locationId),
                let row = report.locations.first(where: { $0.key.lowercased() == key.lowercased() })
            else { return option }
            var applied = option
            applied.unavailableReason = option.unavailableReason
                ?? stateReason(row.state, name: option.name)
                ?? (forSpawn && !row.canSpawn ? spawnNotGrantedReason(option.name) : nil)
            applied.warning = row.tccProtected ? tccWarning(option.name) : nil
            return applied
        }
    }

    /// A full commit ID (SHA-1 or SHA-256, lowercase hex), the only form `base_commit` takes.
    static func isFullCommit(_ text: String) -> Bool {
        (text.count == 40 || text.count == 64) && text.allSatisfy { ("0"..."9").contains($0) || ("a"..."f").contains($0) }
    }

    /// What a refused launch at `computer` says (MESH-BRIDGE codes): readable text for the codes a
    /// new worktree can meet, else the daemon's own message.
    static func launchErrorMessage(code: String, message: String, computer: String) -> String {
        switch code {
        case "SOURCE_UNAVAILABLE":
            "\(computer) couldn't get the starting commit from the project's remote, so nothing was created. "
                + "Push the branch, or choose another location."
        case "PROJECT_NOT_REGISTERED":
            "\(computer) doesn't have this project open. Open it there, then try again."
        case "OP_IN_PROGRESS":
            "\(computer) is still working on this request. Wait a moment, then check the sidebar."
        case "OP_UNKNOWN":
            "\(computer) restarted while starting this, so it may or may not have started. "
                + "Check the sidebar before trying again."
        case "OP_CONFLICT":
            "\(computer) already used this request's ID for a different request. Try again."
        default: message
        }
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
    private(set) var options: [WorktreeLocationOption]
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

    /// The `ProjectLocations` report arrived after the sheet opened: the options take it, and the
    /// person's choice stays.
    func update(_ options: [WorktreeLocationOption]) { self.options = options }

    var forSpawn: Bool {
        if case .agent = kind { return true }
        return false
    }

    func beginCreate() { isCreating = true }

    func failed(_ failure: WorktreeFetchFailure, at location: String) {
        isCreating = false
        self.failure = failure
        failedAt = location
    }

    func finished() { isCreating = false }
}
