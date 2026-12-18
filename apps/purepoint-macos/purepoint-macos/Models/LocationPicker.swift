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

/// The computer a New worktree sheet creates at: since MESH-FOUNDATION only the sheet a fetch
/// failure opens, on the checkout the palette chose.
struct WorktreeLocationOption: Identifiable, Equatable {
    /// `local`, or the computer's machine ID: the value `lastLocation.<project_id>` stores.
    let locationId: String
    let name: String
    /// The checkout's `ProjectState.projectId` (its `ProjectKey` ID).
    let checkoutId: String

    var id: String { checkoutId }
}

/// One computer the palette can start work on (MESH-FOUNDATION): its checkout of the project, or
/// none yet, and then choosing it clones the project there first.
struct SpawnLocation: Identifiable, Equatable {
    /// `local`, or the computer's machine ID: the value `lastLocation.<project_id>` stores.
    let id: String
    let machineId: UUID?
    let name: String
    /// The checkout there (`ProjectState.projectId`); nil when the project isn't there yet.
    let checkoutId: String?
    /// Why this computer cannot be chosen now, or nil when it can.
    var unavailableReason: String?
    /// A caution that leaves it enabled (a folder macOS protects); nil without one.
    var warning: String?

    var isEnabled: Bool { unavailableReason == nil }
    var clonesFirst: Bool { checkoutId == nil }

    /// What the palette's menu shows for it.
    var title: String {
        let place = clonesFirst ? "\(name) (clones first)" : name
        return ([place] + [unavailableReason].compactMap { $0 }).joined(separator: " — ")
    }
}

/// The palette's Location (MESH-FOUNDATION): which computer a new agent or worktree starts on.
/// The palette changes `selectedId`; its caller reads it once the palette answers.
@MainActor @Observable
final class SpawnLocationChoice {
    /// The project (`ProjectGroup.id`) the choice is for.
    let projectId: String
    private(set) var options: [SpawnLocation]
    private(set) var selectedId: String?

    init(projectId: String, options: [SpawnLocation], selectedId: String?) {
        self.projectId = projectId
        self.options = options
        self.selectedId = selectedId
    }

    var selected: SpawnLocation? { options.first { $0.id == selectedId && $0.isEnabled } }

    func select(_ id: String) {
        guard options.contains(where: { $0.id == id && $0.isEnabled }) else { return }
        selectedId = id
    }

    /// The next (or, with a negative `step`, previous) enabled computer, wrapping around: ⌃Tab.
    func cycle(by step: Int) {
        let enabled = options.filter(\.isEnabled)
        guard !enabled.isEmpty else { return }
        let index = enabled.firstIndex { $0.id == selectedId } ?? (step > 0 ? -1 : 0)
        let count = enabled.count
        selectedId = enabled[((index + step) % count + count) % count].id
    }

    /// The local daemon's `ProjectLocations` arrived after the palette opened: the options take
    /// it, and the person's choice stays while it can still be chosen.
    func update(_ options: [SpawnLocation]) {
        self.options = options
        if selected == nil, let first = options.first(where: \.isEnabled) { selectedId = first.id }
    }
}

enum WorktreeLocationPicker {
    /// The value a location is stored as.
    static func locationId(_ location: CheckoutLocation) -> String {
        location.machineId?.uuidString ?? ProjectSettings.localValue
    }

