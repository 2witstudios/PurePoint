#if os(iOS)
import UIKit
import UserNotifications

/// Remote push on iPad (PUSH-4.1). The app trades its APNs token for a relay ticket, then
/// registers the ticket and its preview key, as this iPad's one mesh ID (V3.1), with every machine
/// whose daemon speaks protocol 22 and whose grants include push, so the daemon can push agent
/// questions while the app is closed. Push is off until the build names a relay (`PPPushRelayURL` in Info.plist); the person's choices live in
/// `PushSettings`.
@MainActor final class PushRegistrar {
    static let shared = PushRegistrar()

    /// Set once the machines are loaded. A push tapped to launch the app waits for it.
    weak var appState: AppState? {
        didSet {
            guard appState != nil, let route = pendingRoute else { return }
            pendingRoute = nil
            open(route)
        }
    }
    private var pendingRoute: PushRoute?
    private let defaults: UserDefaults
    private let config: PushConfig?
    private var token: Data?
    /// Machines (by id) this device is registered with, kept across launches so switching
    /// push off can reach a machine that was offline at the time.
    private(set) var registeredMachines: Set<UUID>
    private var working: Set<UUID> = []
    /// Machines that changed while they were being told.
    private var again: Set<UUID> = []
    /// Machines told since they last came up, or since a setting changed.
    private var told: Set<UUID> = []
    /// Seconds a machine has to answer.
    private let replyLimit: Double
    /// The key previews are sealed to; tests replace it, having no keychain to rely on.
    private let previewKey: (String?) -> String?

    private static let ticketKey = "PP_push_ticket"
    private static let ticketTokenKey = "PP_push_ticket_token"
    private static let registeredKey = "PP_push_registered_machines"

    init(
        defaults: UserDefaults = .standard, config: PushConfig? = .main, replyLimit: Double = 10,
        previewKey: @escaping (String?) -> String? = { PushKeys.previewKey(accessGroup: $0).map(PushKeys.publicKeyBase64) }
    ) {
        self.defaults = defaults
        self.previewKey = previewKey
        self.replyLimit = replyLimit
        self.config = config
        registeredMachines = Set((defaults.stringArray(forKey: Self.registeredKey) ?? []).compactMap(UUID.init))
    }

    var isAvailable: Bool { config != nil }

    /// Launch, this iPad joined a mesh, or the person changed a push setting: ask for a token when
    /// push is wanted and there are computers to hear from, and bring every running machine up to
    /// date either way.
    func refresh() {
        guard config != nil else { return }
        if appState?.deviceMesh.membership.membership != nil, PushSettings.load(defaults).wantsPush {
            Task {
                let granted = (try? await UNUserNotificationCenter.current()
                    .requestAuthorization(options: [.alert, .badge, .sound])) ?? false
                if granted { UIApplication.shared.registerForRemoteNotifications() }
            }
        }
        syncRunningMachines()
    }

    func didRegister(token: Data) {
        self.token = token
        syncRunningMachines()
    }

    /// A machine's daemon is up (or back): register with it, or withdraw if push is off. It
    /// is told once it has said this iPad's grants there (`grantsRead`).
    func machineRunning(_ machine: MachineState) {
        told.remove(machine.id)
        guard machine.allowsPush != nil else { return }
        Task { await sync(machine) }
    }

    /// A machine said what this iPad may do there: tell it if it hasn't been, or withdraw.
    func grantsRead(_ machine: MachineState) {
        guard machine.allowsPush == true else {
            // Without the grant the machine drops the registration itself (C2.3).
            told.remove(machine.id)
            if registeredMachines.contains(machine.id) { setRegistered(machine.id, false) }
            return
        }
        guard !told.contains(machine.id) else { return }
        Task { await sync(machine) }
    }

    /// Whether a daemon pushes this machine's events, so a local alert would be a duplicate.
    func covers(machineID: UUID) -> Bool {
        registeredMachines.contains(machineID) && PushSettings.load(defaults).wantsPush
    }

