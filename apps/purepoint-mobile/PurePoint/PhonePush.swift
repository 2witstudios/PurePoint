import Combine
import SwiftUI
import UIKit
import UserNotifications

/// Remote push on iPhone (PUSH-4.2). The phone hands its relay ticket and preview key to every
/// machine in the mesh whose grants include push, over the device session. Push is off until the
/// build names a relay (`PPPushRelayURL` in Info.plist). It also presents pushes while the app is
/// open, except for the agent on screen (PUSH-4.3), and opens the agent when one is tapped.
@MainActor final class PhonePush: NSObject, UNUserNotificationCenterDelegate {
    static let shared = PhonePush()

    weak var mesh: DeviceMesh? {
        didSet {
            guard mesh != nil, let route = held else { return }
            held = nil
            open(route)
        }
    }
    /// A push tapped before there was a mesh to open it in: the tap launched the app.
    private var held: PushRoute?
    private let defaults: UserDefaults
    private let config: PushConfig?
    /// Seconds a machine has to answer, so one that doesn't can't hold up the others.
    private let replyLimit: Double
    private var token: Data?
    private var session: DeviceSessionLink?
    /// Counts sessions: a mesh's next one has the same host.
    private var sessions = 0
    private var machines: AnyCancellable?
    /// What each machine was last told in this session: a registration, or nil to forget this phone.
    private var told: [String: (device: PushDeviceRegistration?, taken: Bool, at: Date)] = [:]
    private var ticketTried = Date.distantPast
    private var syncing = false
    /// Something changed while the machines were being told.
    private var syncAgain = false
    /// Wait this long before asking a machine that refused, or the relay, again.
    private static let retryAfter: TimeInterval = 60
    private static let ticketKey = "PP_push_ticket"
    private static let ticketTokenKey = "PP_push_ticket_token"

    init(defaults: UserDefaults = .standard, config: PushConfig? = .main, replyLimit: Double = 10) {
        self.defaults = defaults
        self.replyLimit = replyLimit
        self.config = config
        super.init()
    }

    var isAvailable: Bool { config != nil }

    /// Hears taps. iOS drops the one that launched the app unless this is set before launch finishes.
    func hearTaps() {
        guard config != nil else { return }
        UNUserNotificationCenter.current().delegate = self
    }

    /// Launch, this iPhone joined a mesh, or the person changed a push setting. iOS asks for
    /// permission only once there are computers to hear from.
    func refresh() {
        guard config != nil else { return }
        if mesh?.membership.membership != nil, PushSettings.load(defaults).wantsPush {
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

    /// A session opened or ended. While it is open, each machine is told as it is seen.
    func connected(_ session: DeviceSessionLink?) {
        self.session = session
        sessions += 1
        told = [:]
        machines = session == nil ? nil : mesh?.agentControl.$machines.sink { [weak self] _ in
            Task { @MainActor in self?.sync() }
        }
    }

    private func sync() {
        guard !syncing else { syncAgain = true; return }
        guard let config, let session, let mesh, let member = mesh.membership.membership?.memberID else { return }
        let settings = PushSettings.load(defaults)
        let granted = mesh.agentControl.machines.filter { $0.online && mesh.agentControl.grants[$0.id]?.push == true }.map(\.id)
        guard !granted.isEmpty else { return }
        syncing = true
        let current = sessions
        Task {
            defer {
                syncing = false
                if syncAgain { syncAgain = false; sync() }
            }
            var registration: ((String) -> PushDeviceRegistration)?
            if settings.wantsPush {
                guard let token, let ticket = await ticket(for: token, config: config),
                    let key = PushKeys.previewKey(accessGroup: config.keychainGroup)
                else { return }
                let previewKey = PushKeys.publicKeyBase64(key)
                registration = {
                    Self.registration(member: member, machine: $0, relay: config.relayString, ticket: ticket, previewKey: previewKey, settings: settings)
                }
            }
            for machine in granted {
                let device = registration?(machine)
                if let last = told[machine], last.device == device, last.taken || last.at.timeIntervalSinceNow > -Self.retryAfter { continue }
                let request: DaemonRequest = device.map { .pushRegister(device: $0) } ?? .pushUnregister(deviceId: PushDeviceRegistration.deviceID(member: member))
                let client = session.service.client(for: machine)
                let reply = try? await ReplyDeadline.within(replyLimit) { try await client.send(request) }
                guard sessions == current else { return }
                told[machine] = (device, reply.map { if case .error = $0 { false } else { true } } ?? false, Date())
            }
        }
    }

    /// `machine` tags its pushes with its own member ID, which says where they are from.
    static func registration(
        member: String, machine: String, relay: String, ticket: String, previewKey: String, settings: PushSettings
    ) -> PushDeviceRegistration {
        PushDeviceRegistration(
            deviceID: PushDeviceRegistration.deviceID(member: member), label: UIDevice.current.name, relay: relay, ticket: ticket, previewKey: previewKey,
            hostTag: machine, kinds: settings.kinds, previews: settings.previews)
    }

    private func ticket(for token: Data, config: PushConfig) async -> String? {
        let hex = PushRelay.hex(token)
        if defaults.string(forKey: Self.ticketTokenKey) == hex, let saved = defaults.string(forKey: Self.ticketKey) {
            return saved
        }
        guard ticketTried.timeIntervalSinceNow < -Self.retryAfter else { return nil }
        ticketTried = Date()
        guard let ticket = try? await PushRelay.register(config, token: token) else { return nil }
        defaults.set(ticket, forKey: Self.ticketKey)
        defaults.set(hex, forKey: Self.ticketTokenKey)
        return ticket
    }

    /// The machine that sent a push, by the tag it was registered with: its member ID.
    func open(_ route: PushRoute) {
        guard let mesh else { held = route; return }
        mesh.openFromPush(machine: route.hostTag, agent: route.agentID)
    }

    private func isOnScreen(_ route: PushRoute) -> Bool {
        guard let selected = mesh?.agentControl.selected else { return false }
        return selected.machine == route.hostTag && selected.agent == route.agentID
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

/// The app delegate: hears taps from launch on, and iOS hands it the APNs token.
final class PhonePushAppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        PhonePush.shared.hearTaps()
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        Task { @MainActor in PhonePush.shared.didRegister(token: deviceToken) }
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: Error) {}
}

/// Which agent events each machine pushes to this iPhone, under Devices.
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
            } header: { Text("Notifications") }
            .listRowBackground(Theme.surface)
            .onChange(of: [enabled, question, permission, finished, error, previews]) { _, _ in PhonePush.shared.refresh() }
        }
    }
}
