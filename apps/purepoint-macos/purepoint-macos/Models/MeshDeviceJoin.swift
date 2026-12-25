import Foundation

/// Adding a phone or tablet to the mesh from Devices (C46): the invite a computer shows, the joins
/// waiting for an admin, and the words, all from the shared table
/// `docs/reference/fixtures/mesh-device-join/join.json` (Windows: `meshDeviceJoin.ts`).
nonisolated enum MeshDeviceJoin {
    /// `mesh_invite_result`: the QR's compact JSON and when it stops working.
    struct Invite: Equatable, Sendable {
        let payload: String
        /// Unix seconds.
        let expiresAt: Int64

        static func decode(_ line: Data) -> Invite? {
            guard let reply = try? JSONDecoder().decode(InviteReply.self, from: line),
                reply.type == "mesh_invite_result"
            else { return nil }
            return Invite(payload: reply.payload, expiresAt: reply.expires_at)
        }

        private struct InviteReply: Decodable {
            let type: String
            let payload: String
            let expires_at: Int64
        }
    }

    /// A join waiting for an admin (`PendingMember`).
    struct Pending: Equatable, Sendable, Decodable, Identifiable {
        let memberId: String
        /// What the device shows (`pu_core::mesh::join::fingerprint`); nil from an older daemon.
        var fingerprint: String? = nil
        let name: String
        /// When the invite was used, Unix seconds.
        let at: Int64
        let expiresAt: Int64
        /// The computer holding the request.
        let via: String
        /// Set when the mesh lists it already: a machine that left comes back as what it was (V8).
        var returning: Returning? = nil
        /// Too old for a mesh with added admins, and to become one.
        var needsUpdate: Bool? = nil

        enum Returning: String, Sendable, Decodable { case member, admin }

        var id: String { memberId }

        private enum CodingKeys: String, CodingKey {
            case name, at, via, fingerprint, returning
            case needsUpdate = "needs_update"
            case memberId = "member_id"
            case expiresAt = "expires_at"
        }
    }

    /// The pending joins after one SubscribeMesh frame (ruling 31: the stream is their only
    /// source). A snapshot or a pending frame replaces the list; any other frame keeps it.
    static func pending(after frame: MeshDeviceCatalog.StreamMessage, current: [Pending]) -> [Pending] {
        switch frame {
        case .snapshot(_, let pending, _, _, _): pending
        case .pending(let pending): pending
        case .event, .deviceSessions, .projectSettings, .joining, .admins: current
        }
    }

    /// This machine's own join, until it is in the mesh (`MeshJoining`, V8).
    struct Joining: Equatable, Sendable, Decodable {
        enum State: String, Sendable, Decodable { case waiting, refused, expired }

        let memberId: String
        /// What the admin compares before approving.
        let fingerprint: String
        /// The machine that made the code.
        let via: String
        let state: State
        /// Why it ended: the refusal's code, and the words to show as they are.
        var reason: String? = nil
        var message: String? = nil
        /// Unix seconds.
        let expiresAt: Int64

        private enum CodingKeys: String, CodingKey {
            case fingerprint, via, state, reason, message
            case memberId = "member_id"
            case expiresAt = "expires_at"
        }
    }

    /// This machine's own join after one SubscribeMesh frame: a snapshot or a joining frame
    /// replaces it; any other frame keeps it.
    static func joining(after frame: MeshDeviceCatalog.StreamMessage, current: Joining?) -> Joining? {
        switch frame {
        case .snapshot(_, _, _, _, let joining): joining
        case .joining(let joining): joining
        case .event, .pending, .deviceSessions, .projectSettings, .admins: current
        }
    }

    /// A phone or tablet's session open on this computer (C45, ruling 33).
    struct Session: Equatable, Sendable, Decodable, Identifiable {
        let session: String
        let memberId: String
        /// When it opened, Unix seconds.
        let since: Int64
        /// The device's own `address:port`, also through the hub.
        let address: String
        let viaHub: Bool

        var id: String { session }

        private enum CodingKeys: String, CodingKey {
            case session, since, address
            case memberId = "member_id"
            case viaHub = "via_hub"
        }

        init(session: String, memberId: String, since: Int64, address: String, viaHub: Bool) {
            self.session = session
            self.memberId = memberId
            self.since = since
            self.address = address
            self.viaHub = viaHub
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            session = try c.decode(String.self, forKey: .session)
            memberId = try c.decode(String.self, forKey: .memberId)
            since = try c.decode(Int64.self, forKey: .since)
            address = try c.decode(String.self, forKey: .address)
            // Through the hub when true (ruling 33 addendum: always a bool).
            viaHub = try c.decode(Bool.self, forKey: .viaHub)
        }
    }

    /// This computer's device sessions after one SubscribeMesh frame (ruling 33: the stream is
    /// their only source). A snapshot or a device-sessions frame replaces the list; any other
    /// frame keeps it.
    static func sessions(after frame: MeshDeviceCatalog.StreamMessage, current: [Session]) -> [Session] {
        switch frame {
        case .snapshot(_, _, let sessions, _, _): sessions
        case .deviceSessions(let sessions): sessions
        case .event, .pending, .projectSettings, .joining, .admins: current
        }
    }

    /// One session's line under its phone's row.
    struct SessionLine: Equatable, Sendable, Identifiable {
        let session: String
        let since: Int64
        /// The words with `<time>` still in them (local `HH:MM`, filled where shown).
        let text: String
        var id: String { session }
    }

    /// `member`'s sessions on this computer, oldest first.
    static func sessionLines(_ sessions: [Session], member: String) -> [SessionLine] {
        sessions.filter { $0.memberId == member }
            .sorted { ($0.since, $0.session) < ($1.since, $1.session) }
            .map {
                SessionLine(
                    session: $0.session, since: $0.since,
                    text: $0.viaHub
                        ? Text.sessionViaHub : Text.fill(Text.sessionDirect, address: $0.address))
            }
    }

    /// What the phone shows while it waits, for the admin to compare (rulings 28 and 31): the ID's
    /// first 8 characters, `d-` included, ungrouped. A row shows the daemon's own when it sends one.
    static func fingerprint(_ memberId: String) -> String {
        String(memberId.prefix(8))
    }

    /// Whether this computer takes phones and tablets (`MeshStatus.devices`, C45, ruling 26).
    struct Access: Equatable, Sendable, Decodable {
        /// Whether the edge offers `pu-device/3`.
        let offered: Bool
        /// Why it doesn't, when it doesn't.
        var reason: String? = nil
        /// The device sessions open on this computer.
        var sessions: Int = 0

        private enum CodingKeys: String, CodingKey { case offered, reason, sessions }

        init(offered: Bool, reason: String? = nil, sessions: Int = 0) {
            self.offered = offered
            self.reason = reason
            self.sessions = sessions
        }

        init(from decoder: Decoder) throws {
            let c = try decoder.container(keyedBy: CodingKeys.self)
            offered = try c.decode(Bool.self, forKey: .offered)
            reason = try c.decodeIfPresent(String.self, forKey: .reason)
            sessions = try c.decodeIfPresent(Int.self, forKey: .sessions) ?? 0
        }
    }

    /// Devices' line when phones and tablets can't connect here (ruling 26); nil when they can, or
    /// when an older daemon doesn't say.
    static func accessWarning(_ access: Access?) -> String? {
        guard let access, !access.offered else { return nil }
        let reason = access.reason.flatMap { $0.isEmpty ? nil : $0 } ?? Text.accessDefault
        return Text.fill(Text.accessNotOffered, reason: reason)
    }

    /// A pending join as Devices lists it.
    struct Row: Equatable, Sendable, Identifiable {
        let memberId: String
        let name: String
        let fingerprint: String
        /// The computer holding it, by roster name (else its ID); nil when it is this one.
        let via: String?
        let at: Int64
        /// A machine that left as an admin: approving makes it one again (V8).
        let returningAdmin: Bool
        /// Too old for a mesh with added admins, and to become one.
        var needsUpdate = false

        var id: String { memberId }
        var isMachine: Bool { MeshDeviceJoin.isMachine(memberId) }
    }

    /// Whether a waiting join is a machine's: a full member, with no preset to choose (V5.1).
    static func isMachine(_ memberId: String) -> Bool { memberId.hasPrefix("m-") }

    /// The join a new code brought: the first of its kind that wasn't waiting already.
    static func arrived(_ rows: [Row], machine: Bool, earlier: Set<String>) -> Row? {
        rows.first { $0.isMachine == machine && !earlier.contains($0.memberId) }
    }

    static func rows(_ pending: [Pending], thisMember: String?, names: [String: String]) -> [Row] {
        pending.map {
            Row(memberId: $0.memberId, name: $0.name, fingerprint: $0.fingerprint ?? fingerprint($0.memberId),
                via: $0.via == thisMember ? nil : names[$0.via] ?? $0.via, at: $0.at,
                returningAdmin: $0.returning == .admin, needsUpdate: $0.needsUpdate == true)
        }
    }

    /// Local `HH:mm` for a Unix-seconds time, the `<time>` in the words.
    static func time(_ seconds: Int64, timeZone: TimeZone = .current) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = timeZone
        formatter.dateFormat = "HH:mm"
        return formatter.string(from: Date(timeIntervalSince1970: TimeInterval(seconds)))
    }

    enum Text {
        static let addDevice = "Add a phone or tablet\u{2026}"
        static let inviteTitle = "Add a phone or tablet"
        static let inviteHelp =
            "On the phone or tablet, open PurePoint and scan this code. It works once, within 5 minutes. An admin then approves it in Machines & devices."
        static let inviteExpires = "Expires at <time>"
        static let inviteExpired = "This code has expired. Choose New code."
        static let inviteNew = "New code"
        static let inviteDone = "Done"
        static let pendingHeader = "Waiting to join"
        static let usedAt = "Invite used at <time>"
        static let via = "via <computer>"
        static let pendingNotAdmin = "An admin approves it in Settings \u{203A} Machines & devices on their machine."
        static let approve = "Approve\u{2026}"
        static let approveTitle = "Add <name> to the mesh?"
        static let approveCompare =
            "Check that the phone shows <fingerprint> before you approve. Invite used at <time>."
        static let approveCompareMachine =
            "Check that the new machine shows <fingerprint> before you approve. Invite used at <time>."
        static let approveMachineAccess = "It can use every machine in the mesh, and they can use it."
        static let approveReturningAdmin = "It was an admin in this mesh. Approving makes it one again."
        static let approveConfirm = "Approve"
        static let refuse = "Refuse\u{2026}"
        static let refuseTitle = "Refuse <name>?"
        static let refuseMessage = "<name> won't join the mesh, and the phone is told its request was refused."
        static let refuseMessageMachine = "<name> won't join the mesh. To ask again, it needs a new code."
        static let refuseConfirm = "Refuse"
        static let accessNotOffered = "Phones and tablets can't connect to this machine: <reason>"
        static let accessDefault = "the mesh port isn't open"
        static let sessionDirect = "Connected here since <time> from <address>"
        static let sessionViaHub = "Connected here since <time> through the hub"

        /// `text` with its placeholders filled.
        static func fill(
            _ text: String, name: String? = nil, fingerprint: String? = nil, time: String? = nil,
            computer: String? = nil, reason: String? = nil, address: String? = nil
        ) -> String {
            var result = text
            if let name { result = result.replacingOccurrences(of: "<name>", with: name) }
            if let fingerprint { result = result.replacingOccurrences(of: "<fingerprint>", with: fingerprint) }
            if let time { result = result.replacingOccurrences(of: "<time>", with: time) }
            if let computer { result = result.replacingOccurrences(of: "<computer>", with: computer) }
            if let reason { result = result.replacingOccurrences(of: "<reason>", with: reason) }
            if let address { result = result.replacingOccurrences(of: "<address>", with: address) }
            return result
        }
    }
}

// Here, not in DaemonProtocol.swift: the iPhone app compiles that file without this one.
nonisolated extension DaemonRequest {
    /// Approve… : a phone or tablet with `preset` on `to`; a machine is a full member, so neither
    /// is sent for it (V5.1), but it may be made an admin at once (`anyway`: past machines that can't
    /// be reached).
    static func meshApproval(
        member: String, preset: MeshGrants.Preset, to: String, admin: Bool = false, anyway: Bool = false
    ) -> DaemonRequest {
        MeshDeviceJoin.isMachine(member)
            ? .meshApprove(member: member, admin: admin, anyway: admin && anyway)
            : .meshApprove(member: member, preset: preset, to: to)
    }
}
