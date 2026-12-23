import Combine
import Foundation

// A `pu-device/3` session drives an `AgentControlModel` (C2.1): every machine in the mesh through the
// one the session is open to. The iPhone and the iPad wire it the same way.

/// The session as anything beside the agent model sees it (the iPhone's push registration).
struct DeviceSessionLink {
    /// The mesh it reaches (`MeshDeviceConnection.host`).
    let host: String
    let service: any AgentService
}

extension MeshDeviceConnection {
    /// Each session this connection opens becomes `agentControl`'s transport and is handed to
    /// `opened`. Every open and end is a new transport for the model, which drops any answer
    /// or failure that arrives for work started under an earlier one.
    func drive(_ agentControl: AgentControlModel, roster: MachineRoster, opened: @escaping (DeviceSessionLink) -> Void,
               ended: @escaping () -> Void) {
        onOpen = { session, host in
            let service = DeviceMachines(sessionMachine: session.hello.machine, roster: roster) { session.client(for: $0) }
            agentControl.transport(host: host, connected: true, service: service)
            opened(DeviceSessionLink(host: host, service: service))
        }
        onGrants = { agentControl.grantsChanged($0) }
        onEnd = { host in
            agentControl.transport(host: host, connected: false)
            ended()
        }
    }
}

extension AgentControlModel {
    /// The mesh's agent model. It keeps its own defaults: drafts, prompt recoveries and navigation are
    /// whole dictionaries under fixed keys, which a second model on `.standard` would overwrite.
    static func forMesh() -> AgentControlModel {
        AgentControlModel(defaults: UserDefaults(suiteName: "dev.purepoint.mesh.agents")!)
    }
}

/// This device's mesh, on the iPhone and the iPad alike: its membership, and one `pu-device/3`
/// session at a time to a machine in it, driving the mesh's agent model.
@MainActor final class DeviceMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    let agentControl: AgentControlModel
    /// The open session, for what else uses it (the iPhone's push registration).
    @Published private(set) var session: DeviceSessionLink?
    private let roster: MachineRoster
    private var forward: AnyCancellable?
    private var members: AnyCancellable?

    /// Nil arguments are the device's own (tests give theirs).
    init(membership: MeshMembershipModel? = nil, agentControl: AgentControlModel? = nil) {
        let membership = membership ?? MeshMembershipModel()
        let agentControl = agentControl ?? AgentControlModel.forMesh()
        self.membership = membership
        self.agentControl = agentControl
        let roster = MachineRoster(Self.machines(membership.membership))
        self.roster = roster
        connection = MeshDeviceConnection(membership: membership)
        connection.drive(
            agentControl, roster: roster, opened: { [weak self] link in self?.session = link },
            ended: { [weak self] in self?.session = nil })
        // Screens that show the open computer follow the connection through the mesh.
        forward = connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
        members = membership.$membership.dropFirst().sink { next in
            let before = roster.machines
            roster.machines = Self.machines(next)
            Task { @MainActor in
                // Out of the mesh, nothing seen of its machines stays here.
                if next == nil { agentControl.revokeAccess() } else if roster.machines != before { await agentControl.refresh() }
            }
        }
    }

    private static func machines(_ membership: MeshMembership?) -> [MachineRoster.Machine] {
        (membership?.computers ?? []).map { .init(id: $0.id, name: $0.name) }
    }

    func setForeground(_ active: Bool) {
        connection.setForeground(active)
        agentControl.setInventoryForeground(active)
    }
}
