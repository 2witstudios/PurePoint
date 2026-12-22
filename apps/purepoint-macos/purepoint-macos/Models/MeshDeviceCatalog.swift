import Foundation

/// The deviceCatalog's mesh rows for Settings › Devices (C44, plan §9 P5 block, Rev 2.8.1, ruling 8): from
/// the roster, the SubscribeMesh stream, SSH machines and legacy LANP phones. Pure: no daemon
/// yet. Shared fixture: docs/reference/fixtures/mesh-devices/devices.json. Windows:
/// `ui/src/model/meshDeviceCatalog.ts`.
nonisolated enum MeshDeviceCatalog {
    /// C31's states. `linking` is only this computer's hub link, never a peer's (ruling 8). `error` is any
    /// other refusal, with its code alongside (`pu_core::mesh::reach`).
    enum State: String, Sendable {
        case ok, unreachable, timeout, revoked, identity, version, expired, error
        case notGranted = "not_granted"
        /// It has no policy that lists this machine yet, as just after a join (V9).
        case notListed = "not_listed"
        /// This computer.
        case current = "self"

        /// Not granted (C43) and not listed (V9) stay online. `error` is shown as an error with its code's table row and
        /// message, never as offline (#561 gate ruling).
        var isOffline: Bool {
            switch self {
            case .unreachable, .timeout, .revoked, .identity, .version, .expired: true
            case .ok, .notGranted, .notListed, .current, .error: false
            }
        }
    }

    enum Route: String, Sendable { case direct, hub }

    /// A route candidate the last dial tried and skipped.
    struct TriedRoute: Equatable, Sendable {
        let candidate: String
        /// Why, as the daemon said it: `identity`, `rule`, `timeout`, `version`, `unreachable`, or
        /// a reason a newer daemon adds, which is kept and shown generically rather than dropped.
        let skipped: String
        /// Which route the candidate was on; nil from an older daemon or an unknown value.
        var route: Route? = nil
    }

    struct RosterMember: Equatable, Sendable {
        let id: String
        /// `computer` or `device`.
        let kind: String
        let name: String
        let admin: Bool
        /// Certificate expiry, Unix seconds; nil from an older daemon.
        var certNotAfter: Int64? = nil
    }

    struct EntryError: Decodable, Equatable, Sendable {
        let code: String
        let message: String
    }

    struct EntryTried: Decodable, Equatable, Sendable {
        let candidate: String
        let skipped: String
        var route: String? = nil
    }

    /// One SubscribeMesh entry (C44, ruling 8).
    struct Entry: Decodable, Equatable, Sendable {
        let memberId: String
        let state: String
        var route: String?
        /// The direct route's `ip:port`.
        var address: String?
        var rttMs: Int?
        let since: Int64
        var lastSeen: Int64?
        var daemonVersion: String?
        var policyVersion: Int?
        var tried: [EntryTried]?
        var error: EntryError?

        private enum CodingKeys: String, CodingKey {
            case state, route, address, since, tried, error
            case memberId = "member_id"
            case rttMs = "rtt_ms"
            case lastSeen = "last_seen"
            case daemonVersion = "daemon_version"
            case policyVersion = "policy_version"
        }
    }

    enum StreamMessage: Decodable, Equatable, Sendable {
        /// Every other roster computer, with the joins waiting for an admin (C46, ruling 31), this
        /// computer's open device sessions (C45, ruling 33) and the hub-side project settings
        /// (MESH-PROJ.6): a snapshot always carries all four. `joining` is this machine's own join
        /// (V8), when there is one.
        case snapshot(
            [Entry], pending: [MeshDeviceJoin.Pending], sessions: [MeshDeviceJoin.Session],
            projectSettings: ProjectSettings, joining: MeshDeviceJoin.Joining? = nil)
        case event(Entry)
        /// Every change to the pending joins sends the whole list (C46, ruling 31).
        case pending([MeshDeviceJoin.Pending])
        /// Every device session opening or closing here sends the whole list (C45, ruling 33).
        case deviceSessions([MeshDeviceJoin.Session])
        /// Every change to the hub-side project settings sends the whole document (MESH-PROJ.6).
        case projectSettings(ProjectSettings)
        /// Every change to this machine's own join; nil when it joined or was cancelled (V8).
        case joining(MeshDeviceJoin.Joining?)

        private enum CodingKeys: String, CodingKey {
            case type, members, pending, sessions, settings, joining
            case deviceSessions = "device_sessions"
            case projectSettings = "project_settings"
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            switch try c.decode(String.self, forKey: .type) {
            case "snapshot":
                self = .snapshot(
                    try c.decode([Entry].self, forKey: .members),
                    pending: try c.decode([MeshDeviceJoin.Pending].self, forKey: .pending),
                    sessions: try c.decode([MeshDeviceJoin.Session].self, forKey: .deviceSessions),
                    projectSettings: try c.decode(ProjectSettings.self, forKey: .projectSettings),
                    joining: try c.decodeIfPresent(MeshDeviceJoin.Joining.self, forKey: .joining))
            case "event": self = .event(try Entry(from: decoder))
            case "pending": self = .pending(try c.decode([MeshDeviceJoin.Pending].self, forKey: .pending))
            case "device_sessions":
                self = .deviceSessions(try c.decode([MeshDeviceJoin.Session].self, forKey: .sessions))
            case "project_settings":
                self = .projectSettings(try c.decode(ProjectSettings.self, forKey: .settings))
            case "joining":
                self = .joining(try c.decodeIfPresent(MeshDeviceJoin.Joining.self, forKey: .joining))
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

    struct ComputerRow: Equatable, Sendable {
        /// `this`, `mesh` or `ssh`.
        enum Source: String, Sendable { case this, mesh, ssh }

        let id: String
        let memberId: String?
        let name: String
        let source: Source
        let admin: Bool
        let certNotAfter: Int64?
        /// Nil before the first probe, or for an SSH-only machine.
        let state: State?
        /// A mesh computer not probed yet: the row shows "Checking…".
        var checking: Bool { source == .mesh && state == nil }
        var route: Route? = nil
        /// The direct route's `ip:port`; nil on the hub route.
        var address: String? = nil
        var rttMs: Int? = nil
        var since: Int64? = nil
        var lastSeen: Int64? = nil
        var daemonVersion: String? = nil
        var policyVersion: Int? = nil
        /// The candidates skipped, each with its reason.
        var tried: [TriedRoute] = []
        var error: EntryError? = nil
        var offline: Bool { state?.isOffline ?? false }
        /// The SSH host of a machines.json entry that is this computer.
        let sshHost: String?
    }

    /// A roster device (phones and tablets are mesh devices only, C47).
    struct DeviceRow: Equatable, Sendable {
        let id: String
        let memberId: String?
        let name: String
        let admin: Bool
        let certNotAfter: Int64?
    }

    struct Catalog: Equatable, Sendable {
        var computers: [ComputerRow] = []
        var devices: [DeviceRow] = []
    }

    /// The entries after one SubscribeMesh message: a snapshot replaces all, an event its member's,
    /// and a pending or device-sessions frame none.
    static func apply(_ message: StreamMessage, to entries: [String: Entry]) -> [String: Entry] {
        switch message {
        case .snapshot(let members, _, _, _, _):
            return Dictionary(members.map { ($0.memberId, $0) }, uniquingKeysWith: { _, last in last })
        case .event(let entry):
            var next = entries
            next[entry.memberId] = entry
            return next
        case .pending, .deviceSessions, .projectSettings, .joining:
            return entries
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
        entries: [String: Entry]
    ) -> Catalog {
        let me = thisMember.flatMap { id in roster.first { $0.id == id } }
        let name = me?.name ?? thisName
        var catalog = Catalog()
        catalog.computers.append(ComputerRow(
            id: thisMember ?? "this-computer", memberId: me?.id, name: name, source: .this, admin: me?.admin ?? false,
            certNotAfter: me?.certNotAfter, state: .current, sshHost: nil))
        var merged: Set<String> = []
        for member in roster.filter({ $0.kind == "computer" && $0.id != thisMember }).sorted(by: byName) {
            let entry = entries[member.id]
            // A state this build doesn't know reads as not probed yet.
            let state = entry.flatMap { State(rawValue: $0.state) }.flatMap { $0 == .current ? nil : $0 }
            let known = state == nil ? nil : entry
            let route = known?.route.flatMap(Route.init(rawValue:))
            let machine = ssh.first { $0.machineId == member.id && !merged.contains($0.id) }
            if let machine { merged.insert(machine.id) }
            catalog.computers.append(ComputerRow(
                id: member.id, memberId: member.id, name: member.name, source: .mesh, admin: member.admin,
                certNotAfter: member.certNotAfter, state: state, route: route,
                address: route == .direct ? known?.address : nil, rttMs: known?.rttMs, since: known?.since,
                lastSeen: known?.lastSeen, daemonVersion: known?.daemonVersion, policyVersion: known?.policyVersion,
                tried: (known?.tried ?? []).map { tried in
                    TriedRoute(candidate: tried.candidate, skipped: tried.skipped, route: tried.route.flatMap(Route.init))
                },
                error: known?.error, sshHost: machine?.host))
        }
        for machine in ssh where !merged.contains(machine.id) {
            catalog.computers.append(ComputerRow(
                id: machine.id, memberId: nil, name: machine.name, source: .ssh, admin: false, certNotAfter: nil,
                state: nil, sshHost: machine.host))
        }
        catalog.devices = roster.filter { $0.kind == "device" }.sorted(by: byName).map {
            DeviceRow(id: $0.id, memberId: $0.id, name: $0.name, admin: $0.admin, certNotAfter: $0.certNotAfter)
        }
        return catalog
    }
}

nonisolated extension ProjectSettings {
    /// The document one SubscribeMesh frame carries (the stream is its only source): a snapshot
    /// or a project-settings frame replaces it; nil for any other frame, which changes nothing.
    static func carried(by frame: MeshDeviceCatalog.StreamMessage) -> ProjectSettings? {
        switch frame {
        case .snapshot(_, _, _, let settings, _): settings
        case .projectSettings(let settings): settings
        case .event, .pending, .deviceSessions, .joining: nil
        }
    }
}
