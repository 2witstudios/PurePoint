import Combine
import Foundation

// The device's mesh on the iPhone and the iPad (C45, C47; MESH-PHONE, MESH-ONE): a `pu-device/1`
// session to every computer in the membership at once, each driving that computer's agent model,
// so the screens show one tree of every computer's projects, checkouts and agents. An action on a
// row goes to the session of the computer that owns it. The Point Guard chat and push registration
// ride one session: the hub's, else the first connected. Each part of a session is used only where
// the computer's `device_hello.features` names it.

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

/// Another user of a device session than the agent model: the Point Guard chat.
@MainActor protocol DeviceSessionClient: AnyObject {
    func sessionOpened(_ link: DeviceSessionLink)
    func sessionEnded(host: String)
    /// Every event the session delivers; receipts are the channel's own.
    func sessionEvent(_ bytes: Data)
}

extension AgentControlModel {
    /// Where the mesh's agent models keep their drafts, prompt recoveries and navigation, apart from
    /// the paired bridge's on `.standard`.
    static var meshDefaults: UserDefaults { UserDefaults(suiteName: "dev.purepoint.mesh.agents")! }

    /// Before the first session of a launch: the computer's last-known inventory, offline, so its
    /// rows show greyed until the session opens (D-H23).
    func showCachedInventory(host: String) {
        guard !connected, machines.isEmpty, bridgeIdentity.isEmpty || bridgeIdentity == host else { return }
        restoreCachedInventory(host: host)
    }
}

/// This device's mesh: its membership, a session to each of its computers, and each computer's
/// agent model.
@MainActor final class DeviceMesh: ObservableObject {
    typealias Dial = (MeshComputer) async throws -> MeshDeviceSession

    let membership: MeshMembershipModel
    /// One session per computer in the membership, in its order.
    @Published private(set) var connections: [MeshDeviceConnection] = []
    /// The Point Guard chat, which rides one session (`session`).
    weak var client: DeviceSessionClient? {
        didSet { if client !== oldValue, let session { client?.sessionOpened(session) } }
    }
    /// The session the Point Guard chat and push registration use: the hub's, else the first
    /// connected.
    @Published private(set) var session: DeviceSessionLink?
    /// The model whose agent is on screen, or was last opened.
    @Published private(set) var active: AgentControlModel?
    /// The agent on screen in `active`, as it changes; a model can open one itself (a restored workspace).
    @Published private(set) var selection: AgentScope?
    /// Bumped whenever a tapped push opens its agent, so the screen shows it.
    @Published private(set) var opened = 0

    private var models: [String: AgentControlModel] = [:]
    private var links: [String: DeviceSessionLink] = [:]
    private var watches: [String: [AnyCancellable]] = [:]
    private var membershipWatch: AnyCancellable?
    private let store: AgentControlStore
    private let dial: Dial?
    private let reconnectDelay: ((Int) -> Duration?)?
    private var foreground = true
    private var inventoryVisible = false

    /// Nil arguments are the device's own (tests give theirs).
    init(membership: MeshMembershipModel? = nil, defaults: UserDefaults? = nil, dial: Dial? = nil,
         reconnectDelay: ((Int) -> Duration?)? = nil) {
        self.membership = membership ?? MeshMembershipModel()
        store = AgentControlStore(defaults: defaults ?? AgentControlModel.meshDefaults)
        self.dial = dial
        self.reconnectDelay = reconnectDelay
        sync(self.membership.membership)
        // Joining, a policy that adds or drops a computer, or leaving.
        membershipWatch = self.membership.$membership.dropFirst().sink { [weak self] next in
            Task { @MainActor [weak self] in self?.sync(next) }
        }
    }

    /// Every computer's agent model, in the membership's order.
    var agentModels: [AgentControlModel] { connections.compactMap { models[$0.id] } }

    /// The agent model for a session's host.
    func model(for host: String) -> AgentControlModel? {
        MeshDeviceConnection.computer(ofHost: host).flatMap { models[$0] }
    }

    func connection(for host: String) -> MeshDeviceConnection? {
        guard let id = MeshDeviceConnection.computer(ofHost: host) else { return nil }
        return connections.first { $0.id == id }
    }

    /// Every computer's machines, each tagged with its session's host.
    var machines: [AgentMachine] {
        agentModels.flatMap { model in model.machines.map { $0.on(model.bridgeIdentity) } }
    }

    /// Whether the session that reported `machine` is open.
    func connected(_ machine: AgentMachine) -> Bool { model(for: machine.host)?.connected ?? false }

    var anyConnected: Bool { agentModels.contains(where: \.connected) }

    /// The computer a new session starts on when nothing names one: the computer of the agent on
    /// screen, else the hub, else the first connected.
    var spawnHost: String? {
        if let active, active.selected != nil, active.connected { return active.bridgeIdentity }
        if let hub = membership.membership?.hubComputer, let model = models[hub], model.connected { return model.bridgeIdentity }
        return agentModels.first(where: \.connected)?.bridgeIdentity
    }

    /// Opens an agent on its computer's session; any other computer's agent screen closes.
    @discardableResult func open(_ machine: AgentMachine, _ agent: ControlledAgent) -> AgentControlModel? {
        guard let model = model(for: machine.host) else { return nil }
        for other in agentModels where other !== model && other.selected != nil { other.closeScreen() }
        model.open(machine: machine, agent: agent, context: model.contextToken)
        active = model
        return model
    }

    /// A tapped push: the agent on `computer`, opened once its inventory shows it.
    func openFromPush(computer: String, machine: String, agent: String) {
        guard let mesh = membership.membership, let model = models[computer] else { return }
        for other in agentModels where other !== model && other.selected != nil { other.closeScreen() }
        active = model
        model.openFromPush(host: MeshDeviceConnection.host(mesh: mesh.meshID, computer: computer), machine: machine, agent: agent)
    }

