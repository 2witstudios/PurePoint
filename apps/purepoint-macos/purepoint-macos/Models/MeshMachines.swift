import CryptoKit
import Foundation

/// Mesh computers as machines (C41, plan §9 P5): every roster computer other than this one, not
/// revoked, is reached through the local daemon's virtual socket
/// `~/.pu/mesh/machines/<member-id>/daemon.sock`, which speaks today's IPC. Such a machine is
/// never written to `machines.json` (ruling 6) and never offers Start daemon (MACH-003).
/// Windows: `ui/src/model/meshMachines.ts`.
nonisolated enum MeshMachines {
    /// The stable machine ID for a member: the apps key machines by UUID (hidden projects,
    /// checkout snapshots, project keys), so a member always maps to the same one. A version 8
    /// UUID from SHA-256 of the member ID; it can never equal a random (version 4) SSH machine ID.
    static func uuid(memberId: String) -> UUID {
        var bytes = Array(SHA256.hash(data: Data(("purepoint-mesh-member:" + memberId).utf8)).prefix(16))
        bytes[6] = (bytes[6] & 0x0F) | 0x80
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        return UUID(uuid: (
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15]))
    }

    /// Whether `id` is a mesh computer's machine ID (version 8), whether or not its roster has
    /// been read yet.
    static func isMachineId(_ id: UUID) -> Bool {
        id.uuid.6 >> 4 == 8
    }

    /// The machine for a roster computer.
    static func machine(for member: MeshDeviceCatalog.RosterMember) -> Machine {
        Machine(id: uuid(memberId: member.id), name: member.name, sshHost: "", meshMemberId: member.id)
    }

    // MARK: - Which machine IDs are mesh members

    private static let lock = NSLock()
    nonisolated(unsafe) private static var members: [UUID: String] = [:]
    nonisolated(unsafe) private static var names: [String: String] = [:]

    /// Record the roster: computers' endpoints then resolve to their virtual sockets, and a
    /// refusal naming a member shows its name. Members are only ever added: a client made for a
    /// member that left keeps its (dead) socket path rather than turning into an SSH forward
    /// path.
    static func register(_ roster: [MeshDeviceCatalog.RosterMember]) {
        lock.withLock {
            for member in roster {
                if member.kind == "computer" { members[uuid(memberId: member.id)] = member.id }
                names[member.id] = member.name
            }
        }
    }

    /// The member a machine ID stands for, nil for an SSH machine.
    static func memberId(for machineId: UUID) -> String? {
        lock.withLock { members[machineId] }
    }

    /// A roster member's name, nil when it is not known.
    static func name(memberId: String) -> String? {
        lock.withLock { names[memberId] }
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
    /// an event for a member the roster doesn't list (one just added), and an event from a member
    /// on a newer policy than the one last read (a policy apply, which can grant what a refusal
    /// was waiting for).
    static func rosterMayHaveChanged(
        _ frame: MeshDeviceCatalog.StreamMessage, listed: Set<String>, policyVersion: Int? = nil
    ) -> Bool {
        switch frame {
        case .snapshot:
            return true
        case .event(let entry):
            if !listed.contains(entry.memberId) { return true }
            guard let theirs = entry.policyVersion, let ours = policyVersion else { return false }
            return theirs > ours
        case .pending, .deviceSessions, .projectSettings:
            return false
        }
    }

    // MARK: - Merge (R14)

    /// SSH machines to leave out of the sidebar: one whose daemon answered `Health.machine_id`
    /// equal to a listed mesh member is the same computer, and the mesh endpoint is used.
    static func mergedSSHMachines(sshMachineIds: [UUID: String], meshMemberIds: Set<String>) -> Set<UUID> {
        Set(sshMachineIds.compactMap { meshMemberIds.contains($0.value) ? $0.key : nil })
    }

    /// The SSH machines merged into each mesh computer, by member ID: a merged machine has no row
    /// of its own, so its mesh row offers to remove it (its forward stays up otherwise).
    static func mergedSSHMachinesByMember(sshMachineIds: [UUID: String], meshMemberIds: Set<String>) -> [String: UUID] {
        var byMember: [String: UUID] = [:]
        for (machine, member) in sshMachineIds where meshMemberIds.contains(member) {
            // Two entries for one computer: either can go first; keep the choice stable.
            if let other = byMember[member], other.uuidString < machine.uuidString { continue }
            byMember[member] = machine
        }
        return byMember
    }

    /// The machines a phone's "Home on <machine>" grants are kept for: every SSH machine, merged
    /// into a mesh computer or not, so a grant on a merged one can still be turned off. A mesh
    /// computer's home is C42's `machine_home`, not a Point Guard grant.
    static func homeGrantMachines(_ machines: [Machine]) -> [Machine] {
        machines.filter { !$0.isMesh }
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

    /// The computers reached through a virtual socket: kind computer, not this one, not revoked.
    var computers: [MeshDeviceCatalog.RosterMember] {
        guard thisMember != nil else { return [] }
        return members.filter { $0.kind == "computer" && $0.id != thisMember && !revoked.contains($0.id) }
    }

    /// A `mesh_result` line; nil for any other reply.
    static func decode(_ line: Data) -> MeshRoster? {
        guard let reply = try? JSONDecoder().decode(Reply.self, from: line), reply.type == "mesh_result" else {
            return nil
        }
        guard let mesh = reply.mesh else { return MeshRoster.none }
        let policy = reply.policy
        return MeshRoster(
            thisMember: mesh.memberId,
            members: (policy?.members ?? []).map {
                MeshDeviceCatalog.RosterMember(
                    id: $0.id, kind: $0.kind, name: $0.name, admin: $0.admin ?? false, certNotAfter: $0.certNotAfter)
            },
            revoked: Set((policy?.revoked ?? []).compactMap(\.id)),
            policyVersion: mesh.policyVersion,
            unboundSockets: reply.unboundMachineSockets ?? [],
            grants: (policy?.grants ?? []).compactMap(\.grant),
            deviceAccess: reply.devices?.access)
    }

    private struct Reply: Decodable {
        let type: String
        let mesh: Summary?
        let policy: Policy?
        let unboundMachineSockets: [UnboundSocket]?
        let devices: LossyAccess?
        private enum CodingKeys: String, CodingKey {
            case type, mesh, policy, devices
            case unboundMachineSockets = "unbound_machine_sockets"
        }
    }

    private struct Summary: Decodable {
        let memberId: String
        let policyVersion: Int?
        private enum CodingKeys: String, CodingKey {
            case memberId = "member_id"
            case policyVersion = "policy_version"
        }
    }

    private struct Policy: Decodable {
        let members: [Member]?
        let revoked: [Revoked]?
        let grants: [LossyGrant]?
    }

    /// Device access this build can't read is left out, not the whole roster.
    private struct LossyAccess: Decodable {
        let access: MeshDeviceJoin.Access?
        init(from decoder: Decoder) throws { access = try? MeshDeviceJoin.Access(from: decoder) }
    }

    /// A grant this build can't read is left out, not the whole roster.
    private struct LossyGrant: Decodable {
        let grant: MeshGrants.Grant?
        init(from decoder: Decoder) throws { grant = try? MeshGrants.Grant(from: decoder) }
    }

    private struct Member: Decodable {
        let id: String
        let kind: String
        let name: String
        let admin: Bool?
        let certNotAfter: Int64?
        private enum CodingKeys: String, CodingKey {
            case id, kind, name, admin
            case certNotAfter = "cert_not_after"
        }
    }

    private struct Revoked: Decodable { let id: String? }
}

/// One daemon reply read for what the typed `DaemonResponse` drops: a `health_report`'s
/// `machine_id`, an `error`'s C43 `detail`.
nonisolated enum MeshReply: Equatable, Sendable {
    case health(protocolVersion: Int, machineId: String?)
    case error(code: String, message: String, detail: MeshErrors.Detail?)
    case other

    static func decode(_ line: Data) -> MeshReply {
        guard let raw = try? JSONDecoder().decode(Raw.self, from: line) else { return .other }
        switch raw.type {
        case "health_report":
            guard let version = raw.protocolVersion else { return .other }
            return .health(protocolVersion: version, machineId: raw.machineId)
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
        let code: String?
        let message: String?
        let detail: MeshErrors.Detail?
        private enum CodingKeys: String, CodingKey {
            case type, code, message, detail
            case protocolVersion = "protocol_version"
            case machineId = "machine_id"
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            type = try c.decode(String.self, forKey: .type)
            protocolVersion = try? c.decodeIfPresent(Int.self, forKey: .protocolVersion)
            machineId = try? c.decodeIfPresent(String.self, forKey: .machineId)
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
        let retry: Next
    }

    static let strikesBeforeOffline = 3

    /// The fixture's `probe.texts`.
    enum Text {
        static let noAnswer = "<name> did not answer through the mesh."
        static let localDaemonDown = "This computer's PurePoint daemon isn't running, so <name> can't be reached through the mesh."
        static let noEndpoint = "This computer's daemon has no mesh endpoint for <name> yet."
    }

    /// A reply line: a health report from the member is `answered`, one naming another computer is
    /// `PEER_IDENTITY` (the daemon checks it too, C21; this keeps it honest, C41), an error is
    /// `refused` with its code, anything else `noAnswer`.
    static func outcome(reply line: Data, memberId: String) -> Outcome {
        switch MeshReply.decode(line) {
        case .health(let version, let machineId):
            if let machineId, machineId != memberId { return .refused(code: "PEER_IDENTITY", detail: nil) }
            return .answered(protocolVersion: version)
        case .error(let code, _, let detail):
            return .refused(code: code, detail: detail)
        case .other:
            return .noAnswer
        }
    }

    static func verdict(_ outcome: Outcome, computerName name: String, previous: Previous, strikes: Int) -> Verdict {
        func strike(_ text: String) -> Verdict {
            guard strikes + 1 >= strikesBeforeOffline else { return Verdict(kind: .strike, retry: .strike) }
            return Verdict(kind: .offline, message: text.replacingOccurrences(of: "<name>", with: name), retry: .reconnect)
        }
        switch outcome {
        case .answered:
            return Verdict(kind: .connected, retry: .probe)
        case .refused(let code, let detail):
            guard let shown = MeshErrors.present(code: code, computerName: name, detail: detail) else {
                return strike(Text.noAnswer)
            }
            // An online row keeps a connected computer as it is; one never connected shows the words
            // rather than Connecting… for good.
            if shown.offline || previous != .connected {
                return Verdict(kind: .offline, title: shown.title, message: shown.message, retry: Next(shown.retry))
            }
            return Verdict(kind: .keep, retry: Next(shown.retry))
        case .local(let running):
            return strike(running ? Text.noEndpoint : Text.localDaemonDown)
        case .noAnswer:
            return strike(Text.noAnswer)
        }
    }
}

extension MeshErrors {
    /// A daemon error as one line, for the typed reply's message: the C43 `line`, naming the
    /// computer by the roster name of the relay-set `detail.member_id` (ruling 12), else the daemon's
    /// own message (an older daemon, another code, a Devices-only code). The detail itself stays on
    /// the reply for structured use (Grant…, greying).
    nonisolated static func describe(code: String, message: String, detail: Detail?) -> String {
        let name = detail?.memberId.flatMap { MeshMachines.name(memberId: $0) }
        guard let line = line(code: code, computerName: name, detail: detail) else { return message }
        if let detail { MeshRefusals.record(MeshRefusals.Refusal(line: line, code: code, detail: detail)) }
        return line
    }
}

/// The refusals lately decoded, by the line each reads as, so a toast showing one can offer
/// Grant… (ruling 17): the reply's message travels as text to wherever the app shows it.
nonisolated enum MeshRefusals {
    struct Refusal: Equatable, Sendable {
        let line: String
        let code: String
        let detail: MeshErrors.Detail
    }

    static let capacity = 16
    private static let lock = NSLock()
    nonisolated(unsafe) private static var recent: [Refusal] = []

    static func record(_ refusal: Refusal) {
        lock.withLock {
            recent.removeAll { $0.line == refusal.line }
            recent.append(refusal)
            if recent.count > capacity { recent.removeFirst(recent.count - capacity) }
        }
    }

    /// The latest refusal whose line `message` shows, alone or inside a longer message.
    static func find(in message: String) -> Refusal? {
        lock.withLock { recent.last { message.contains($0.line) } }
    }

    static func resetForTesting() {
        lock.withLock { recent = [] }
    }
}
