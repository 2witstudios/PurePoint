import CryptoKit
import Foundation

/// Mesh computers as machines (C41, plan §9 P5): every roster computer other than this one, not
/// revoked, is reached through the local daemon's virtual socket
/// `~/.pu/mesh/machines/<member-id>/daemon.sock`, which speaks today's IPC; the iPad reaches it
/// over its own mesh session.
/// Windows: `ui/src/model/meshMachines.ts`.
nonisolated enum MeshMachines {
    /// The stable machine ID for a member: the apps key machines by UUID (hidden projects,
    /// checkout snapshots, project keys), so a member always maps to the same one. A version 8
    /// UUID from SHA-256 of the member ID.
    static func uuid(memberId: String) -> UUID {
        var bytes = Array(SHA256.hash(data: Data(("purepoint-mesh-member:" + memberId).utf8)).prefix(16))
        bytes[6] = (bytes[6] & 0x0F) | 0x80
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]))
    }

    /// The machine for a roster computer.
    static func machine(for member: MeshDeviceCatalog.RosterMember) -> Machine {
        Machine(name: member.name, meshMemberId: member.id)
    }

    // MARK: - Which machine IDs are mesh members

    private static let lock = NSLock()
    nonisolated(unsafe) private static var members: [UUID: String] = [:]

    /// Record the roster: computers' endpoints then resolve to their virtual sockets, and a
    /// refusal naming a member shows its name. Members are only ever added: a client made for a
    /// member that left keeps its (dead) socket path.
    static func register(_ roster: [MeshDeviceCatalog.RosterMember]) {
        lock.withLock {
            for member in roster {
                if member.kind == "computer" { members[uuid(memberId: member.id)] = member.id }
            }
        }
        for member in roster { MeshNames.register(member.name, memberId: member.id) }
    }

    /// The member a machine ID stands for, nil for one no roster has listed yet.
    static func memberId(for machineId: UUID) -> String? {
        lock.withLock { members[machineId] }
    }

    // MARK: - Paths

    static func directory(puDirectory: String) -> String { puDirectory + "/mesh/machines" }

    static func socketPath(memberId: String, puDirectory: String) -> String {
        directory(puDirectory: puDirectory) + "/" + memberId + "/daemon.sock"
    }

    /// The member whose virtual socket `path` is, nil for any other path.
    static func memberId(socketPath path: String, puDirectory: String) -> String? {
        let prefix = directory(puDirectory: puDirectory) + "/"
        let suffix = "/daemon.sock"
        guard path.hasPrefix(prefix), path.hasSuffix(suffix), path.count > prefix.count + suffix.count else {
            return nil
        }
        let member = String(path.dropFirst(prefix.count).dropLast(suffix.count))
        return member.contains("/") ? nil : member
    }

    // MARK: - Roster changes

    /// Whether a SubscribeMesh frame means the roster should be read again: every snapshot (the
    /// daemon sends a fresh one when a member leaves the roster or this computer leaves the mesh),
    /// a change of the admins, which `mesh_status` lists with what this computer may do,
    /// an event for a member the roster doesn't list (one just added), and an event from a member
    /// on a newer policy than the one last read (a policy apply, which can grant what a refusal
    /// was waiting for).
    static func rosterMayHaveChanged(
        _ frame: MeshDeviceCatalog.StreamMessage, listed: Set<String>, policyVersion: Int? = nil
    ) -> Bool {
        switch frame {
        case .snapshot, .admins:
            return true
        case .event(let entry):
            if !listed.contains(entry.memberId) { return true }
            guard let theirs = entry.policyVersion, let ours = policyVersion else { return false }
            return theirs > ours
        case .pending, .deviceSessions, .projectSettings, .joining:
            return false
        }
    }
}

