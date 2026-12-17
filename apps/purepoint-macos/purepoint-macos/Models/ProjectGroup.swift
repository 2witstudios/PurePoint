import Foundation

// Projects keyed by project ID (RF-6, MESH-PROJ.2). A project is its git remote: every
// checkout whose daemon reports the same project ID is one project, whichever computer it is
// on. Each checkout keeps its `ProjectKey` (machine, root) as the address its daemon calls use,
// and as the key its checkout-level UI state (layouts, workspaces, drafts, selection) is saved
// under. Only project-level state (order, the project row's expansion) moves to the project ID.

// MARK: - Identity

/// A checkout's git identity as its daemon reports it (MESH-PROJ.1). Every field is optional:
/// a daemon older than the identity fields reports none, and the checkout then groups by its
/// legacy `ProjectKey`.
nonisolated struct ProjectIdentity: Equatable, Sendable, Codable {
    /// `p-…` from the remote key, or `l-…` for a repository with no identifying remote.
    var projectId: String?
    /// The normalized remote, e.g. `github.com/2witstudios/purepoint`.
    var remoteKey: String?
    /// The identifying remote's URL with credentials stripped.
    var remoteURL: String?
    var defaultBranch: String?
    /// Nil when HEAD is detached.
    var currentBranch: String?
    /// HEAD's full SHA.
    var head: String?
    /// Why the identity could not be read; the checkout stays available.
    var gitIdentityError: String?
    /// The repository's name in its original case, from the remote's path (C1 Rev 2.1.2).
    var repoName: String?
    /// The branch against its upstream (C16); nil with no upstream or from an older daemon.
    var upstream: UpstreamStatus?

    init(
        projectId: String? = nil, remoteKey: String? = nil, remoteURL: String? = nil, defaultBranch: String? = nil,
        currentBranch: String? = nil, head: String? = nil, gitIdentityError: String? = nil, repoName: String? = nil,
        upstream: UpstreamStatus? = nil
    ) {
        self.projectId = projectId
        self.remoteKey = remoteKey
        self.remoteURL = remoteURL
        self.defaultBranch = defaultBranch
        self.currentBranch = currentBranch
        self.head = head
        self.gitIdentityError = gitIdentityError
        self.repoName = repoName
        self.upstream = upstream
    }

    enum CodingKeys: String, CodingKey {
        case head, upstream
        case projectId = "project_id"
        case remoteKey = "remote_key"
        case remoteURL = "remote_url"
        case defaultBranch = "default_branch"
        case currentBranch = "current_branch"
        case gitIdentityError = "git_identity_error"
        case repoName = "repo_name"
    }

    /// Lenient, like Swift's `try?` per field: a field of the wrong type reads as absent, so
    /// one bad value never loses the report it came in (the project list, an inventory entry).
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        // An empty string reads as absent too, as on Windows and the phone bridge (MESH-ISSUE.17).
        func field(_ key: CodingKeys) -> String? {
            guard let value = (try? c.decodeIfPresent(String.self, forKey: key)) ?? nil, !value.isEmpty else { return nil }
            return value
        }
        self.init(
            projectId: field(.projectId), remoteKey: field(.remoteKey), remoteURL: field(.remoteURL),
            defaultBranch: field(.defaultBranch), currentBranch: field(.currentBranch), head: field(.head),
            gitIdentityError: field(.gitIdentityError), repoName: field(.repoName),
            upstream: (try? c.decodeIfPresent(UpstreamStatus.self, forKey: .upstream)) ?? nil)
    }

    /// A repository the daemon identified that has no identifying remote yet: it can be
    /// published (MESH-PROJ.3, D-H16). False from a daemon that reports no identity.
    var isUnpublished: Bool { projectId?.isEmpty == false && remoteKey == nil }

    /// Whether the daemon reported anything at all — false from a daemon older than MESH-PROJ.1.
    var isReported: Bool { self != ProjectIdentity() }

    /// The identity a checkout holds after `report` arrives (C1 Rev 2.1.2). A report that names
    /// no project ID (a timed-out or failed read, or an entry without identity fields) keeps the
    /// last identity that had one, so a checkout never drops out of its project for one bad
    /// read, and carries the report's `gitIdentityError` (nil when it has none). It drops the kept
    /// `upstream`, whose ahead/behind may be stale, so no old counts show. Anything else replaces it. Shared with Windows and the phone through
    /// docs/reference/fixtures/project-grouping (MESH-ISSUE.17).
    static func merged(_ report: ProjectIdentity?, keeping previous: ProjectIdentity?) -> ProjectIdentity? {
        let next = report?.isReported == true ? report : nil
        guard next?.projectId?.isEmpty ?? true, var kept = previous, kept.projectId?.isEmpty == false else {
            return next
        }
        kept.gitIdentityError = next?.gitIdentityError
        // The kept counts may be stale (the read that failed would have refreshed them): no ↑n ↓m.
        kept.upstream = nil
        return kept
    }

    /// The repository's name, what a project row is titled: the daemon's `repo_name` in its
    /// original case (C1 Rev 2.1.2), else the (lowercased) remote key's last path component
    /// (D-H15), as an older daemon reports it.
    var repositoryName: String? {
        if let repoName, !repoName.isEmpty { return repoName }
        guard let remoteKey else { return nil }
        let name = remoteKey.split(separator: "/").last.map(String.init)
        return name?.isEmpty == false ? name : nil
    }

    /// What a checkout row is titled: its branch, or the short head when detached.
    var branchTitle: String? {
        if let currentBranch, !currentBranch.isEmpty { return currentBranch }
        if let head, !head.isEmpty { return "detached at " + String(head.prefix(7)) }
        return nil
    }
}

