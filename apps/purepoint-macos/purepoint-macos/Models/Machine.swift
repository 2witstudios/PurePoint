import Foundation

/// Another machine of the mesh, running its own PurePoint daemon (machines.md). It comes from the
/// signed roster (`MeshMachines.machine(for:)`).
nonisolated struct Machine: Identifiable, Hashable, Sendable {
    /// The member's stable machine ID (`MeshMachines.uuid(memberId:)`).
    let id: UUID
    var name: String
    let meshMemberId: String

    init(name: String, meshMemberId: String) {
        self.id = MeshMachines.uuid(memberId: meshMemberId)
        self.name = name
        self.meshMemberId = meshMemberId
    }
}
