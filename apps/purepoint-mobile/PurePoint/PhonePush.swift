import SwiftUI
import UIKit
import UserNotifications

/// Remote push on iPhone (PUSH-4.2). The phone cannot reach a machine's daemon, so it hands
/// its relay ticket and preview key to the open mesh computer's bridge over the device session,
/// which registers them with every machine there (`push.register`), where the computer serves
/// push (`DeviceFeature.push`, C47). Push is off until the build names a relay
/// (`PPPushRelayURL` in Info.plist). It also presents pushes while the app is open, except for
/// the agent on screen (PUSH-4.3), and opens the agent when one is tapped.
@MainActor final class PhonePush: NSObject, UNUserNotificationCenterDelegate {
    static let shared = PhonePush()

    weak var mesh: DeviceMesh?
    private let defaults: UserDefaults
    private let config: PushConfig?
    private var token: Data?
    /// The open session, when its computer serves push: for registering once a token arrives.
    private var connection: (computerID: String, request: AgentControlModel.Request)?
    private static let ticketKey = "PP_push_ticket"
    private static let ticketTokenKey = "PP_push_ticket_token"

    init(defaults: UserDefaults = .standard, config: PushConfig? = .main) {
        self.defaults = defaults
        self.config = config
        super.init()
    }

    var isAvailable: Bool { config != nil }

    /// Launch, or the person changed a push setting.
    func start() {
        guard config != nil else { return }
        UNUserNotificationCenter.current().delegate = self
        refresh()
    }

    func refresh() {
        guard config != nil else { return }
        if PushSettings.load(defaults).wantsPush {
            Task {
                let granted = (try? await UNUserNotificationCenter.current()
                    .requestAuthorization(options: [.alert, .badge, .sound])) ?? false
                if granted { UIApplication.shared.registerForRemoteNotifications() }
            }
        }
        sync()
    }

    func didRegister(token: Data) {
        self.token = token
        sync()
    }

    /// A session opened or ended: bring the open computer's machines up to date.
    func connected(_ session: DeviceSessionLink?) {
        guard let session, session.features.contains(DeviceFeature.push), !session.computer.isEmpty else { connection = nil; return }
        connection = (session.computer, session.request)
        sync()
    }

    private func sync() {
        guard let config, let connection else { return }
        let (computerID, request) = (connection.computerID, connection.request)
        let settings = PushSettings.load(defaults)
        Task {
            guard settings.wantsPush else {
                _ = try? await request("push.unregister", [:])
                return
            }
            guard let token, let ticket = await ticket(for: token, config: config),
                let key = PushKeys.previewKey(accessGroup: config.keychainGroup)
            else { return }
            let device: [String: Any] = [
                "label": UIDevice.current.name, "relay": config.relayString, "ticket": ticket,
                "preview_key": PushKeys.publicKeyBase64(key), "previews": settings.previews,
                "kinds": [
                    "question": settings.kinds.question, "permission": settings.kinds.permission,
                    "finished": settings.kinds.finished, "error": settings.kinds.error,
                ],
            ]
            _ = try? await request("push.register", ["device": device, "host_prefix": computerID])
        }
    }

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

    /// `computer/machine` as the bridge tags it: the mesh computer's member ID, then the machine.
    static func destination(_ route: PushRoute) -> (computer: String, machine: String)? {
        let parts = route.hostTag.split(separator: "/", maxSplits: 1).map(String.init)
        guard parts.count == 2, !parts[0].isEmpty, !parts[1].isEmpty else { return nil }
        return (parts[0], parts[1])
    }

    private func open(_ route: PushRoute) {
        guard let mesh, let membership = mesh.membership.membership, let destination = Self.destination(route),
            let computer = membership.computers.first(where: { $0.id == destination.computer })
        else { return }
        if mesh.connection.computer?.id != computer.id { mesh.connection.open(computer) }
        mesh.agentControl.openFromPush(host: MeshDeviceConnection.host(mesh: membership.meshID, computer: computer.id),
                                       machine: destination.machine, agent: route.agentID)
    }

    private func isOnScreen(_ route: PushRoute) -> Bool {
        guard let mesh, let destination = Self.destination(route),
            mesh.connection.computer?.id == destination.computer, let selected = mesh.agentControl.selected
        else { return false }
        return selected.machine == destination.machine && selected.agent == route.agentID
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        let route = PushRoute(userInfo: notification.request.content.userInfo)
        Task { @MainActor in
            // The agent already on screen needs no banner.
            if let route, self.isOnScreen(route) { completionHandler([]) } else { completionHandler([.banner, .list, .sound]) }
        }
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        let route = PushRoute(userInfo: response.notification.request.content.userInfo)
        let shouldOpen = response.actionIdentifier == UNNotificationDefaultActionIdentifier
        Task { @MainActor in
            if shouldOpen, let route { self.open(route) }
            completionHandler()
        }
    }
}

/// The app delegate iOS hands the APNs token to.
final class PhonePushAppDelegate: NSObject, UIApplicationDelegate {
    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Task { @MainActor in PhonePush.shared.didRegister(token: deviceToken) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {}
}

/// Which agent events the computer pushes to this iPhone, under Devices.
struct PhonePushSection: View {
    @AppStorage(PushSettings.enabledKey) private var enabled = true
    @AppStorage(PushSettings.questionKey) private var question = true
    @AppStorage(PushSettings.permissionKey) private var permission = true
    @AppStorage(PushSettings.finishedKey) private var finished = false
    @AppStorage(PushSettings.errorKey) private var error = false
    @AppStorage(PushSettings.previewsKey) private var previews = true

    var body: some View {
        if PhonePush.shared.isAvailable {
            Section {
                Toggle("Push notifications", isOn: $enabled)
                Group {
                    Toggle("Questions", isOn: $question)
                    Toggle("Permission requests", isOn: $permission)
                    Toggle("Finished turns", isOn: $finished)
                    Toggle("Errors", isOn: $error)
                    Toggle("Show previews", isOn: $previews)
                }.disabled(!enabled)
            } header: { Text("Notifications") } footer: {
                Text("The computer you open pushes these while PurePoint is closed. Previews are encrypted on the computer for this iPhone; the relay and Apple see only that an agent needs you.")
            }
            .listRowBackground(Theme.surface)
            .onChange(of: [enabled, question, permission, finished, error, previews]) { _, _ in PhonePush.shared.refresh() }
        }
    }
}