// MARK: - Location

/// Where a checkout lives and runs. "Local" is the computer you are looking from (D-H12).
nonisolated struct CheckoutLocation: Hashable, Sendable {
    enum Health: Hashable, Sendable {
        case online
        case connecting
        case offline(String?)
        case needsAttention(String)
        /// The user disconnected it: its last-known checkouts stay, greyed, with a Connect action.
        case disconnected
        /// Reachable over SSH but not answering for its checkouts: "Daemon stopped", "Needs
        /// update", or "Not connected yet" (shown from its last snapshot since launch).
        case unavailable(String)
    }

    /// Nil for this computer.
    let machineId: UUID?
    /// The computer's name; for this computer, its own name.
    let name: String
    var health: Health = .online

    static func local(name: String) -> CheckoutLocation { CheckoutLocation(machineId: nil, name: name) }

    var isLocal: Bool { machineId == nil }

    var isReachable: Bool { health == .online }

    /// Why actions that need this checkout's daemon are unavailable, or nil when they are not.
    var unreachableReason: String? {
        switch health {
        case .online: return nil
        case .connecting: return "\(name) is connecting"
        case .offline(let detail): return "\(name) is offline" + (detail.map { ": " + $0 } ?? "")
        case .needsAttention(let detail): return "\(name) needs attention: " + detail
        case .disconnected: return "\(name): Disconnected"
        case .unavailable(let reason): return "\(name): " + reason
        }
    }

    /// Local first, then by computer name (D-H19).
    static func precedes(_ a: CheckoutLocation, _ b: CheckoutLocation) -> Bool {
        if a.isLocal != b.isLocal { return a.isLocal }
        let order = a.name.localizedStandardCompare(b.name)
        if order != .orderedSame { return order == .orderedAscending }
        return (a.machineId?.uuidString ?? "") < (b.machineId?.uuidString ?? "")
    }
}

@MainActor
extension CheckoutLocation {
    /// A machine's checkouts as its connection stands now.
    static func machine(_ machine: MachineState) -> CheckoutLocation {
        let health: Health
        // Each state its own reason. Rows seeded from the last snapshot read "Not connected yet"
        // until the computer's first live inventory, whatever the link is doing meanwhile.
        switch machine.state {
        case .connected(.stopped): health = .unavailable("Daemon stopped")
        case .connected(.incompatible): health = .unavailable("Needs update")
        case .disconnected: health = .disconnected
        case _ where machine.showsSnapshot: health = .unavailable("Not connected yet")
        case .connected(.running): health = .online
        case .connecting, .waitingForNetwork: health = .connecting
        case .offline: health = .offline(machine.state.offlineDescription)
        }
        return CheckoutLocation(machineId: machine.machine.id, name: machine.machine.name, health: health)
    }
}