    func refresh() async {
        for model in agentModels where model.connected { await model.refresh() }
    }

    func cancelPendingAgentRestore() { for model in agentModels { model.cancelPendingAgentRestore() } }

    func setInventoryVisible(_ visible: Bool) {
        inventoryVisible = visible
        for model in agentModels { model.setInventoryVisible(visible) }
    }

    /// The badge counts every computer's agents that need attention.
    var signalAttentionCount: Int { agentModels.reduce(0) { $0 + $1.signalAttentionCount } }

    func updateSignalBadge() { agentModels.first?.updateSignalBadge() }

    /// The background closes every session; the foreground reopens them all.
    func setForeground(_ active: Bool) {
        foreground = active
        for connection in connections { connection.setForeground(active) }
        for model in agentModels { model.setInventoryForeground(active) }
    }

    // MARK: Membership

    private func sync(_ next: MeshMembership?) {
        let computers = next?.computers ?? []
        let ids = Set(computers.map(\.id))
        for connection in connections where !ids.contains(connection.id) { remove(connection) }
        let kept = Dictionary(uniqueKeysWithValues: connections.filter { ids.contains($0.id) }.map { ($0.id, $0) })
        connections = computers.map { computer in
            if let connection = kept[computer.id] {
                connection.rename(computer)
                return connection
            }
            return add(computer, mesh: next)
        }
    }

    private func add(_ computer: MeshComputer, mesh: MeshMembership?) -> MeshDeviceConnection {
        let connection = MeshDeviceConnection(membership: membership, computer: computer)
        if let dial { connection.dial = dial }
        if let reconnectDelay { connection.reconnectDelay = reconnectDelay }
        let model = AgentControlModel(defaults: store.defaults, store: store)
        model.badgeTotal = { [weak self] in self?.signalAttentionCount ?? 0 }
        model.setInventoryVisible(inventoryVisible)
        model.setInventoryForeground(foreground)
        if let mesh { model.showCachedInventory(host: MeshDeviceConnection.host(mesh: mesh.meshID, computer: computer.id)) }
        models[computer.id] = model
        drive(connection, model: model)
        watches[computer.id] = [
            connection.objectWillChange.sink { [weak self] in self?.objectWillChange.send() },
            model.objectWillChange.sink { [weak self] in self?.objectWillChange.send() },
            // A model that opens an agent itself (a push, a restored workspace) becomes the one on screen.
            model.$selected.dropFirst().sink { [weak self, weak model] selected in
                guard let self, let model else { return }
                guard selected != nil else {
                    if active === model { selection = nil }
                    return
                }
                if active !== model {
                    for other in agentModels where other !== model && other.selected != nil { other.closeScreen() }
                    active = model
                }
                selection = selected
            },
            model.$pushOpenRevision.dropFirst().sink { [weak self, weak model] _ in
                guard let self, let model else { return }
                active = model
                opened += 1
            },
        ]
        connection.setForeground(foreground)
        connection.start()
        return connection
    }

    private func remove(_ connection: MeshDeviceConnection) {
        connection.close()
        let model = models.removeValue(forKey: connection.id)
        model?.closeScreen()
        if active === model { active = nil }
        watches[connection.id] = nil
        objectWillChange.send()
    }

    // MARK: Sessions

    /// Each session `connection` opens becomes `model`'s transport; its events reach the model and,
    /// for the Point Guard session, the client. Every open and end is a new transport for the model,
    /// which drops any answer or failure that arrives for work started under an earlier one.
    private func drive(_ connection: MeshDeviceConnection, model: AgentControlModel) {
        let computer = connection.id
        connection.onOpen = { [weak self, weak model] channel, host, features in
            channel.onEvent = { bytes in
                if let self, self.session?.computer == computer { self.client?.sessionEvent(bytes) }
                // The agent model's: `permissions`, terminal and browser events.
                guard let envelope = try? JSONDecoder().decode(WireEnvelope.self, from: bytes),
                      envelope.type == "permissions" || envelope.type.hasPrefix("terminal.") || envelope.type.hasPrefix("browser.")
                else { return }
                model?.receive(envelope)
            }
            let request: AgentControlModel.Request = { [weak channel] op, fields in
                guard let channel, channel.isOpen else {
                    throw AgentControlFailure(message: "The session to this computer ended.")
                }
                let seconds = Double(MobileRPCTiming.timeoutNanoseconds(for: op)) / 1_000_000_000
                let data = try await channel.request(op, fields: fields, timeout: seconds)
                return try JSONDecoder().decode(JSONValue.self, from: data)
            }
            model?.transport(host: host, connected: true, features: features, request: request)
            self?.links[computer] = DeviceSessionLink(host: host, computer: computer, memberID: channel.memberID,
                                                      features: features, request: request)
            self?.choosePointGuardSession()
        }
        connection.onEnd = { [weak self, weak model] host in
            model?.transport(host: host, connected: false)
            self?.links[computer] = nil
            self?.choosePointGuardSession()
        }
    }

    /// Keeps the Point Guard chat and push on one session: the hub's whenever it is open, else the
    /// one already in use while it stays open, else the first connected in the membership's order.
    private func choosePointGuardSession() {
        let hub = membership.membership?.hubComputer.flatMap { links[$0] }
        let current = session.flatMap { links[$0.computer] }
        let next = hub ?? current ?? connections.lazy.compactMap { self.links[$0.id] }.first
        guard next?.host != session?.host else { return }
        if let previous = session { client?.sessionEnded(host: previous.host) }
        session = next
        if let next { client?.sessionOpened(next) }
    }
}