    /// Whether the push is about the agent the person is looking at.
    func isOnScreen(_ route: PushRoute) -> Bool {
        guard let appState, let machine = machine(tagged: route.hostTag, in: appState),
            appState.focusedAgentId == route.agentID, let registry = appState.registry,
            let project = registry.activeWorkspaceId.flatMap(registry.projectRoot(forWorkspace:))
        else { return false }
        return ProjectKey(id: project).machineId == machine.id
    }

    /// The machine a push is from, by the tag it was registered with: its member ID.
    private func machine(tagged tag: String, in appState: AppState) -> MachineState? {
        appState.machines.first { $0.machine.meshMemberId == tag }
    }

    /// A tapped push: show its agent, connecting the machine first when it is not.
    func open(_ route: PushRoute) {
        guard let appState else {
            pendingRoute = route
            return
        }
        guard let machine = machine(tagged: route.hostTag, in: appState) else { return }
        if !machine.isConnectedOrConnecting { machine.connect() }
        // It just pushed, so it's on: when the open session can't reach it, go to it directly.
        let unreached = if case .offline = machine.state { true } else { false }
        if unreached || !appState.deviceMesh.connection.isOpen { appState.deviceMesh.reach(route.hostTag) }
        appState.closeSettings()
        appState.closeLibrary()
        appState.selectWhenReady(agentId: route.agentID, machineId: machine.id)
    }

    private func syncRunningMachines() {
        for machine in appState?.machines ?? [] where machine.state.isDaemonRunning {
            machineRunning(machine)
        }
    }

    private func sync(_ machine: MachineState) async {
        let id = machine.id
        guard let config else { return }
        guard !working.contains(id) else {
            again.insert(id)
            return
        }
        working.insert(id)
        defer {
            working.remove(id)
            if again.remove(id) != nil { Task { await sync(machine) } }
        }
        guard machine.allowsPush == true, let member = appState?.deviceMesh.membership.membership?.memberID else { return }
        let deviceID = PushDeviceRegistration.deviceID(member: member)
        let settings = PushSettings.load(defaults)
        let client = machine.endpoint.makeClient()
        func ask(_ request: DaemonRequest) async -> Bool {
            switch try? await ReplyDeadline.within(replyLimit, { try await client.send(request) }) {
            case .error?, nil: return false
            default: return true
            }
        }
        guard settings.wantsPush else {
            if registeredMachines.contains(id) {
                guard await ask(.pushUnregister(deviceId: deviceID)) else { return }
                setRegistered(id, false)
            }
            told.insert(id)
            return
        }
        guard let token, let ticket = await ticket(for: token, config: config),
            let key = previewKey(config.keychainGroup),
            case .healthReport(_, _, let version, _)? = try? await ReplyDeadline.within(replyLimit, { try await client.send(.health) }),
            DaemonProtocol.supportsPush(version)
        else { return }
        let device = PushDeviceRegistration(
            deviceID: deviceID, label: UIDevice.current.name,
            relay: config.relayString, ticket: ticket, previewKey: key,
            hostTag: machine.machine.meshMemberId, kinds: settings.kinds, previews: settings.previews)
        guard await ask(.pushRegister(device: device)) else { return }
        told.insert(id)
        setRegistered(id, true)
    }

    /// The relay ticket for this token: the saved one while the token is unchanged.
    private func ticket(for token: Data, config: PushConfig) async -> String? {
        let hex = PushRelay.hex(token)
        if defaults.string(forKey: Self.ticketTokenKey) == hex, let saved = defaults.string(forKey: Self.ticketKey) {
            return saved
        }
        guard let ticket = try? await PushRelay.register(config, token: token) else { return nil }
        defaults.set(ticket, forKey: Self.ticketKey)
        defaults.set(hex, forKey: Self.ticketTokenKey)
        return ticket
    }

    private func setRegistered(_ id: UUID, _ registered: Bool) {
        if registered { registeredMachines.insert(id) } else { registeredMachines.remove(id) }
        defaults.set(registeredMachines.map(\.uuidString).sorted(), forKey: Self.registeredKey)
    }
}

/// The app delegate iOS hands the APNs token to.
final class PushAppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data
    ) {
        PushRegistrar.shared.didRegister(token: deviceToken)
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {
        // No token (simulator, missing entitlement): push stays off and local alerts carry on.
    }
}
#endif