// MARK: - Location filter

/// The sidebar header's location filter (D-H18): every location, this computer, or one other.
nonisolated enum SidebarLocationFilter: Hashable, Sendable, RawRepresentable {
    case all
    case local
    case machine(UUID)

    init(rawValue: String) {
        switch rawValue {
        case "local": self = .local
        default: self = UUID(uuidString: rawValue).map { .machine($0) } ?? .all
        }
    }

    var rawValue: String {
        switch self {
        case .all: "all"
        case .local: "local"
        case .machine(let id): id.uuidString.lowercased()
        }
    }

    func includes(_ location: CheckoutLocation) -> Bool {
        switch self {
        case .all: true
        case .local: location.isLocal
        case .machine(let id): location.machineId == id
        }
    }

    /// The filter as it applies to the computers that exist: one naming a computer that was
    /// removed shows everything rather than an empty tree.
    func resolved(machineIds: [UUID]) -> SidebarLocationFilter {
        if case .machine(let id) = self, !machineIds.contains(id) { return .all }
        return self
    }
}

// MARK: - Groups

/// One checkout of a project: a registered root on one computer, with its worktrees.
@MainActor
struct ProjectCheckout {
    let project: ProjectState
    let location: CheckoutLocation
}

/// One project: every checkout reporting the same project ID (or, from an older daemon, the
/// one checkout its legacy key names).
@MainActor
struct ProjectGroup {
    /// The project ID, or the legacy `ProjectKey.id` when its daemon reports no identity.
    let id: String
    let name: String
    let remoteKey: String?
    /// Main checkouts, Local first, then by computer name.
    let checkouts: [ProjectCheckout]

    /// The checkout that speaks for the project when the project row itself is chosen: the
    /// first reachable one, Local first.
    var primary: ProjectState? {
        (checkouts.first { $0.location.isReachable } ?? checkouts.first)?.project
    }

    /// A repository with no identifying remote (D-H16).
    var isLocalOnly: Bool { remoteKey == nil && id.hasPrefix(ProjectGrouping.localOnlyPrefix) }

    /// "No remote": no identifying remote, and a daemon reported the identity (an older one
    /// reports none, so it says nothing either way).
    var hasNoRemote: Bool {
        remoteKey == nil && checkouts.contains { $0.project.identity?.projectId != nil }
    }

    /// The checkout Publish… acts on from the project row: a no-remote project is one
    /// checkout (its `l-` ID names that one repository), so it is that checkout.
    var publishableCheckout: ProjectCheckout? {
        guard hasNoRemote, checkouts.count == 1, let checkout = checkouts.first,
            checkout.project.identity?.isUnpublished == true
        else { return nil }
        return checkout
    }

    /// The URL Open at <computer>… clones (MESH-PROJ.4): the identifying remote's URL, as any
    /// checkout's daemon reported it (credentials already stripped). Nil for a project with no
    /// remote, or from a daemon that reports no identity: there is nothing to clone.
    var cloneRemoteURL: String? {
        guard remoteKey != nil else { return nil }
        return checkouts.lazy.compactMap { $0.project.identity?.remoteURL }.first { !$0.isEmpty }
    }

    /// The computers Open at <computer>… offers (MESH-PROJ.4): of `computers`, each one that is
    /// reachable and holds no checkout of this project, Local first, then by name. None when
    /// there is no remote to clone.
    func openAtLocations(among computers: [CheckoutLocation]) -> [CheckoutLocation] {
        guard cloneRemoteURL != nil else { return [] }
        let held = Set(checkouts.map(\.location.machineId))
        return computers.filter { $0.isReachable && !held.contains($0.machineId) }
            .sorted(by: CheckoutLocation.precedes)
    }

