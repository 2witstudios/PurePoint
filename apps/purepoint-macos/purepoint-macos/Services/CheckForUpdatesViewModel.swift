#if os(macOS)
import AppKit
import Combine
import Sparkle

/// This app's updater: Check for Updates…, Sparkle's scheduled checks, and the updates other machines
/// ask for.
@MainActor
final class CheckForUpdatesViewModel: ObservableObject {
    static let shared: CheckForUpdatesViewModel = {
        #if DEBUG
        CheckForUpdatesViewModel(startingUpdater: ChatChromeFixture.current == nil && PerfFixture.current == nil)
        #else
        CheckForUpdatesViewModel()
        #endif
    }()

    @Published var canCheckForUpdates = false

    let updater: SPUUpdater
    private let driver = UpdateUserDriver()
    private let installs = UpdateInstalls()
    /// Whether this app quits to be replaced: the person agreed to that already, here or on another machine.
    var isInstalling: Bool { installs.hasBegun }
    /// The quit for it was cancelled, so the next one is an ordinary one.
    func quitWasCancelled() { installs.hasBegun = false }
    /// Whether Sparkle can update this app.
    private(set) var isStarted = false

    init(startingUpdater: Bool = true) {
        updater = SPUUpdater(hostBundle: .main, applicationBundle: .main, userDriver: driver, delegate: installs)
        updater.publisher(for: \.canCheckForUpdates)
            .assign(to: &$canCheckForUpdates)
        if startingUpdater { start() }
    }

    private func start() {
        do {
            try updater.start()
            isStarted = true
        } catch {
            DaemonLog.background(error, context: "start the updater")
            // As Sparkle's own controller does, once the app is up.
            DispatchQueue.main.asyncAfter(deadline: .now() + 1) {
                let alert = NSAlert()
                alert.messageText = "Unable to Check For Updates"
                alert.informativeText = "The updater failed to start. Download the latest version of PurePoint."
                alert.runModal()
            }
        }
    }

    /// The app's first window is up, so Sparkle may ask its question.
    func windowIsUp() { driver.firstWindow.cameUp() }

    func checkForUpdates() {
        updater.checkForUpdates()
    }

    /// The updates another machine asks for, which `report` tells the daemon about.
    func requestedUpdate(
        computer: @escaping () -> String, blocked: @escaping () -> String?, unsaved: @escaping () -> String?,
        report: @escaping (String, UpdateState.Phase, String?, String?) async -> Bool?
    ) -> RequestedUpdate {
        let update = RequestedUpdate(.init(
            report: report, blocked: blocked, unsaved: unsaved,
            isFree: { [updater] in !updater.sessionInProgress && updater.canCheckForUpdates },
            check: { [updater] in updater.checkForUpdates() },
            takeOver: { [driver] in driver.takeOver() },
            ended: { [driver] in driver.restoreQuestion() },
            version: Bundle.main.appVersion, computer: computer))
        driver.update = update
        return update
    }
}

private final class UpdateInstalls: NSObject, SPUUpdaterDelegate {
    var hasBegun = false

    func updater(_ updater: SPUUpdater, willInstallUpdate item: SUAppcastItem) { hasBegun = true }

    func updater(_ updater: SPUUpdater, didAbortWithError error: any Error) { hasBegun = false }
}
#endif
