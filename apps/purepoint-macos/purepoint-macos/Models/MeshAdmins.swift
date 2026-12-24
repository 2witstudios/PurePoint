import Foundation
import Observation

// Who is an admin of the mesh, and what a screen needs to make one, stop one, or say who stays one
// when the recovery key is used. A founding admin was made by the recovery key (or made the mesh):
// it can make others, and only the key ends its role. Any admin can stop an added one. Pure.
// Windows: `ui/src/model/meshAdmins.ts`.

nonisolated extension MeshRoster {
    private typealias Words = MachinesPage.Words

    /// `member`'s name in a sentence: "this Mac" for this machine.
    private func named(_ member: String) -> String {
        member == thisMember ? Words.text("<here>") : name(of: member)
    }

    /// `member`'s role, when it is an admin.
    func adminEntry(_ member: String?) -> MeshAdmin? { admins.first { $0.memberId == member } }

    /// The machines that can make an admin: "attic or studio"; empty when none is known.
    var foundingNames: String {
        MeshNameList.joined(admins.filter(\.founding).map { named($0.memberId) }, .or)
    }

    /// Every admin but this machine: who can give it the key it waits for.
    var otherAdminNames: String {
        MeshNameList.joined(admins.filter { $0.memberId != thisMember }.map { named($0.memberId) }, .or)
    }

    /// The mesh has admins another admin made, whose policies a machine too old can't read.
    var hasAddedAdmins: Bool { admins.contains { !$0.founding } }

    /// The role line on a machine's page.
    func roleLine(_ member: String) -> String {
        guard let entry = adminEntry(member) else { return Words.roleNone }
        guard !entry.founding, let maker = entry.addedBy else { return Words.roleFounding }
        return Words.text(Words.roleAdded, admin: named(maker))
    }

    /// This machine's page: every admin, and who added it.
    var adminLine: String {
        admins.map { admin in
            let name = admin.memberId == thisMember ? MachinesPage.thisMachine : name(of: admin.memberId)
            return admin.addedBy.map { Words.text(Words.adminListAdded, name: name, admin: named($0)) } ?? name
        }.joined(separator: ", ")
    }

    /// Why this machine, an admin, can't approve `row` now; nil when it can. It can still refuse it.
    func approvalBlocked(_ row: MeshDeviceJoin.Row) -> String? {
        if !rootKey { return Words.text(Words.adminWaitingShort, admins: otherAdminNames) }
        // One too old to read added admins can't be let in where there are any.
        return row.needsUpdate && hasAddedAdmins ? Words.joinNeedsUpdate : nil
    }

    /// Whether this machine may make `member` an admin.
    func canMakeAdmin(_ member: String) -> Bool { founding && adminEntry(member) == nil }

    /// Where `member` can be made an admin, when that isn't here; nil when it is one, or it can be.
    func makeAdminElsewhere(_ member: String) -> String? {
        guard adminEntry(member) == nil, !founding, !foundingNames.isEmpty else { return nil }
        return Words.text(Words.adminOnly, admins: foundingNames)
    }

    /// Whether this machine may end `member`'s role: only the recovery key ends a founding one.
    func canStopAdmin(_ member: String) -> Bool { isAdmin && adminEntry(member)?.founding == false }

    // MARK: - Checking the other machines

    /// The machines that stand in the way of a new admin, by name.
    struct InTheWay: Equatable, Sendable {
        /// Too old: nothing gets past them but an update.
        var needsUpdate: [String] = []
        /// No answer: the person may go ahead anyway.
        var unreachable: [String] = []
        /// The one to become an admin gave no answer: it has to, as its key comes from its session.
        var newAdmin: String?
        var isEmpty: Bool { needsUpdate.isEmpty && unreachable.isEmpty && newAdmin == nil }
    }

    /// The machines a `mesh_admin_check_result` or a refusal's detail names. `newAdmin`: the member of
    /// the mesh to become an admin.
    func inTheWay(_ detail: MeshErrors.Detail?, newAdmin: String?) -> InTheWay {
        let unreachable = detail?.unreachable ?? []
        return InTheWay(
            needsUpdate: (detail?.needsUpdate ?? []).map(named),
            unreachable: unreachable.filter { $0 != newAdmin }.map(named),
            newAdmin: unreachable.first { $0 == newAdmin }.map(named))
    }

    /// Why an admin wasn't made: the machines to list, or a line to show.
    enum AdminRefusal: Equatable, Sendable {
        case machines(InTheWay)
        case line(String)
    }

    private static let machineCodes: Set = ["MACHINES_NEED_UPDATE", "MACHINES_UNREACHABLE"]

    /// Why `member` wasn't made an admin.
    func addAdminRefusal(
        code: String, message: String, detail: MeshErrors.Detail?, member: String
    ) -> AdminRefusal {
        adminRefusal(code: code, message: message, detail: detail, about: name(of: member), newAdmin: member)
    }

    /// Why a machine that joined wasn't made an admin too. The daemon's own words name the machines in
    /// the way.
    func joinedWithoutAdmin(name: String, code: String, message: String, detail: MeshErrors.Detail?) -> String {
        let reason = Self.machineCodes.contains(code) ? message
            : refusalLine(code: code, message: message, detail: detail, about: name)
        return Self.joinedWithoutAdmin(name: name, reason: reason)
    }

    /// `about`: the machine the request was about.
    func adminRefusal(
        code: String, message: String, detail: MeshErrors.Detail?, about: String, newAdmin: String? = nil
    ) -> AdminRefusal {
        if Self.machineCodes.contains(code) {
            let machines = inTheWay(detail, newAdmin: newAdmin)
            if !machines.isEmpty { return .machines(machines) }
        }
        return .line(refusalLine(code: code, message: message, detail: detail, about: about))
    }

    /// The errors table's line for a refusal, which names `about` when the daemon names no member;
    /// else the daemon's own words.
    func refusalLine(code: String, message: String, detail: MeshErrors.Detail?, about: String) -> String {
        MeshErrors.line(code: code, computerName: detail?.memberId.map(name(of:)) ?? about, detail: detail, nameOf: name(of:))
            ?? message
    }

    /// The join went through and the admin step didn't, because of `reason`.
    static func joinedWithoutAdmin(name: String, reason: String) -> String {
        // The sentence ends by saying so itself.
        let again = " Try again."
        let reason = reason.hasSuffix(again) ? String(reason.dropLast(again.count)) : reason
        let ends = reason.last.map { ".!?".contains($0) } ?? false
        return Words.text(Words.adminApproveFailed, name: name, reason: ends ? reason : reason + ".")
    }

    // MARK: - The recovery key

    /// An admin the person may keep or drop as the recovery key is used.
    struct AdminChoice: Equatable, Sendable, Identifiable {
        let id: String
        let name: String
        /// Who added it, or that only the key removes it, and that this machine doesn't know it, if so.
        let how: String
        /// The other side of a conflict removed it, so keeping it is the person's own choice.
        var removedThere = false
        /// The machine the key is typed on, asked about only when the other side removed it. It can only
        /// be kept: another admin's key lets it leave.
        var isHere = false

        /// The line under its name.
        func note(isNew: Bool) -> String {
            isNew && !isHere ? how + " · " + Words.keepNew : how
        }

        /// What happens to one the other side removed.
        var warning: String? {
            guard removedThere else { return nil }
            return isHere ? Words.keepRemovedHere : Words.text(Words.keepRemovedThere, name: name)
        }
    }

    /// The admins the key's use must name: all but this machine and the one it removes, with those only
    /// the other side of a conflict has; and this machine, first, when that side removed it.
    func adminChoices(removing removed: String?) -> [AdminChoice] {
        // One this side has too comes with both, and only the conflict's entry says it was removed there.
        var all = admins
        for other in conflict?.admins ?? [] {
            if let index = all.firstIndex(where: { $0.memberId == other.memberId }) {
                all[index].removedThere = other.removedThere
            } else {
                all.append(other)
            }
        }
        return adminChoices(all, removing: removed)
    }

    private func adminChoices(_ admins: [MeshAdmin], removing removed: String?) -> [AdminChoice] {
        // The name of an admin that only the other side has and this roster lacks.
        func rival(_ member: String) -> String? {
            members.contains { $0.id == member } ? nil : admins.first { $0.memberId == member }?.rivalName
        }
        func shown(_ member: String) -> String { rival(member) ?? named(member) }
        let here = admins.filter { $0.memberId == thisMember && $0.removedThere }.map {
            AdminChoice(
                id: $0.memberId, name: MachinesPage.thisMachine, how: Words.keepHere, removedThere: true, isHere: true)
        }
        return here + admins.filter { $0.memberId != thisMember && $0.memberId != removed }.map { admin in
            let role = admin.addedBy.map { Words.text(Words.keepAdded, admin: shown($0)) } ?? Words.keepFounding
            // It joins this roster only when it is kept; the warning says so of one removed there.
            let unknown = rival(admin.memberId) != nil && !admin.removedThere
            return AdminChoice(
                id: admin.memberId, name: shown(admin.memberId),
                how: unknown ? role + " · " + Words.text(Words.keepOther) : role, removedThere: admin.removedThere)
        }
    }

    /// What to say of each machine the other side of `conflict` removed that is still in the mesh here,
    /// once the key settled it: only the conflict's own message named them.
    func stillHere(after conflict: PolicyConflict?) -> [String] {
        guard let conflict else { return [] }
        return current.map { Words.text(Words.settleStays, name: $0.name) }
            .filter { conflict.message.contains(". " + $0) }
    }

    /// A refused recovery key: what to say, and the admins to ask about again on `CONFIRM_ADMINS`.
    struct RecoveryRefusal: Equatable, Sendable {
        let line: String
        var admins: [AdminChoice]?
    }

    func recoveryRefusal(
        code: String, message: String, detail: MeshErrors.Detail?, about: String, removing removed: String?
    ) -> RecoveryRefusal {
        RecoveryRefusal(
            line: refusalLine(code: code, message: message, detail: detail, about: about),
            admins: code == "CONFIRM_ADMINS" ? adminChoices(detail?.admins ?? [], removing: removed) : nil)
    }
}