    /// The branches checked out on two or more computers, main checkouts and worktrees alike:
    /// only their rows name the computer, so the two can be told apart (MESH-ONE). Mirrors the
    /// phone's `PhoneProjectGroup.branchesOnSeveralComputers`.
    var branchesOnSeveralComputers: Set<String> {
        var computers: [String: Set<UUID?>] = [:]
        for checkout in checkouts {
            let branches = [checkout.project.identity?.currentBranch].compactMap { $0 }
                + checkout.project.worktrees.map(\.branch)
            for branch in branches where !branch.isEmpty {
                computers[branch, default: []].insert(checkout.location.machineId)
            }
        }
        return Set(computers.filter { $0.value.count > 1 }.keys)
    }

    /// The keys this project's rows and order were saved under before projects had IDs.
    var legacyKeys: [String] { checkouts.map(\.project.key.id) }
}

@MainActor
enum ProjectGrouping {
    static let localOnlyPrefix = "l-"

    /// The key a checkout groups by: its project ID, else its legacy key (older daemons).
    nonisolated static func groupKey(identity: ProjectIdentity?, key: ProjectKey) -> String {
        if let id = identity?.projectId, !id.isEmpty { return id }
        return key.id
    }

    /// A project's new place: just before `before`, or at the end when nil.
    struct Placement: Equatable { let before: String? }

    /// Where a one-place move of `groupId` among the projects `shown` lands, as the project it
    /// goes just before in the full order `all` (nil: the end). Nil when there is no neighbour
    /// that way. Projects `shown` leaves out keep their places.
    nonisolated static func stepTarget(_ groupId: String, step: Int, shown: [String], all: [String])
        -> Placement?
    {
        guard let index = shown.firstIndex(of: groupId), shown.indices.contains(index + step) else { return nil }
        let neighbour = shown[index + step]
        if step < 0 { return Placement(before: neighbour) }
        let others = all.filter { $0 != groupId }
        guard let at = others.firstIndex(of: neighbour) else { return nil }
        return Placement(before: others.indices.contains(at + 1) ? others[at + 1] : nil)
    }

    /// Every checkout grouped into projects. Groups are in `order` (project IDs, or legacy
    /// keys saved before the migration); groups `order` does not list follow in the order
    /// their first checkout was given. Checkouts are Local first, then by computer name.
    static func groups(_ checkouts: [ProjectCheckout], order: [String] = []) -> [ProjectGroup] {
        var keys: [String] = []
        var byKey: [String: [ProjectCheckout]] = [:]
        for checkout in checkouts {
            let key = checkout.project.groupKey
            if byKey[key] == nil { keys.append(key) }
            byKey[key, default: []].append(checkout)
        }
        let groups = keys.map { key -> ProjectGroup in
            let members = byKey[key, default: []].enumerated().sorted { a, b in
                if a.element.location != b.element.location {
                    return CheckoutLocation.precedes(a.element.location, b.element.location)
                }
                return a.offset < b.offset
            }.map(\.element)
            // Titled by whichever checkout reports `repo_name` (C1 Rev 2.1.2), so an older
            // daemon's checkout listed first does not lowercase the title.
            let remotes = members.compactMap(\.project.identity).filter { $0.remoteKey != nil }
            let identity = remotes.first { $0.repoName?.isEmpty == false } ?? remotes.first
            let name = identity?.repositoryName ?? members.first?.project.projectName ?? key
            return ProjectGroup(id: key, name: name, remoteKey: identity?.remoteKey, checkouts: members)
        }
        return sorted(groups, by: order)
    }

    /// `groups` in `order`. A group's place is the earliest of its project ID and the legacy
    /// keys of its checkouts, so an order saved before the migration still applies.
    static func sorted(_ groups: [ProjectGroup], by order: [String]) -> [ProjectGroup] {
        var rank: [String: Int] = [:]
        for (index, key) in order.enumerated() where rank[key] == nil { rank[key] = index }
        func place(_ group: ProjectGroup) -> Int {
            ([group.id] + group.legacyKeys).compactMap { rank[$0] }.min() ?? Int.max
        }
        return groups.enumerated().sorted { a, b in
            let l = place(a.element)
            let r = place(b.element)
            return l != r ? l < r : a.offset < b.offset
        }.map(\.element)
    }

