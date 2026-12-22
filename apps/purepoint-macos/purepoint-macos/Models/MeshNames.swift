import Foundation

/// A machine's name (MESH-NAME), beside the roster names `MeshNames` keeps for refusals
/// (`MeshRefusals.swift`): the one its mesh roster entry holds, the same on every machine
/// and in `<name>:<id>` addresses. Outside a mesh, this Mac goes by its own name. Rename… checks a
/// new name as the daemon will (`check_member_name` and the roster's uniqueness); the words are
/// the shared fixture's (`docs/reference/fixtures/mesh-grants`, `nameCases`).
nonisolated extension MeshNames {
    /// The address word that always means this machine; no member may be called it.
    static let reserved = "local"

    /// This machine's name: its roster entry's in a mesh, else `fallback`.
    static func localName(roster: MeshRoster, fallback: String) -> String {
        guard let me = roster.thisMember, let own = roster.members.first(where: { $0.id == me }) else {
            return fallback
        }
        return own.name
    }

    /// Why `name` can't be `member`'s new name, as the dialog says it; nil when it can (its own
    /// name included). `roster` is every member, by ID and name.
    static func problem(name: String, member: String, roster: [(id: String, name: String)]) -> String? {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty { return MeshGrants.Text.nameEmpty }
        if trimmed.lowercased() == reserved { return MeshGrants.Text.nameReserved }
        if trimmed.contains(":") { return MeshGrants.Text.nameColon }
        if trimmed.unicodeScalars.contains(where: CharacterSet.whitespacesAndNewlines.contains) {
            return MeshGrants.Text.nameSpace
        }
        guard let holder = roster.first(where: { $0.id != member && $0.name.lowercased() == trimmed.lowercased() })
        else { return nil }
        return MeshGrants.Text.named(MeshGrants.Text.nameTaken, holder.name)
    }
}
