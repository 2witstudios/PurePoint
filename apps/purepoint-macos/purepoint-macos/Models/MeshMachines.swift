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
    /// daemon sends a fresh one when a member leaves the roster or this computer leaves the mesh)
    /// and an event for a member the roster doesn't list (one just added).
    static func rosterMayHaveChanged(_ frame: MeshDeviceCatalog.StreamMessage, listed: Set<String>) -> Bool {
        switch frame {
        case .snapshot: true
        case .event(let entry): !listed.contains(entry.memberId)
        }
    }

    // MARK: - Merge (R14)

    /// SSH machines to leave out of the sidebar: one whose daemon answered `Health.machine_id`
    /// equal to a listed mesh member is the same computer, and the mesh endpoint is used.
    static func mergedSSHMachines(sshMachineIds: [UUID: String], meshMemberIds: Set<String>) -> Set<UUID> {
        Set(sshMachineIds.compactMap { meshMemberIds.contains($0.value) ? $0.key : nil })
    }
}

/// This computer's mesh as `mesh_status` reports it: who it is and the signed roster.
nonisolated struct MeshRoster: Equatable, Sendable {
    /// This computer's member ID; nil outside a mesh.
    var thisMember: String?
    var members: [MeshDeviceCatalog.RosterMember]
    /// Revoked member IDs.
    var revoked: Set<String>

    static let none = MeshRoster(thisMember: nil, members: [], revoked: [])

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
            revoked: Set((policy?.revoked ?? []).compactMap(\.id)))
    }

    private struct Reply: Decodable {
        let type: String
        let mesh: Summary?
        let policy: Policy?
    }

    private struct Summary: Decodable {
        let memberId: String
        private enum CodingKeys: String, CodingKey { case memberId = "member_id" }
    }

    private struct Policy: Decodable {
        let members: [Member]?
        let revoked: [Revoked]?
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

/// One `health` probe on a mesh computer's virtual socket (C41): the state source for its row.
nonisolated enum MeshProbe: Equatable, Sendable {
    /// The target answered with this protocol version.
    case answered(protocolVersion: Int)
    /// Refused or failed with a code in the C43 table: offline or not as its row says.
    case refused(MeshErrors.Presentation)
    /// No answer (no socket yet, a closed connection, an unlisted error, the deadline).
    case failed

    /// `line` is the reply, nil when none came. `memberId` is the computer the socket is for and
    /// `name` its roster name.
    static func classify(_ line: Data?, memberId: String, name: String) -> MeshProbe {
        guard let line else { return .failed }
        switch MeshReply.decode(line) {
        case .health(let version, let machineId):
            // The daemon already checks this (C21); a client check keeps it honest (C41).
            if let machineId, machineId != memberId {
                return MeshErrors.present(code: "PEER_IDENTITY", computerName: name, detail: nil).map(MeshProbe.refused)
                    ?? .failed
            }
            return .answered(protocolVersion: version)
        case .error(let code, _, let detail):
            return MeshErrors.present(code: code, computerName: name, detail: detail).map(MeshProbe.refused) ?? .failed
        case .other:
            return .failed
        }
    }
}

extension MeshErrors {
    /// A daemon error as one line: the C43 table's title and message for a mesh code, naming the
    /// computer from the roster, else the daemon's own message (an older daemon, another code).
    nonisolated static func describe(code: String, message: String, detail: Detail?) -> String {
        let name = detail?.memberId.flatMap { MeshMachines.name(memberId: $0) }
        guard let shown = present(code: code, computerName: name, detail: detail) else { return message }
        return shown.title + ". " + shown.message
    }
}