    /// The groups a location filter keeps, each with only its checkouts at that location.
    static func filtered(_ groups: [ProjectGroup], by filter: SidebarLocationFilter) -> [ProjectGroup] {
        guard filter != .all else { return groups }
        return groups.compactMap { group in
            let kept = group.checkouts.filter { filter.includes($0.location) }
            guard !kept.isEmpty else { return nil }
            return ProjectGroup(id: group.id, name: group.name, remoteKey: group.remoteKey, checkouts: kept)
        }
    }
}

// MARK: - Order

/// The project order in the hub-side settings (MESH-PROJ.6), by project ID: the next order a move
/// or a project ID change asks the daemon for. Before the first move it is the one each daemon
/// saved: local projects, then each computer's.
enum ProjectGroupOrder {
    /// The order with `groupId` moved to `index` among `groups` (as shown, unfiltered), written
    /// into `saved`; nil when nothing moved.
    static func moving(_ groupId: String, to index: Int, in groups: [ProjectGroup], saved: [String]) -> [String]? {
        guard let next = ProjectOrder.moving(groupId, to: index, in: groups.map(\.id), root: { $0 }) else {
            return nil
        }
        return merged(next, into: saved, groups: groups)
    }

    /// A project's ID changed (MESH-PROJ.3): `new` takes `old`'s slot, or, when `new` already
    /// has one, `old` is dropped. Nil when `saved` doesn't change.
    static func renaming(_ old: String, to new: String, in saved: [String]) -> [String]? {
        guard old != new, let index = saved.firstIndex(of: old) else { return nil }
        var order = saved
        if order.contains(new) {
            order.remove(at: index)
        } else {
            order[index] = new
        }
        return order
    }

    /// `shown` (the projects on screen, in their new order) written into `saved`: each shown
    /// project takes the next slot a shown project held, so the keys of projects not on screen
    /// now (a computer that is offline) keep their places. Shown projects `saved` never held
    /// go after it, in their new order.
    static func merged(_ shown: [String], into saved: [String], groups: [ProjectGroup]) -> [String] {
        var owner: [String: String] = [:]
        for group in groups {
            for key in [group.id] + group.legacyKeys { owner[key] = group.id }
        }
        var slotted: Set<String> = []
        var result: [String] = []
        var next = shown.makeIterator()
        var placed = 0
        for key in saved {
            guard let id = owner[key] else {
                result.append(key)
                continue
            }
            // A project saved under its ID and a legacy key holds one slot.
            guard slotted.insert(id).inserted, let item = next.next() else { continue }
            result.append(item)
            placed += 1
        }
        return result + shown.dropFirst(placed)
    }
}

// MARK: - Expansion migration

/// Carries the rows the user closed in the machine-first tree over to the project-first one.
///
/// A project row closed under its machine closes its project; a worktree row closed under its
/// project stays closed under its checkout. Each closed legacy key applies to each of its new
/// rows once, including a checkout that joins its project later: after that the user's own
/// choice stands, even though the legacy keys are left readable (one release) for a downgrade.
/// Only closed legacy keys are tracked, so the bookkeeping never outgrows the legacy set.
nonisolated enum SidebarExpansionMigration {
    /// One row in the new tree with the keys it was saved under before.
    struct Row: Equatable {
        let rowKey: String
        let legacyRowKeys: [String]
    }

    /// The new row keys to record as closed, and the (row, closed legacy key) pairs applied
    /// now. Running it again with its own output changes nothing.
    static func migrate(
        rows: [Row], legacyClosed: Set<String>, alreadyMigrated: Set<String>
    ) -> (closed: Set<String>, migrated: Set<String>) {
        var closed: Set<String> = []
        var migrated: Set<String> = []
        for row in rows {
            for legacy in row.legacyRowKeys where legacyClosed.contains(legacy) {
                let pair = applied(row.rowKey, legacy)
                guard !alreadyMigrated.contains(pair) else { continue }
                migrated.insert(pair)
                closed.insert(row.rowKey)
            }
        }
        return (closed, migrated)
    }

    /// How one applied (row, legacy key) pair is recorded.
    static func applied(_ rowKey: String, _ legacyKey: String) -> String { rowKey + "\u{1F}" + legacyKey }
}