/// This computer's mesh as `mesh_status` reports it: who it is and the signed roster.
nonisolated struct MeshRoster: Equatable, Sendable {
    /// This computer's member ID; nil outside a mesh.
    var thisMember: String?
    var members: [MeshDeviceCatalog.RosterMember]
    /// Revoked member IDs.
    var revoked: Set<String>
    /// The signed policy's version; nil outside a mesh.
    var policyVersion: Int? = nil
    /// The virtual machine sockets the daemon could not bind and is retrying (C41, ruling 15).
    var unboundSockets: [UnboundSocket] = []
    /// The signed policy's grants, for Devices' admin actions (C44).
    var grants: [MeshGrants.Grant] = []
    /// Whether phones and tablets can connect here (C45, ruling 26); nil from an older daemon.
    var deviceAccess: MeshDeviceJoin.Access? = nil
    var meshName: String? = nil
    /// The addresses this computer's mesh listener is bound to, `address:port`.
    var listening: [String] = []
    /// The hub, and this computer's link to it (C35); nil when the mesh has none.
    var hub: Hub? = nil
    /// Another admin's policy that conflicts with the one in force here (V9).
    var conflict: PolicyConflict? = nil
    /// The admins in force, in roster order, with everything held beside the policy counted.
    var admins: [MeshAdmin] = []
    /// Whom agents of this computer let in, while the person chose never to be asked (HAND-5.12).
    var letIn: [LetIn] = []
    /// The members that may answer for the person on this computer; nil from an older daemon.
    var known: Set<String>? = nil
    /// Those of the others that the person may have wanted to answer from.
    var tried: Set<String> = []
    /// The person is to be asked once, by itself, which of the others are theirs (HAND-5.15).
    var askWhose = false
    /// The policy names an added admin, or one whose role ended: a machine too old to read that misses
    /// every change. Only the daemon can tell, not the list of admins.
    var addedAdmins = false
    /// This computer can make another one an admin.
    var founding = false
    /// This computer can approve joins; an added admin can't until another gives it the key.
    var rootKey = false

    struct Hub: Equatable, Sendable, Decodable {
        let memberId: String
        let isHub: Bool
        /// This computer's link to it is up; always false on the hub itself.
        let linked: Bool
        private enum CodingKeys: String, CodingKey {
            case linked
            case memberId = "member_id"
            case isHub = "is_hub"
        }
    }

    struct LetIn: Equatable, Sendable, Decodable {
        enum How: String, Decodable, Sendable {
            case member, admin
            /// This computer, which joined the mesh.
            case here
        }
        let member: String
        let how: How
        /// What the agent was called then.
        let agentName: String?
        let at: Int64
        private enum CodingKeys: String, CodingKey {
            case member, how, at
            case agentName = "agent_name"
        }
    }

    /// What an agent did so that `member` is in, a sentence for each.
    func letInByAgents(_ member: String) -> [String] {
        typealias Words = MachinesPage.Words
        return letIn.filter { $0.member == member }.map { entry in
            let words =
                switch entry.how {
                case .member: Words.letInMember
                case .admin: Words.letInAdmin
                case .here: Words.letInHere
                }
            let agent = entry.agentName.map { Words.text(Words.letInAgent, name: $0) } ?? Words.letInSomeAgent
            return Words.text(words, name: name(of: member), time: MeshDeviceText.day(entry.at))
                .replacingOccurrences(of: "<agent>", with: agent)
        }
    }

    /// Who can't answer for the person on this computer until they confirm it here (HAND-5.12).
    var unconfirmed: [MeshDeviceCatalog.RosterMember] {
        guard let known else { return [] }
        return current.filter { $0.id != thisMember && !known.contains($0.id) }
    }

    /// Whether an agent of this computer let `member` in: then it is confirmed on its own.
    func isByAnAgent(_ member: String) -> Bool { letIn.contains { $0.member == member } }

    /// Two admins signed different policies: neither replaces the other until an admin signs again.
    struct PolicyConflict: Equatable, Sendable, Decodable {
        /// What happened, in the daemon's words.
        let message: String
        /// Settling it takes the recovery key, not just signing again.
        let recovery: Bool
        /// With `recovery`: the admins only the other side has, which the key's use asks about too.
        var admins: [MeshAdmin] = []

        private enum CodingKeys: String, CodingKey { case message, recovery, admins }

        init(message: String, recovery: Bool, admins: [MeshAdmin] = []) {
            self.message = message
            self.recovery = recovery
            self.admins = admins
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            self.init(
                message: try c.decode(String.self, forKey: .message), recovery: try c.decode(Bool.self, forKey: .recovery),
                admins: ((try? c.decode([Lossy<MeshAdmin>].self, forKey: .admins)) ?? []).compactMap(\.value))
        }
    }

    /// Whether this computer is an admin of the mesh: its own roster entry says so (C19).
    var isAdmin: Bool {
        guard let thisMember else { return false }
        return members.contains { $0.id == thisMember && $0.admin }
    }

    struct UnboundSocket: Equatable, Sendable, Decodable {
        let memberId: String
        let error: String
        private enum CodingKeys: String, CodingKey {
            case memberId = "member_id"
            case error
        }
    }

    static let none = MeshRoster(thisMember: nil, members: [], revoked: [])

    /// Whether going from `old` to this roster is a policy apply: new members, revocations or
    /// policy version. A refusal that waits for one (`retry: policy_apply`) probes again then.
    func isPolicyApply(after old: MeshRoster) -> Bool {
        members != old.members || revoked != old.revoked || policyVersion != old.policyVersion || grants != old.grants
    }

    /// Devices' warning rows: the sockets that could not be bound, named from the roster, then why
    /// phones and tablets can't connect here (C45, ruling 26).
    var unboundSocketWarnings: [String] {
        unboundSockets.map { socket in
            let name = members.first { $0.id == socket.memberId }?.name ?? socket.memberId
            return "Can't open the mesh endpoint for \(name): \(socket.error)"
        } + [MeshDeviceJoin.accessWarning(deviceAccess)].compactMap { $0 }
    }

    /// A member's roster name, else its ID.
    func name(of member: String) -> String {
        members.first { $0.id == member }?.name ?? member
    }

    /// Every member's name by its ID, computers and devices.
    var memberNames: [String: String] {
        Dictionary(members.map { ($0.id, $0.name) }, uniquingKeysWith: { first, _ in first })
    }

    /// The members still in the mesh.
    var current: [MeshDeviceCatalog.RosterMember] { members.filter { !revoked.contains($0.id) } }

    /// The computers reached through a virtual socket: kind computer, not this one, not revoked.
    var computers: [MeshDeviceCatalog.RosterMember] {
        guard thisMember != nil else { return [] }
        return members.filter { $0.kind == "computer" && $0.id != thisMember && !revoked.contains($0.id) }
    }

    /// The member a sidebar machine row stands for (nil: this one), while it is in the mesh.
    func member(machineId: UUID?) -> String? {
        guard let machineId else { return thisMember }
        return computers.first { MeshMachines.uuid(memberId: $0.id) == machineId }?.id
    }

    /// A `mesh_result` line; nil for any other reply.
    static func decode(_ line: Data) -> MeshRoster? {
        guard let reply = try? JSONDecoder().decode(Reply.self, from: line), reply.type == "mesh_result" else {
            return nil
        }
        guard let mesh = reply.mesh else { return MeshRoster.none }
        let policy = reply.policy
        let admins = (reply.admins ?? []).compactMap(\.value)
        // Not the policy's own marks: a role ended beside the policy is still marked there.
        let adminIds = Set(admins.map(\.memberId))
        return MeshRoster(
            thisMember: mesh.memberId,
            members: (policy?.members ?? []).map {
                MeshDeviceCatalog.RosterMember(
                    id: $0.id, kind: $0.kind, name: $0.name, admin: adminIds.contains($0.id),
                    certNotAfter: $0.certNotAfter)
            },
            revoked: Set((policy?.revoked ?? []).compactMap(\.id)),
            policyVersion: mesh.policyVersion,
            unboundSockets: reply.unboundMachineSockets ?? [],
            grants: (policy?.grants ?? []).compactMap(\.value),
            deviceAccess: reply.devices?.value, meshName: mesh.name, listening: reply.listening ?? [],
            hub: reply.hub, conflict: reply.policyConflict, admins: admins,
            letIn: (reply.letIn ?? []).compactMap(\.value),
            known: reply.known.map(Set.init), tried: Set(reply.tried ?? []),
            askWhose: reply.askWhose ?? false,
            addedAdmins: mesh.addedAdmins ?? false, founding: mesh.founding ?? false, rootKey: mesh.rootKey ?? false)
    }

    private struct Reply: Decodable {
        let type: String
        let mesh: Summary?
        let policy: Policy?
        let unboundMachineSockets: [UnboundSocket]?
        let devices: Lossy<MeshDeviceJoin.Access>?
        let listening: [String]?
        let hub: Hub?
        let policyConflict: PolicyConflict?
        let admins: [Lossy<MeshAdmin>]?
        let letIn: [Lossy<LetIn>]?
        let known: [String]?
        let tried: [String]?
        let askWhose: Bool?
        private enum CodingKeys: String, CodingKey {
            case type, mesh, policy, devices, listening, hub, admins, known, tried
            case unboundMachineSockets = "unbound_machine_sockets"
            case policyConflict = "policy_conflict"
            case letIn = "let_in"
            case askWhose = "ask_whose"
        }
    }

    private struct Summary: Decodable {
        let memberId: String
        let policyVersion: Int?
        let name: String?
        let founding: Bool?
        let rootKey: Bool?
        let addedAdmins: Bool?
        private enum CodingKeys: String, CodingKey {
            case name, founding
            case rootKey = "root_key"
            case addedAdmins = "added_admins"
            case memberId = "member_id"
            case policyVersion = "policy_version"
        }
    }

    private struct Policy: Decodable {
        let members: [Member]?
        let revoked: [Revoked]?
        let grants: [Lossy<MeshGrants.Grant>]?
    }

    private struct Member: Decodable {
        let id: String
        let kind: String
        let name: String
        let certNotAfter: Int64?
        private enum CodingKeys: String, CodingKey {
            case id, kind, name
            case certNotAfter = "cert_not_after"
        }
    }

    private struct Revoked: Decodable { let id: String? }
}

