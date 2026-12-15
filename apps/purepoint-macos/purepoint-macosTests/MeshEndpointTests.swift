import Foundation
import Testing

@testable import PurePoint

/// A mesh computer's endpoint is the local daemon's virtual socket for it (C41), and that socket
/// path names the same machine back, so clients made from either agree.
struct MeshEndpointTests {
    @Test func givenARegisteredMemberShouldReachItThroughItsVirtualSocket() {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "m-endpoint", kind: "computer", name: "studio", admin: false)])
        let id = MeshMachines.uuid(memberId: "m-endpoint")
        let endpoint = DaemonEndpoint.machine(id)
        #expect(endpoint.socketPath == MachinePaths.puDirectory + "/mesh/machines/m-endpoint/daemon.sock")
        #expect(endpoint.machineId == id)
        #expect(endpoint.isMesh)
        #expect(!endpoint.isLocal)
        #expect(DaemonEndpoint(socketPath: endpoint.socketPath).machineId == id)
        #expect(endpoint.makeClient().machineId == id)
    }

    @Test func givenAnSSHMachineShouldKeepItsForwardSocket() {
        let id = UUID()
        let endpoint = DaemonEndpoint.machine(id)
        #expect(endpoint.socketPath == MachinePaths.machinesDirectory + "/" + id.uuidString.lowercased() + "/daemon.sock")
        #expect(!endpoint.isMesh)
        #expect(DaemonEndpoint(socketPath: endpoint.socketPath).machineId == id)
    }

    @Test func givenADeviceMemberShouldGiveItNoEndpoint() {
        MeshMachines.register([MeshDeviceCatalog.RosterMember(id: "d-phone", kind: "device", name: "phone", admin: false)])
        #expect(MeshMachines.memberId(for: MeshMachines.uuid(memberId: "d-phone")) == nil)
        #expect(MeshMachines.name(memberId: "d-phone") == "phone")
    }
}
