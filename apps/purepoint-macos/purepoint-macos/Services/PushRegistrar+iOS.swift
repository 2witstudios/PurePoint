#if os(iOS)
import UIKit
import UserNotifications

/// Remote push on iPad (PUSH-4.1). The app trades its APNs token for a relay ticket, then
/// registers the ticket and its preview key with every machine whose daemon speaks protocol
/// 22, so the daemon can push agent questions while the app is closed. Push is off until the
/// build names a relay (`PPPushRelayURL` in Info.plist); the person's choices live in
/// `PushSettings`.
@MainActor final class PushRegistrar {
    static let shared = PushRegistrar()

    weak var appState: AppState?
    private let defaults: UserDefaults
    private let config: PushConfig?
    private var token: Data?
    /// Machines (by id) this device is registered with, kept across launches so switching
    /// push off can reach a machine that was offline at the time.
    private(set) var registeredMachines: Set<UUID>
    private var working: Set<UUID> = []

    private static let ticketKey = "PP_push_ticket"
    private static let ticketTokenKey = "PP_push_ticket_token"
    private static let registeredKey = "PP_push_registered_machines"

    init(defaults: UserDefaults = .standard, config: PushConfig? = .main) {
        self.defaults = defaults
        self.config = config
        registeredMachines = Set((defaults.stringArray(forKey: Self.registeredKey) ?? []).compactMap(UUID.init))
    }

    var isAvailable: Bool { config != nil }

    /// Launch, or the person changed a push setting: ask for a token when push is wanted, and
    /// bring every running machine up to date either way.
    func refresh() {
        guard config != nil else { return }
        if PushSettings.load(defaults).wantsPush {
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

    /// A machine's daemon is up (or back): register with it, or withdraw if push is off.
    func machineRunning(_ machine: MachineState) {
        Task { await sync(machine) }
    }

    /// Whether a daemon pushes this machine's events, so a local alert would be a duplicate.
    func covers(machineID: UUID) -> Bool {
        registeredMachines.contains(machineID) && PushSettings.load(defaults).wantsPush
    }

    /// Whether the push is about the agent the person is looking at.
    func isOnScreen(_ route: PushRoute) -> Bool {
        guard let appState, let id = UUID(uuidString: route.hostTag),
            appState.machines.contains(where: { $0.id == id })
        else { return false }
        return appState.focusedAgentId == route.agentID
    }

    /// A tapped push: show its agent, connecting the machine first when it is not.
    func open(_ route: PushRoute) {
        guard let appState, let id = UUID(uuidString: route.hostTag),
            let machine = appState.machines.first(where: { $0.id == id })
        else { return }
        if !machine.isConnectedOrConnecting { machine.connect() }
        appState.pendingSelectAgentId = route.agentID
    }

    private func syncRunningMachines() {
        for machine in appState?.machines ?? [] where machine.state.isDaemonRunning {
            machineRunning(machine)
        }
    }

    private func sync(_ machine: MachineState) async {
        let id = machine.id
        guard let config, !working.contains(id) else { return }
        working.insert(id)
        defer { working.remove(id) }
        let settings = PushSettings.load(defaults)
        let client = machine.endpoint.makeClient()
        guard settings.wantsPush else {
            guard registeredMachines.contains(id) else { return }
            switch try? await client.send(.pushUnregister(deviceId: PushSettings.deviceID(defaults))) {
            case .error?, nil: return
            default: setRegistered(id, false)
            }
            return
        }
        guard let token, let ticket = await ticket(for: token, config: config),
            let key = PushKeys.previewKey(accessGroup: config.keychainGroup),
            case .healthReport(_, _, let version, _)? = try? await client.send(.health),
            DaemonProtocol.supportsPush(version)
        else { return }
        let device = PushDeviceRegistration(
            deviceID: PushSettings.deviceID(defaults), label: UIDevice.current.name,
            relay: config.relayString, ticket: ticket, previewKey: PushKeys.publicKeyBase64(key),
            hostTag: id.uuidString, kinds: settings.kinds, previews: settings.previews)
        switch try? await client.send(.pushRegister(device: device)) {
        case .error?, nil: return
        default: setRegistered(id, true)
        }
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