/// One daemon reply read for what the typed `DaemonResponse` drops: a `health_report`'s
/// `machine_id` and `daemon_version`, an `error`'s C43 `detail`.
nonisolated enum MeshReply: Equatable, Sendable {
    case health(protocolVersion: Int, machineId: String?, daemonVersion: String?)
    case error(code: String, message: String, detail: MeshErrors.Detail?)
    case other

    static func decode(_ line: Data) -> MeshReply {
        guard let raw = try? JSONDecoder().decode(Raw.self, from: line) else { return .other }
        switch raw.type {
        case "health_report":
            guard let version = raw.protocolVersion else { return .other }
            return .health(protocolVersion: version, machineId: raw.machineId, daemonVersion: raw.daemonVersion)
        case "error":
            guard let code = raw.code else { return .other }
            return .error(code: code, message: raw.message ?? "", detail: raw.detail)
        default:
            return .other
        }
    }

    private struct Raw: Decodable {
        let type: String
        let protocolVersion: Int?
        let machineId: String?
        let daemonVersion: String?
        let code: String?
        let message: String?
        let detail: MeshErrors.Detail?
        private enum CodingKeys: String, CodingKey {
            case type, code, message, detail
            case protocolVersion = "protocol_version"
            case machineId = "machine_id"
            case daemonVersion = "daemon_version"
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            type = try c.decode(String.self, forKey: .type)
            protocolVersion = try? c.decodeIfPresent(Int.self, forKey: .protocolVersion)
            machineId = try? c.decodeIfPresent(String.self, forKey: .machineId)
            daemonVersion = try? c.decodeIfPresent(String.self, forKey: .daemonVersion)
            code = try? c.decodeIfPresent(String.self, forKey: .code)
            message = try? c.decodeIfPresent(String.self, forKey: .message)
            // An older daemon sends no detail, and a malformed one is ignored: the code decides.
            detail = try? c.decodeIfPresent(MeshErrors.Detail.self, forKey: .detail)
        }
    }
}