nonisolated extension MeshKeepAndDrop {
    /// Every one of `admins`, kept unless it is in `dropped`; empty when there is none.
    init(_ admins: [MeshRoster.AdminChoice], dropped: Set<String>) {
        guard !admins.isEmpty else {
            self.init()
            return
        }
        let ids = admins.map(\.id)
        self.init(keep: ids.filter { !dropped.contains($0) }, drop: ids.filter(dropped.contains))
    }
}

/// What the recovery key is used for on this machine.
nonisolated enum RecoveryKeyUse: Sendable {
    /// It becomes an admin.
    case makeAdmin
    /// Another admin added it: it becomes one that can add others.
    case makeFounding
    /// It ends a conflict.
    case settle

    typealias Words = MachinesPage.Words
    var title: String {
        switch self {
        case .makeAdmin: Words.recoverTitle
        case .makeFounding: Words.recoverTitleAdded
        case .settle: Words.settleTitle
        }
    }
    var text: String {
        switch self {
        case .makeAdmin: Words.adminText
        case .makeFounding: Words.adminTextAdded
        case .settle: Words.settleText
        }
    }
    var confirm: String {
        switch self {
        case .makeAdmin: Words.adminConfirm
        case .makeFounding: Words.adminConfirmAdded
        case .settle: Words.settleConfirm
        }
    }
    var done: String {
        switch self {
        case .makeAdmin: Words.adminDone
        case .makeFounding: Words.adminDoneAdded
        case .settle: Words.settleDone
        }
    }
}

