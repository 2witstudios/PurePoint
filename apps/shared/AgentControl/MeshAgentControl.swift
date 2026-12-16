import Combine
import Foundation

// A `pu-device/1` session drives an `AgentControlModel` (C45, MESH-PHONE) and, on the iPhone, the
// Point Guard chat (C47): one session, one transport for both, each part used only where the
// computer's `device_hello.features` names it. The iPhone and the iPad wire it the same way.

/// The session as a client beside the agent model sees it.
struct DeviceSessionLink {
    /// Names the session apart from every other: `mesh:<mesh>/<computer>`.
    let host: String
    /// The computer's member ID.
    let computer: String
    /// This device's member ID, the `clientId` of every request it sends.
    let memberID: String
    let features: Set<String>
    let request: AgentControlModel.Request
}

/// Another user of the device session than the agent model: the iPhone's Point Guard chat.
@MainActor protocol DeviceSessionClient: AnyObject {
    func sessionOpened(_ link: DeviceSessionLink)
    func sessionEnded(host: String)
    /// Every event the session delivers; receipts are the channel's own.
    func sessionEvent(_ bytes: Data)
}

extension MeshDeviceConnection {
    /// Each session this connection opens becomes `agentControl`'s transport and is handed to
    /// `opened`; its events reach both. Every open and end is a new transport for the model, which drops any answer
    /// or failure that arrives for work started under an earlier one: switching computers never
    /// shows the last one's.
    func drive(_ agentControl: AgentControlModel, opened: @escaping (DeviceSessionLink) -> Void,
               ended: @escaping (String) -> Void, event: @escaping (Data) -> Void) {
        onOpen = { [weak self] channel, host, features in
            channel.onEvent = { bytes in
                event(bytes)
                // The agent model's: `permissions`, terminal and browser events.
                guard let envelope = try? JSONDecoder().decode(WireEnvelope.self, from: bytes),
                      envelope.type == "permissions" || envelope.type.hasPrefix("terminal.") || envelope.type.hasPrefix("browser.")
                else { return }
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
            agentControl.transport(host: host, connected: true, features: features, request: request)
            opened(DeviceSessionLink(host: host, computer: self?.computer?.id ?? "", memberID: channel.memberID,
                                     features: features, request: request))
        }
        onEnd = { host in
            agentControl.transport(host: host, connected: false)
            ended(host)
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

/// This device's mesh, on the iPhone and the iPad alike: its membership, and one `pu-device/1`
/// session at a time to a computer in it, driving the mesh's agent model.
@MainActor final class DeviceMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    let agentControl: AgentControlModel
    /// The device's Point Guard chat, which rides the same session.
    weak var client: DeviceSessionClient?
    /// The open session, for what else uses it (the iPhone's push registration).
    @Published private(set) var session: DeviceSessionLink?
    private var forward: AnyCancellable?

    /// Nil arguments are the device's own (tests give theirs).
    init(membership: MeshMembershipModel? = nil, agentControl: AgentControlModel? = nil) {
        let membership = membership ?? MeshMembershipModel()
        let agentControl = agentControl ?? AgentControlModel.forMesh()
        self.membership = membership
        self.agentControl = agentControl
        connection = MeshDeviceConnection(membership: membership)
        connection.drive(agentControl, opened: { [weak self] link in
            self?.session = link
            self?.client?.sessionOpened(link)
        }, ended: { [weak self] host in
            self?.session = nil
            self?.client?.sessionEnded(host: host)
        }, event: { [weak self] bytes in self?.client?.sessionEvent(bytes) })
        // Screens that show the open computer follow the connection through the mesh.
        forward = connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() }
    }

    func setForeground(_ active: Bool) {
        connection.setForeground(active)
        agentControl.setInventoryForeground(active)
    }
}
