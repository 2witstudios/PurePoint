#if os(macOS)
import Observation
import ServiceManagement

/// Whether macOS opens PurePoint when the person logs in. macOS keeps that, and the person can change it
/// in System Settings too, so it is read there and kept nowhere else.
@MainActor @Observable
final class LaunchAtLogin {
    static let shared = LaunchAtLogin()

    struct Service {
        var status: () -> SMAppService.Status = { SMAppService.mainApp.status }
        var register: () throws -> Void = { try SMAppService.mainApp.register() }
        var unregister: () throws -> Void = { try SMAppService.mainApp.unregister() }
    }

    /// In older versions the switch only wrote this down, and nothing read it.
    static let oldKey = "PP_launchAtLogin"

    private(set) var status: SMAppService.Status
    private(set) var failure: String?
    @ObservationIgnored private let service: Service
    @ObservationIgnored private let defaults: UserDefaults

    init(service: Service? = nil, defaults: UserDefaults = .standard) {
        let service = service ?? Service()
        self.service = service
        self.defaults = defaults
        status = service.status()
    }

    /// On also while macOS waits for the person to allow it.
    var isOn: Bool { status == .enabled || status == .requiresApproval }

    func refresh() { status = service.status() }

    func choose(_ on: Bool) {
        failure = nil
        do {
            if on { try service.register() } else { try service.unregister() }
        } catch {
            // Where it waits for the person, registering fails too, and the status says why.
            if service.status() != .requiresApproval { failure = error.localizedDescription }
        }
        // What somebody chooses now replaces that. One that failed is tried again at the next launch.
        if failure == nil || !on { defaults.removeObject(forKey: Self.oldKey) }
        refresh()
    }

    /// Does once what somebody chose while the switch did nothing.
    func takeOver() {
        guard defaults.object(forKey: Self.oldKey) != nil else { return }
        guard defaults.bool(forKey: Self.oldKey), !isOn else {
            defaults.removeObject(forKey: Self.oldKey)
            return
        }
        choose(true)
    }
}
#endif
