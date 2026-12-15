import Foundation

/// The hub-side project settings (MESH-PROJ.6): one document per mesh, kept by the hub and cached
/// by every computer, which serves it over `SubscribeMesh` (the snapshot's `project_settings`,
/// then a `project_settings` frame with the whole document on each change). Outside a mesh, or
/// with no hub, this computer's daemon keeps its own. The client keeps none of it: a change goes
/// to the local daemon (`ProjectSettingsUpdate`), which forwards it to the hub.
nonisolated struct ProjectSettings: Decodable, Equatable, Sendable {
    var version: UInt64 = 0
    /// Project IDs in the sidebar's order; a project not listed follows, by name.
    var order: [String] = []
    /// Each project's last location chosen for a new worktree, as stored (`storedLocation`).
    var lastLocations: [String: String] = [:]

    private enum CodingKeys: String, CodingKey { case version, order, projects }
    private struct Entry: Decodable {
        let lastLocation: String?
        private enum CodingKeys: String, CodingKey { case lastLocation = "last_location" }
    }

    init(version: UInt64 = 0, order: [String] = [], lastLocations: [String: String] = [:]) {
        self.version = version
        self.order = order
        self.lastLocations = lastLocations
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        version = try c.decode(UInt64.self, forKey: .version)
        order = try c.decodeIfPresent([String].self, forKey: .order) ?? []
        let projects = try c.decodeIfPresent([String: Entry].self, forKey: .projects) ?? [:]
        lastLocations = projects.compactMapValues(\.lastLocation)
    }

    /// The document after one SubscribeMesh frame (the stream is its only source): a snapshot or
    /// a project-settings frame replaces it; any other frame keeps it.
    static func after(_ frame: MeshDeviceCatalog.StreamMessage, current: ProjectSettings) -> ProjectSettings {
        switch frame {
        case .snapshot(_, _, _, let settings): settings ?? current
        case .projectSettings(let settings): settings
        case .event, .pending, .deviceSessions: current
        }
    }

    /// One change the client asks its daemon for.
    enum Change: Equatable, Sendable, Encodable {
        /// The project's last location, or nil to forget it.
        case lastLocation(projectId: String, location: String?)
        /// The whole project order.
        case order([String])

        private enum CodingKeys: String, CodingKey {
            case kind, order, location
            case projectId = "project_id"
        }

        func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            switch self {
            case .lastLocation(let projectId, let location):
                try c.encode("last_location", forKey: .kind)
                try c.encode(projectId, forKey: .projectId)
                try c.encodeIfPresent(location, forKey: .location)
            case .order(let order):
                try c.encode("order", forKey: .kind)
                try c.encode(order, forKey: .order)
            }
        }

        /// The document with this change made, as the daemon will answer it (shown until it does).
        func applied(to settings: ProjectSettings) -> ProjectSettings {
            var next = settings
            switch self {
            case .lastLocation(let projectId, let location): next.lastLocations[projectId] = location
            case .order(let order): next.order = order
            }
            return next
        }
    }

    /// Local's stored value outside a mesh, where the document is this computer's alone.
    static let localValue = "local"

    /// The value a location is stored as, so every client of the mesh reads it the same way: this
    /// computer is its member ID (`local` outside a mesh), a mesh computer its member ID, and an
    /// SSH computer the machine ID only this client knows.
    static func storedLocation(
        _ location: CheckoutLocation, thisMember: String?, memberId: (UUID) -> String?
    ) -> String {
        guard let machineId = location.machineId else { return thisMember ?? localValue }
        return memberId(machineId) ?? machineId.uuidString
    }

    /// The picker's location ID (`WorktreeLocationPicker.locationId`) for a stored value; nil when
    /// it names no location this client knows.
    static func pickerLocation(
        _ stored: String?, thisMember: String?, machines: [(id: UUID, memberId: String?)]
    ) -> String? {
        guard let stored else { return nil }
        if stored == localValue || stored == thisMember { return localValue }
        if let machine = machines.first(where: { $0.memberId == stored || $0.id.uuidString == stored }) {
            return machine.id.uuidString
        }
        return nil
    }
}
