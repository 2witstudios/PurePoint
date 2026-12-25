import Foundation

// The admins a daemon lists (`mesh_status`, and the `detail` of a refusal), and how a sentence names
// several machines. The iPhone compiles it too. Windows: `ui/src/model/meshAdminList.ts`.

/// An admin in force.
nonisolated struct MeshAdmin: Decodable, Equatable, Sendable {
    let memberId: String
    /// The recovery key made it one, so it can make others and only the key ends its role.
    var founding = false
    /// The founding admin that added it; nil for a founding one. It may have left the mesh since.
    var addedBy: String?
    /// Its name on the other side of a conflict the recovery key settles, when it is an admin only
    /// there: this machine's roster may not have it.
    var rivalName: String?
    /// The other side of that conflict removed it from the mesh.
    var removedThere = false

    private enum CodingKeys: String, CodingKey {
        case founding
        case memberId = "member_id"
        case addedBy = "added_by"
        case rivalName = "rival_name"
        case removedThere = "removed_there"
    }

    init(
        memberId: String, founding: Bool = false, addedBy: String? = nil, rivalName: String? = nil,
        removedThere: Bool = false
    ) {
        self.memberId = memberId
        self.founding = founding
        self.addedBy = addedBy
        self.rivalName = rivalName
        self.removedThere = removedThere
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        self.init(
            memberId: try c.decode(String.self, forKey: .memberId),
            founding: (try? c.decode(Bool.self, forKey: .founding)) ?? false,
            addedBy: try? c.decode(String.self, forKey: .addedBy),
            rivalName: try? c.decode(String.self, forKey: .rivalName),
            removedThere: (try? c.decode(Bool.self, forKey: .removedThere)) ?? false)
    }
}

/// Something this build may not be able to read, which is then left out alone, not all around it.
nonisolated struct Lossy<Value: Decodable>: Decodable {
    let value: Value?
    init(from decoder: Decoder) throws { value = try? Value(from: decoder) }
}

/// "attic", "attic and den", "attic, den and studio".
nonisolated enum MeshNameList {
    enum Word: String { case and, or }

    static func joined(_ names: [String], _ word: Word) -> String {
        guard names.count > 1, let last = names.last else { return names.first ?? "" }
        return names.dropLast().joined(separator: ", ") + " \(word.rawValue) " + last
    }
}

/// What the recovery key's request says of the other admins; empty when there is none.
nonisolated struct MeshKeepAndDrop: Equatable, Sendable {
    var keep: [String]?
    var drop: [String]?
}