/// Who stays an admin as the recovery key is used, as its dialog lists them.
nonisolated struct StayingAdmins: Equatable, Sendable {
    /// All but the one the key removes, and this machine, which stays one, unless the other side removed it.
    private(set) var admins: [MeshRoster.AdminChoice]
    var dropped: Set<String>
    /// Those that weren't in the list before.
    private(set) var added: Set<String> = []

    init(admins: [MeshRoster.AdminChoice]) {
        self.admins = admins
        dropped = Self.removedThere(admins)
    }

    /// Never kept unasked.
    private static func removedThere(_ admins: [MeshRoster.AdminChoice]) -> Set<String> {
        Set(admins.filter(\.removedThere).map(\.id))
    }

    /// This machine is in the list, so it isn't certain to stay.
    var asksAboutHere: Bool { admins.contains(where: \.isHere) }

    /// This machine has to be kept before the key can be used on it.
    var canUseKey: Bool { !admins.contains { $0.isHere && dropped.contains($0.id) } }

    var others: MeshKeepAndDrop { MeshKeepAndDrop(admins, dropped: dropped) }

    /// The admins changed meanwhile: list `now`, keeping what was chosen of those still there.
    mutating func relist(_ now: [MeshRoster.AdminChoice]) {
        let before = Set(admins.map(\.id))
        added = Set(now.map(\.id)).subtracting(before)
        dropped.formUnion(Self.removedThere(now).subtracting(Self.removedThere(admins)))
        admins = now
    }
}

/// Asks the other machines whether they can follow a new admin. Only the latest question counts: an
/// answer that lands after another, or after a refusal, is older.
@MainActor @Observable final class MeshAdminCheck {
    /// Nil while they are asked.
    private(set) var found: MeshRoster.InTheWay?
    /// Holds the button back when an answer changes what it does.
    let pause: ConfirmPause
    /// One is too old, or the new admin itself doesn't answer: it can't be made one yet.
    var isBlocked: Bool { found.map { !$0.needsUpdate.isEmpty || $0.newAdmin != nil } ?? false }
    /// Only ones that can't be reached are left: the person may go ahead anyway.
    var needsAnyway: Bool { !isBlocked && found?.unreachable.isEmpty == false }
    @ObservationIgnored private var latest = 0
    @ObservationIgnored private let ask: () async -> MeshRoster.InTheWay

    init(pause: ConfirmPause? = nil, _ ask: @escaping () async -> MeshRoster.InTheWay) {
        self.pause = pause ?? ConfirmPause()
        self.ask = ask
    }

    func run() async {
        latest += 1
        let question = latest
        found = nil
        let answer = await ask()
        if question == latest { settle(answer) }
    }

    /// What a refusal named, which is newer than any answer.
    func show(_ machines: MeshRoster.InTheWay) {
        latest += 1
        settle(machines)
    }

    private func settle(_ machines: MeshRoster.InTheWay) {
        if !machines.isEmpty { pause.start() }
        found = machines
    }
}

/// Holds a dialog's button back for a moment when what it does, or the list it confirms, has just
/// changed: a second click of a double click would confirm what nobody read.
@MainActor @Observable final class ConfirmPause {
    private(set) var isOn = false
    @ObservationIgnored private var latest = 0
    @ObservationIgnored private let wait: () async -> Void

    init(_ wait: @escaping () async -> Void = { try? await Task.sleep(for: .seconds(1)) }) { self.wait = wait }

    func start() {
        latest += 1
        let pause = latest
        isOn = true
        Task {
            await wait()
            if pause == latest { isOn = false }
        }
    }
}
