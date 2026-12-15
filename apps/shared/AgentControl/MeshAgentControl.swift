import Combine
import Foundation

// A `pu-device/1` session drives an `AgentControlModel` (C45, MESH-PHONE): the agent list and the
// terminals over the device bridge's ops (`permissions`, `agents`, `terminal.*`; #585). The iPhone
// and the iPad wire it the same way.

extension MeshDeviceConnection {
    /// Each session this connection opens becomes `agentControl`'s transport, and its events reach it.
    /// Every open and end is a new transport for the model, which drops any answer or failure that
    /// arrives for work started under an earlier one: switching computers never shows the last one's.
    func drive(_ agentControl: AgentControlModel) {
        onOpen = { channel, host in
            channel.onEvent = { bytes in
                // Receipts are the channel's; the rest are `permissions` and terminal events.
                guard let envelope = try? JSONDecoder().decode(WireEnvelope.self, from: bytes) else { return }
                agentControl.receive(envelope)
            }
            let request: AgentControlModel.Request = { [weak channel] op, fields in
                guard let channel, channel.isOpen else {
                    throw AgentControlFailure(message: "The session to this computer ended. Open it again from Devices.")
                }
                let seconds = Double(MobileRPCTiming.timeoutNanoseconds(for: op)) / 1_000_000_000
                let data = try await channel.request(op, fields: fields, timeout: seconds)
                return try JSONDecoder().decode(JSONValue.self, from: data)
            }
            agentControl.transport(host: host, connected: true, request: request)
        }
        onEnd = { host in agentControl.transport(host: host, connected: false) }
    }
}

extension AgentControlModel {
    /// The mesh's agent model. It keeps its own defaults: drafts, prompt recoveries and navigation are
    /// whole dictionaries under fixed keys, which a second model on `.standard` would overwrite.
    static func forMesh() -> AgentControlModel {
        AgentControlModel(defaults: UserDefaults(suiteName: "dev.purepoint.mesh.agents")!)
    }
}

/// This device's mesh, on the iPhone and the iPad alike: its membership, and one `pu-device/1`
/// session at a time to a computer in it, driving the mesh's agent model.
@MainActor final class DeviceMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    let agentControl: AgentControlModel
    private var forward: AnyCancellable?

    /// Nil arguments are the device's own (tests give theirs).
    init(membership: MeshMembershipModel? = nil, agentControl: AgentControlModel? = nil) {
        let membership = membership ?? MeshMembershipModel()
        let agentControl = agentControl ?? AgentControlModel.forMesh()
        self.membership = membership
        self.agentControl = agentControl
        connection = MeshDeviceConnection(membership: membership)
        connection.drive(agentControl)
        // Screens that show the open computer follow the connection through the mesh.
        forward = connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
    }

    func setForeground(_ active: Bool) {
        connection.setForeground(active)
        agentControl.setInventoryForeground(active)
    }
}
