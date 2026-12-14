import Foundation

/// The deviceCatalog's mesh rows for Settings › Devices (C44, plan §9 P5 block, Rev 2.8): from
/// the roster, the SubscribeMesh stream, SSH machines and legacy LANP phones. Pure: no daemon
/// yet. Shared fixture: docs/reference/fixtures/mesh-devices/devices.json. Windows:
/// `ui/src/model/meshDeviceCatalog.ts`.
nonisolated enum MeshDeviceCatalog {
    /// C31's states plus `linking` (C44).
    enum State: String, Sendable {
        case ok, unreachable, timeout, revoked, identity, version, expired, linking
        case notGranted = "not_granted"
        /// This computer.
        case current = "self"

        /// Not granted stays online (C43).
        var isOffline: Bool {
            switch self {
            case .unreachable, .timeout, .revoked, .identity, .version, .expired: true
            case .ok, .linking, .notGranted, .current: false
            }
        }
    }

    enum Route: String, Sendable { case direct, hub }

    struct RosterMember: Equatable, Sendable {
        let id: String
        /// `computer` or `device`.
        let kind: String
        let name: String
        let admin: Bool
    }

    struct EntryError: Decodable, Equatable, Sendable {
        let code: String
        let message: String
    }

    /// One SubscribeMesh entry, as C44 lists it.
    struct Entry: Decodable, Equatable, Sendable {
        let memberId: String
        let state: String
        var route: String?
        var rttMs: Int?
        let since: Int64
        var policyVersion: Int?
        var error: EntryError?

        private enum CodingKeys: String, CodingKey {
            case state, route, since, error
            case memberId = "member_id"
            case rttMs = "rtt_ms"
            case policyVersion = "policy_version"
        }
    }

    enum StreamMessage: Decodable, Equatable, Sendable {
        case snapshot([Entry])
        case event(Entry)

        private enum CodingKeys: String, CodingKey { case type, members }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            switch try c.decode(String.self, forKey: .type) {
            case "snapshot": self = .snapshot(try c.decode([Entry].self, forKey: .members))
            case "event": self = .event(try Entry(from: decoder))
            case let other:
                throw DecodingError.dataCorruptedError(forKey: .type, in: c, debugDescription: "unknown \(other)")
            }
        }
    }

    struct SSHMachine: Equatable, Sendable {
        let id: String
        let name: String
        let host: String
        /// The `Health.machine_id` its daemon answered; nil when not known.
        let machineId: String?
    }

    struct LanpPhone: Equatable, Sendable {
        let id: String
        let name: String
    }

    struct ComputerRow: Equatable, Sendable {
        /// `this`, `mesh` or `ssh`.
        enum Source: String, Sendable { case this, mesh, ssh }

        let id: String
        let memberId: String?
        let name: String
        let source: Source
        let admin: Bool
        /// Nil before the first probe, or for an SSH-only machine.
        let state: State?
        let route: Route?
        let rttMs: Int?
        let since: Int64?
        let policyVersion: Int?
        let error: EntryError?
        var offline: Bool { state?.isOffline ?? false }
        /// The SSH host of a machines.json entry that is this computer.
        let sshHost: String?
    }

    struct DeviceRow: Equatable, Sendable {
        enum Source: String, Sendable { case mesh, lanp }

        let id: String
        let memberId: String?
        let name: String
        let source: Source
        let admin: Bool
        let note: String?
    }

    struct Catalog: Equatable, Sendable {
        var computers: [ComputerRow] = []
        var devices: [DeviceRow] = []
    }

    /// The entries after one SubscribeMesh message: a snapshot replaces all, an event its member's.
    static func apply(_ message: StreamMessage, to entries: [String: Entry]) -> [String: Entry] {
        switch message {
        case .snapshot(let members):
            return Dictionary(members.map { ($0.memberId, $0) }, uniquingKeysWith: { _, last in last })
        case .event(let entry):
            var next = entries
            next[entry.memberId] = entry
            return next
        }
    }

    private static func byName(_ a: RosterMember, _ b: RosterMember) -> Bool {
        let left = a.name.lowercased(), right = b.name.lowercased()
        return left != right ? left < right : a.id < b.id
    }

    /// Settings › Devices' mesh rows (C44). `thisMember` is nil outside a mesh; `thisName` names
    /// this computer when the roster doesn't hold it.
    static func build(
        thisMember: String?, thisName: String, roster: [RosterMember], ssh: [SSHMachine],
        lanpPhones: [LanpPhone], entries: [String: Entry]
    ) -> Catalog {
        let me = thisMember.flatMap { id in roster.first { $0.id == id } }
        let name = me?.name ?? thisName
        var catalog = Catalog()
        catalog.computers.append(ComputerRow(
            id: thisMember ?? "this-computer", memberId: me?.id, name: name, source: .this, admin: me?.admin ?? false,
            state: .current, route: nil, rttMs: nil, since: nil, policyVersion: nil, error: nil, sshHost: nil))
        var merged: Set<String> = []
        for member in roster.filter({ $0.kind == "computer" && $0.id != thisMember }).sorted(by: byName) {
            let entry = entries[member.id]
            // A state this build doesn't know reads as not probed yet.
            let state = entry.flatMap { State(rawValue: $0.state) }.flatMap { $0 == .current ? nil : $0 }
            let known = state == nil ? nil : entry
            let machine = ssh.first { $0.machineId == member.id && !merged.contains($0.id) }
            if let machine { merged.insert(machine.id) }
            catalog.computers.append(ComputerRow(
                id: member.id, memberId: member.id, name: member.name, source: .mesh, admin: member.admin,
                state: state, route: known?.route.flatMap(Route.init(rawValue:)), rttMs: known?.rttMs,
                since: known?.since, policyVersion: known?.policyVersion, error: known?.error, sshHost: machine?.host))
        }
        for machine in ssh where !merged.contains(machine.id) {
            catalog.computers.append(ComputerRow(
                id: machine.id, memberId: nil, name: machine.name, source: .ssh, admin: false, state: nil, route: nil,
                rttMs: nil, since: nil, policyVersion: nil, error: nil, sshHost: machine.host))
        }
        catalog.devices = roster.filter { $0.kind == "device" }.sorted(by: byName).map {
            DeviceRow(id: $0.id, memberId: $0.id, name: $0.name, source: .mesh, admin: $0.admin, note: nil)
        } + lanpPhones.map {
            DeviceRow(id: $0.id, memberId: nil, name: $0.name, source: .lanp, admin: false, note: "Paired to \(name) only")
        }
        return catalog
    }
}
