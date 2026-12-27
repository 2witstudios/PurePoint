import Foundation

/// What a client shows when the mesh refuses it (C43, plan §9 P5 block, Rev 2.8.1). One table for
/// every client: docs/reference/fixtures/mesh-errors/errors.json. Windows:
/// `ui/src/model/meshErrors.ts`.
nonisolated enum MeshErrors {
    /// The codes a daemon ends or refuses a whole session with.
    static let sessionCodes: Set<String> = ["REVOKED", "CERT_EXPIRED", "SHUTDOWN", "PROTOCOL_MISMATCH", "NOT_IN_MESH"]
    /// Codes that pass by themselves. A stream from another machine ends with the code of the session
    /// between the two machines, which they open again; one that lost its memory to another this
    /// device opened, with `OPENING_ENDED`.
    static let passingCodes: Set<String> = [
        "BUSY", "PEER_BUSY", "PEER_UNREACHABLE", "SHUTDOWN", "CERT_EXPIRED", "OPENING_ENDED",
    ]

    /// The serde-optional `Error.detail` on a mesh refusal. Older daemons send none.
    struct Detail: Decodable, Equatable, Sendable {
        var op: String?
        var memberId: String?
        var projectId: String?
        /// The command an admin would run; filled only when this computer is an admin (ruling 7).
        var grantHint: String?
        /// Whose certificate expired, on `CERT_EXPIRED` (ruling 8): `self` or `peer`.
        var whose: String?
        /// On `not_granted`: false when no grant can allow it on that computer, so neither a hint nor
        /// Ask an admin is offered (#561 gate ruling). Nil (absent) or true keeps today's behaviour.
        var grantable: Bool?
        /// The machines too old to read added admins, and those that gave no answer, by member ID.
        var needsUpdate: [String] = []
        var unreachable: [String] = []
        /// Admins, as `mesh_status` lists them.
        var admins: [MeshAdmin] = []
        /// On `APP_ONLY`: how this app proves that it asks.
        var prove: ProveApp?
        /// On `APP_ONLY`: why the proof that this app gave doesn't count.
        var unproven: String?

        init(op: String? = nil, memberId: String? = nil, projectId: String? = nil, grantHint: String? = nil,
             whose: String? = nil, grantable: Bool? = nil, needsUpdate: [String] = [], unreachable: [String] = [],
             admins: [MeshAdmin] = []) {
            self.op = op
            self.memberId = memberId
            self.projectId = projectId
            self.grantHint = grantHint
            self.whose = whose
            self.grantable = grantable
            self.needsUpdate = needsUpdate
            self.unreachable = unreachable
            self.admins = admins
        }

        private enum CodingKeys: String, CodingKey {
            case op, whose, grantable, unreachable, admins, prove, unproven
            case memberId = "member_id"
            case projectId = "project_id"
            case grantHint = "grant_hint"
            case needsUpdate = "needs_update"
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            func field(_ key: CodingKeys) -> String? { (try? c.decodeIfPresent(String.self, forKey: key)) ?? nil }
            func list<Value: Decodable>(_ key: CodingKeys) -> [Value] {
                ((try? c.decode([Lossy<Value>].self, forKey: key)) ?? []).compactMap(\.value)
            }
            self.init(
                op: field(.op), memberId: field(.memberId), projectId: field(.projectId), grantHint: field(.grantHint),
                whose: field(.whose), grantable: (try? c.decodeIfPresent(Bool.self, forKey: .grantable)) ?? nil,
                needsUpdate: list(.needsUpdate), unreachable: list(.unreachable), admins: list(.admins))
            prove = (try? c.decodeIfPresent(ProveApp.self, forKey: .prove)) ?? nil
            unproven = field(.unproven)
        }
    }

    /// What a daemon wants with the proof that a request comes from this app (Rust: `ProveApp`).
    struct ProveApp: Decodable, Equatable, Sendable {
        let service: String
        let once: String
    }

    /// How a refused computer is tried again.
    enum Retry: String, Sendable {
        case none
        /// MACH-016's reconnect backoff.
        case reconnect
        /// Retried by itself with backoff.
        case backoff
        /// Not until a new policy applies.
        case policyApply = "policy_apply"
    }

    enum Action: Equatable, Sendable {
        /// Copies the grant hint and opens the grant sheet (an admin computer).
        case grant(label: String, copy: String)
        case askAdmin(label: String)
        case retry(label: String)
    }

    struct Row: Equatable, Sendable {
        let code: String
        /// `<name>` is the computer; `<op>` the operation.
        let title: String
        let message: String
        /// The computer's row turns offline.
        let offline: Bool
        let retry: Retry
        let action: Action?
        /// `not_granted`: Grant… with a hint, else Ask an admin.
        var grantable = false
        /// `not_granted` with `detail.grantable == false`: no grant can allow it (ruling 14).
        var messageUngrantable: String?
        /// Logged as a security event.
        var securityEvent = false
        /// This computer left: every machine goes.
        var removesMeshRows = false
        /// `CERT_EXPIRED`: the message by detail.whose; any other or none keeps `message`.
        var messageWhose: WhoseMessages?
        /// Shown only in Devices.
        var devicesOnly = false
        /// Stands in for `<admins>`, `<needs_update>` or `<unreachable>` when the detail names none.
        var unnamed: String?
    }

    struct WhoseMessages: Equatable, Sendable {
        /// `whose: self`, this computer's certificate.
        let current: String
        /// `whose: peer`, the other computer's.
        let peer: String
    }

    static let table: [Row] = [
        Row(code: "not_granted", title: "Not allowed on <name>", message: "<op> needs a grant from an admin.",
            offline: false, retry: .none, action: nil, grantable: true,
            messageUngrantable: "No grant allows <op> on <name>."),
        Row(code: "REVOKED", title: "Removed from the mesh", message: "<name> no longer accepts this machine.",
            offline: true, retry: .none, action: .askAdmin(label: "Ask an admin to re-add this machine")),
        Row(code: "PEER_UNREACHABLE", title: "Can't reach <name>", message: "No route to <name> answered.",
            offline: true, retry: .reconnect, action: .retry(label: "Retry")),
        Row(code: "ANSWER_LOST", title: "No answer from <name>",
            message: "<name> may have done this: the connection ended before it answered. Check before trying again.",
            offline: false, retry: .none, action: nil),
        Row(code: "PEER_IDENTITY", title: "<name> answered with the wrong identity",
            message: "The machine that answered is not <name>.", offline: true, retry: .policyApply, action: nil,
            securityEvent: true),
        Row(code: "NOT_IN_ROSTER", title: "<name> doesn't know this machine yet",
            message: "It will once the mesh policy that added this machine reaches it. Trying again shortly.",
            offline: true, retry: .backoff, action: nil),
        Row(code: "PEER_VERSION", title: "<name> runs an older PurePoint",
            message: "<name> needs a newer PurePoint to work with this machine.", offline: true, retry: .none,
            action: nil),
        Row(code: "PEER_BUSY", title: "<name> is busy", message: "<name> is at its limit. Trying again shortly.",
            offline: false, retry: .backoff, action: nil),
        Row(code: "CERT_EXPIRED", title: "Certificate expired", message: "A mesh certificate has expired.",
            offline: true, retry: .none, action: .askAdmin(label: "Ask an admin to renew it"),
            messageWhose: WhoseMessages(
                current: "This machine's mesh certificate has expired.",
                peer: "<name>'s mesh certificate has expired.")),
        Row(code: "NOT_IN_MESH", title: "Not in a mesh", message: "This machine left the mesh.",
            offline: true, retry: .none, action: nil, removesMeshRows: true),
        Row(code: "HUB_UNREACHABLE", title: "Can't reach the hub",
            message: "This machine's hub link is down. Direct routes still work.", offline: false,
            retry: .reconnect, action: nil),
        Row(code: "NOT_THE_HUB", title: "<name> isn't the hub",
            message: "<name> has a stale hub address. The next policy apply fixes it.", offline: false,
            retry: .policyApply, action: nil, devicesOnly: true),
        Row(code: "MESH_GRANT_NOT_FOUND", title: "This grant already changed",
            message: "The grant is no longer in the policy. Showing the current grants.", offline: false,
            retry: .none, action: nil, devicesOnly: true),
        Row(code: "RECOVERY_KEY_INVALID", title: "That isn't a recovery key", message: "Check it for a typo.",
            offline: false, retry: .none, action: nil),
        Row(code: "RECOVERY_KEY_OTHER_MESH", title: "That is another mesh's recovery key",
            message: "This mesh has its own, shown once when it was made.", offline: false, retry: .none, action: nil),
        Row(code: "RECOVERY_KEY_BEHIND", title: "<name> has newer changes to the mesh",
            message: "They haven't reached this machine. Try again. If <name> is lost or won't come back, turn it off "
                + "and use the key without it: changes this machine hasn't received, such as removing a machine, are then lost.",
            offline: false, retry: .none, action: nil),
        Row(code: "HUB_AHEAD", title: "<name> has newer changes to the mesh",
            message: "They haven't reached this machine yet. Try again.", offline: false, retry: .none, action: nil),
        Row(code: "RECOVERY_KEY_NEEDED", title: "That takes the recovery key",
            message: "<name> became an admin with it, so only the key can end that.",
            offline: false, retry: .none, action: nil),
        Row(code: "FOUNDING_ADMIN_NEEDED", title: "This machine can't make an admin",
            message: "Only <admins> can. Open the page of the new admin there.",
            offline: false, retry: .none, action: nil, unnamed: "the machine that made the mesh"),
        Row(code: "MACHINES_NEED_UPDATE", title: "Some machines run an older PurePoint",
            message: "Update PurePoint on <needs_update> first.",
            offline: false, retry: .none, action: nil, unnamed: "every machine"),
        Row(code: "MACHINES_UNREACHABLE", title: "Can't reach <unreachable>",
            message: "If PurePoint there is out of date, it will miss later changes, including removals, until you update it.",
            offline: false, retry: .none, action: nil, unnamed: "every machine"),
        Row(code: "JOINER_NEEDS_UPDATE", title: "It runs an older PurePoint",
            message: "Update PurePoint on it, then use a new code.",
            offline: false, retry: .none, action: nil),
        Row(code: "NO_ROOT_KEY", title: "This machine can't approve joins yet",
            message: "It is waiting for a key from another admin. Until it has it, approve on <admins>.",
            offline: false, retry: .none, action: nil, unnamed: "another admin machine"),
        Row(code: "ADMIN_LIMIT", title: "The mesh can't take another admin now",
            message: "Machines were made admins 64 times since the recovery key was last used. "
                + "To make room, remove one of them from the mesh; ending its admin role isn't enough. Using the recovery key also starts the count again.",
            offline: false, retry: .none, action: nil),
        Row(code: "POLICY_TOO_LARGE", title: "This machine can't sign that change",
            message: "The mesh has too many entries for it. Make the change on <admins>.",
            offline: false, retry: .none, action: nil, unnamed: "the machine that made the mesh"),
        Row(code: "CONFIRM_ADMINS", title: "The admins have changed",
            message: "Check who stays an admin, then try again.",
            offline: false, retry: .none, action: nil),
    ]

    /// The table's row for a code (matched exactly), or nil for a code it doesn't hold.
    static func row(_ code: String) -> Row? { table.first { $0.code == code } }

    struct Presentation: Equatable, Sendable {
        let title: String
        let message: String
        let action: Action?
        let offline: Bool
        let retry: Retry
    }

    /// What the client shows for a refusal: `computerName` is the computer's roster name. Nil for
    /// a code that isn't a mesh refusal, which the client shows as it does today.
    static func present(
        code: String, computerName: String?, detail: Detail?,
        nameOf: (String) -> String = { MeshNames.name(memberId: $0) ?? $0 }
    ) -> Presentation? {
        guard let row = row(code) else { return nil }
        func nonEmpty(_ value: String?) -> String? { value.flatMap { $0.isEmpty ? nil : $0 } }
        let name = nonEmpty(computerName) ?? nonEmpty(detail?.memberId) ?? "the other machine"
        let op = nonEmpty(detail?.op) ?? "This action"
        func named(_ ids: [String], _ word: MeshNameList.Word) -> String {
            nonEmpty(MeshNameList.joined(ids.map(nameOf), word)) ?? row.unnamed ?? ""
        }
        let fills = [
            ("<name>", name), ("<op>", op), ("<admins>", named(detail?.admins.map(\.memberId) ?? [], .or)),
            ("<needs_update>", named(detail?.needsUpdate ?? [], .and)),
            ("<unreachable>", named(detail?.unreachable ?? [], .and)),
        ]
        func fill(_ text: String) -> String {
            fills.reduce(text) { $0.replacingOccurrences(of: $1.0, with: $1.1) }
        }
        var action = row.action
        var message = row.message
        if row.grantable, detail?.grantable == false, let ungrantable = row.messageUngrantable {
            // No grant can fix it (ruling 14): its own words, no hint (even one sent), no Ask an admin.
            action = nil
            message = ungrantable
        } else if row.grantable {
            action = nonEmpty(detail?.grantHint).map { .grant(label: "Grant…", copy: $0) } ?? .askAdmin(label: "Ask an admin")
        }
        switch (row.messageWhose, detail?.whose) {
        case (let byWhose?, "self"): message = byWhose.current
        case (let byWhose?, "peer"): message = byWhose.peer
        default: break
        }
        return Presentation(
            title: fill(row.title), message: fill(message), action: action, offline: row.offline, retry: row.retry)
    }

    /// What an error site shows for a daemon's refusal. One too old to know the request answers with
    /// its parser's words, which say nothing to a person.
    static func refusalText(code: String, message: String) -> String {
        guard code == "PARSE_ERROR", message.hasPrefix("unknown variant `") else { return message }
        return present(code: "PEER_VERSION", computerName: "That machine", detail: nil)?.message ?? message
    }

    /// The one sentence an error site shows for a refusal (the fixture's `line`): the title, the
    /// message, then what to do. Nil for a code not in the table and for a Devices-only one, where
    /// the site shows the daemon's own message.
    static func line(
        code: String, computerName: String?, detail: Detail?,
        nameOf: (String) -> String = { MeshNames.name(memberId: $0) ?? $0 }
    ) -> String? {
        guard row(code)?.devicesOnly == false,
            let shown = present(code: code, computerName: computerName, detail: detail, nameOf: nameOf)
        else { return nil }
        let next: String = switch shown.action {
        case nil: ""
        case .grant(_, let copy)?: " An admin can run: " + copy
        case .askAdmin(let label)?, .retry(let label)?: " " + label + "."
        }
        return shown.title + ". " + shown.message + next
    }
}