/// One `health` probe on a mesh computer's virtual socket (C41), the state source for its row,
/// and what to do next: the mesh-errors fixture's `probe` table. Generic over the C43 table's
/// `offline` and `retry` columns, so Windows (`meshProbeVerdict`) and this read it the same way.
nonisolated enum MeshProbe {
    /// What the probe got (the fixture's `expect.outcome`).
    enum Outcome: Equatable, Sendable {
        case answered(protocolVersion: Int)
        case refused(code: String, detail: MeshErrors.Detail?)
        /// The virtual socket could not be opened; whether this computer's own daemon answers.
        case local(localDaemonRunning: Bool)
        case noAnswer
    }

    /// The row's state before this probe.
    enum Previous: String, Sendable { case connecting, connected, offline }

    /// When to probe next.
    enum Next: String, Sendable {
        /// The normal interval.
        case probe
        /// Soon, while strikes count up.
        case strike
        /// MACH-016's reconnect backoff.
        case reconnect
        case backoff
        /// Not by itself: only after a policy apply or the user's Connect.
        case policyApply = "policy_apply"
        case none

        init(_ retry: MeshErrors.Retry) {
            switch retry {
            case .none: self = .none
            case .reconnect: self = .reconnect
            case .backoff: self = .backoff
            case .policyApply: self = .policyApply
            }
        }

        /// Whether the next probe waits for a policy apply (or the user) rather than a timer.
        var waitsForPolicy: Bool { self == .policyApply || self == .none }

        /// The fixed wait before the next probe: 10 s, 2 s while strikes count; nil for the
        /// reconnect backoff and for a wait on a policy apply.
        var interval: TimeInterval? {
            switch self {
            case .probe: 10
            case .strike: 2
            case .reconnect, .backoff, .policyApply, .none: nil
            }
        }
    }

    /// What one computer's probes carry from one to the next.
    struct Track: Equatable, Sendable {
        var previous: Previous = .connecting
        var strikes = 0
    }

    /// The verdict for `outcome`, moving `track` on: connected or offline become the previous
    /// state and clear the strikes, a strike counts one more, keep clears them.
    static func advance(_ track: inout Track, _ outcome: Outcome, computerName name: String) -> Verdict {
        let verdict = verdict(outcome, computerName: name, previous: track.previous, strikes: track.strikes)
        switch verdict.kind {
        case .connected: track = Track(previous: .connected)
        case .offline: track = Track(previous: .offline)
        case .keep: track.strikes = 0
        case .strike: track.strikes += 1
        }
        return verdict
    }

    struct Verdict: Equatable, Sendable {
        enum Kind: String, Sendable { case connected, offline, keep, strike }
        let kind: Kind
        var title: String? = nil
        var message: String? = nil
        /// The refusal's code, when one made it offline.
        var code: String? = nil
        let retry: Next
    }

    static let strikesBeforeOffline = 3

    /// The fixture's `probe.texts`.
    enum Text {
        static let noAnswer = "<name> did not answer through the mesh."
        static let localDaemonDown = "This machine's PurePoint daemon isn't running, so <name> can't be reached through the mesh."
        static let noEndpoint = "This machine's daemon has no mesh endpoint for <name> yet."
    }

    /// A reply line: a health report from the member is `answered`, one naming another computer is
    /// `PEER_IDENTITY` (the daemon checks it too, C21; this keeps it honest, C41), an error is
    /// `refused` with its code, anything else `noAnswer`.
    static func outcome(reply line: Data, memberId: String) -> Outcome {
        switch MeshReply.decode(line) {
        case .health(let version, let machineId, _):
            if let machineId, machineId != memberId { return .refused(code: "PEER_IDENTITY", detail: nil) }
            return .answered(protocolVersion: version)
        // The daemon's word that the connection to the member ended first.
        case .error("ANSWER_LOST", _, _):
            return .noAnswer
        case .error(let code, _, let detail):
            return .refused(code: code, detail: detail)
        case .other:
            return .noAnswer
        }
    }

    static func verdict(_ outcome: Outcome, computerName name: String, previous: Previous, strikes: Int) -> Verdict {
        func strike(_ text: String, code: String? = nil) -> Verdict {
            guard strikes + 1 >= strikesBeforeOffline else { return Verdict(kind: .strike, retry: .strike) }
            return Verdict(
                kind: .offline, message: text.replacingOccurrences(of: "<name>", with: name), code: code, retry: .reconnect)
        }
        switch outcome {
        case .answered:
            return Verdict(kind: .connected, retry: .probe)
        case .refused(let code, let detail):
            guard let shown = MeshErrors.present(code: code, computerName: name, detail: detail) else {
                return strike(Text.noAnswer, code: code)
            }
            // An online row keeps a connected computer as it is; one never connected shows the words
            // rather than Connecting… for good.
            if shown.offline || previous != .connected {
                return Verdict(
                    kind: .offline, title: shown.title, message: shown.message, code: code, retry: Next(shown.retry))
            }
            return Verdict(kind: .keep, retry: Next(shown.retry))
        case .local(let running):
            return strike(running ? Text.noEndpoint : Text.localDaemonDown)
        case .noAnswer:
            return strike(Text.noAnswer)
        }
    }
}