    /// One location per computer, Local first, then by name: each computer holding a checkout of
    /// the project (its first one that can be used), then each of `computers` (the reachable ones
    /// that can clone) that holds none, when the project has a remote to clone.
    /// `preferring` is the checkout the palette was opened from: its computer offers it, not
    /// another clone there.
    static func spawnLocations(
        for group: ProjectGroup, computers: [CheckoutLocation], preferring preferred: String? = nil
    ) -> [SpawnLocation] {
        var byLocation: [String: SpawnLocation] = [:]
        var order: [CheckoutLocation] = []
        for checkout in group.checkouts {
            let id = locationId(checkout.location)
            let reason = checkout.location.unreachableReason
                ?? (checkout.project.isProvisional ? "\(checkout.location.name) is still loading" : nil)
            let isPreferred = reason == nil && checkout.project.projectId == preferred
            if let held = byLocation[id], !isPreferred, held.isEnabled || reason != nil { continue }
            if byLocation[id] == nil { order.append(checkout.location) }
            byLocation[id] = SpawnLocation(
                id: id, machineId: checkout.location.machineId, name: checkout.location.name,
                checkoutId: checkout.project.projectId, unavailableReason: reason)
        }
        for computer in group.openAtLocations(among: computers) where byLocation[locationId(computer)] == nil {
            let id = locationId(computer)
            order.append(computer)
            byLocation[id] = SpawnLocation(id: id, machineId: computer.machineId, name: computer.name, checkoutId: nil)
        }
        return order.sorted(by: CheckoutLocation.precedes).compactMap { byLocation[locationId($0)] }
    }

    /// Where a spawn starts unless the person changes it: the computer of the checkout it was
    /// opened from, else the last one chosen in the project, else the first that can be used.
    static func defaultLocation(_ options: [SpawnLocation], from checkoutId: String?, stored: String?) -> String? {
        let enabled = options.filter(\.isEnabled)
        return (enabled.first { $0.checkoutId != nil && $0.checkoutId == checkoutId }
            ?? enabled.first { $0.id == stored }
            ?? enabled.first)?.id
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

    /// `options` with the report laid over them: a computer whose C31 state is not `self`/`ok` is
    /// disabled with that reason, as is one whose policy doesn't grant `spawn` (`forSpawn`); a
    /// TCC-protected checkout keeps its option with a warning. `reportKey` maps an option's `id`
    /// to its report key (`local`, or the computer's member ID); a computer with none, or one the
    /// report doesn't name (an SSH computer), is left as it was.
    static func applying(
        _ report: ProjectLocationsReport, to options: [SpawnLocation], forSpawn: Bool,
        reportKey: (String) -> String?
    ) -> [SpawnLocation] {
        options.map { option in
            guard let key = reportKey(option.id),
                let row = report.locations.first(where: { $0.key.lowercased() == key.lowercased() })
            else { return option }
            var applied = option
            applied.unavailableReason = option.unavailableReason
                ?? stateReason(row.state, name: option.name)
                ?? (forSpawn && !row.canSpawn ? spawnNotGrantedReason(option.name) : nil)
            applied.warning = row.tccProtected && !option.clonesFirst ? tccWarning(option.name) : nil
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

/// The New worktree sheet (MESH-PROJ.5): a fetch failure's message and its explicit "Use local
/// <base>" choice, at the computer the palette chose. The same model on the Mac and the iPad.
@MainActor @Observable
final class NewWorktreeModel: Identifiable {
    let id = UUID()
    let projectId: String
    let projectName: String
    let kind: NewWorktreeKind
    let selected: WorktreeLocationOption
    /// The last fetch failure, shown inline; the sheet stays open.
    private(set) var failure: WorktreeFetchFailure?
    /// The location the failure came from, by name.
    private(set) var failedAt: String?
    private(set) var isCreating = false

    init(projectId: String, projectName: String, kind: NewWorktreeKind, at selected: WorktreeLocationOption) {
        self.projectId = projectId
        self.projectName = projectName
        self.kind = kind
        self.selected = selected
    }

    var title: String {
        switch kind {
        case .worktree: "New Worktree in \(projectName) on \(selected.name)"
        case .agent: "New Agent in \(projectName) on \(selected.name)"
        }
    }

    var canCreate: Bool { !isCreating }

    var errorMessage: String? {
        guard let failure, let failedAt else { return nil }
        return failure.message(computer: failedAt)
    }

    /// "Use local <base> at <sha>", only after a failure that reported a local tip.
    var useLocalTitle: String? { failure?.useLocalTitle }

    func beginCreate() { isCreating = true }

    func failed(_ failure: WorktreeFetchFailure, at location: String) {
        isCreating = false
        self.failure = failure
        failedAt = location
    }

    func finished() { isCreating = false }
}
