import Combine
import Foundation

// A `pu-device/3` session drives an `AgentControlModel` (C2.1): every machine in the mesh through the
// one the session is open to.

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

/// This device's mesh: its membership, and the one `pu-device/3` session `MeshSessionKeeper` keeps to
/// it, driving the mesh's agent model.
@MainActor final class DeviceMesh: ObservableObject {
    let membership: MeshMembershipModel
    let connection: MeshDeviceConnection
    let agentControl: AgentControlModel
    /// The open session, for what else uses it (the iPhone's push registration).
    @Published private(set) var session: DeviceSessionLink?
    private let keeper: MeshSessionKeeper
    private let roster: MachineRoster
    private var forward: AnyCancellable?
    private var members: AnyCancellable?

    /// Nil arguments are the device's own (tests give theirs).
    init(membership: MeshMembershipModel? = nil, agentControl: AgentControlModel? = nil, defaults: UserDefaults = .standard) {
        let membership = membership ?? MeshMembershipModel()
        let agentControl = agentControl ?? AgentControlModel.forMesh()
        self.membership = membership
        self.agentControl = agentControl
        let roster = MachineRoster(Self.machines(membership.membership))
        self.roster = roster
        connection = MeshDeviceConnection(membership: membership)
        keeper = MeshSessionKeeper(membership: membership, connection: connection, defaults: defaults)
        connection.drive(
            agentControl, roster: roster, opened: { [weak self] link in self?.session = link },
            ended: { [weak self] in self?.session = nil })
        Self.list(roster.machines, of: membership.membership, in: agentControl)
        keeper.onStatus = { [weak self] status in
            guard let self else { return }
            switch status {
            // A later round doesn't hide that the last one reached no machine.
            case .connecting: agentControl.setReaching(keeper.failure == nil)
            case .failed: agentControl.setReaching(false)
            case .idle, .connected: break
            }
        }
        // Screens that show the session follow it through the mesh.
        forward = connection.objectWillChange.merge(with: keeper.objectWillChange)
            .sink { [weak self] in self?.objectWillChange.send() }
        members = membership.$membership.dropFirst().sink { next in
            let before = roster.machines
            roster.machines = Self.machines(next)
            Task { @MainActor in
                // Out of the mesh, nothing seen of its machines stays here.
                guard let next else { return agentControl.revokeAccess() }
                Self.list(Self.machines(next), of: next, in: agentControl)
                if roster.machines != before { await agentControl.refresh() }
            }
        }
    }

    /// Why no machine could be reached, once each was tried; until one is.
    var failure: String? { keeper.failure }
    /// Why each machine tried since took no session.
    var reasons: [String: String] { keeper.reasons }

    /// Connects through any machine, now and whenever this device joins a mesh.
    func start() { keeper.start() }
    /// The network changed, or the person asked: try again now rather than at the next delay.
    func retry(byPerson: Bool = false) { keeper.retry(byPerson: byPerson) }

    /// A tapped push: opens its agent on `machine`, going to that machine itself when there is no
    /// session yet, or the open one can't reach it. The machine that just pushed is on.
    func openFromPush(machine: String, agent: String) {
        guard let current = membership.membership, current.computers.contains(where: { $0.id == machine }) else { return }
        agentControl.openFromPush(
            host: MeshDeviceConnection.host(mesh: current.meshID), machine: machine, agent: agent,
            unreached: { [weak self] in self?.keeper.reach(machine) })
    }

    private static func list(_ machines: [MachineRoster.Machine], of membership: MeshMembership?, in agentControl: AgentControlModel) {
        guard let membership else { return }
        agentControl.setRoster(machines, host: MeshDeviceConnection.host(mesh: membership.meshID))
    }

    private static func machines(_ membership: MeshMembership?) -> [MachineRoster.Machine] {
        (membership?.computers ?? []).map { .init(id: $0.id, name: $0.name) }
    }

    func setForeground(_ active: Bool) {
        keeper.setForeground(active)
        agentControl.setInventoryForeground(active)
    }
}
