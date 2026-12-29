#if os(macOS)
import AppKit
import Carbon

/// What must happen before the first window exists.
@MainActor final class PurePointApplicationDelegate: NSObject, NSApplicationDelegate {
    weak var appState: AppState?
    /// Installs the updates other machines ask this Mac for.
    private lazy var appUpdates = AppUpdateRegistration(
        updater: .shared, computer: { [weak self] in self?.computer ?? "this Mac" },
        unsaved: { [weak self] in self?.unsavedWork() })
    /// Asks whether to quit without the recovery key saved; replaced in tests.
    var confirmLosingRecoveryKey: () -> Bool = {
        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = MachinesPage.Words.quitTitle
        alert.informativeText = MachinesPage.Words.text(MachinesPage.Words.quitText)
        alert.addButton(withTitle: MachinesPage.Words.quitCancel)
        alert.addButton(withTitle: MachinesPage.Words.quitConfirm).hasDestructiveAction = true
        return alert.runModal() == .alertSecondButtonReturn
    }

    /// Said as soon as it is certain: closing takes seconds, and an app that is ended meanwhile
    /// must stay closed. Replaced in tests.
    var saysItQuits: () -> Void = { CrashWatcher.shared.quits() }

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard mayQuit() else { return .terminateCancel }
        saysItQuits()
        return .terminateNow
    }

    private func mayQuit() -> Bool {
        if appState?.unsavedRecoveryKey != nil, !confirmLosingRecoveryKey() {
            CheckForUpdatesViewModel.shared.quitWasCancelled()
            return false
        }
        let agents = runningAgents()
        guard agents > 0, !defaults.bool(forKey: Self.quitsWithoutAsking), !isReplacedOrLoggingOut() else {
            return true
        }
        let (quits, asksAgain) = confirmStoppingAgents(agents)
        if quits, !asksAgain { defaults.set(true, forKey: Self.quitsWithoutAsking) }
        return quits
    }

    // MARK: - Agents that stop with the app

    static let quitsWithoutAsking = "PP_quitsWithoutAsking"
    var defaults = UserDefaults.standard

    /// How many agents quitting stops: none where the daemon was there before this app and stays.
    lazy var runningAgents: () -> Int = { [weak self] in
        guard DaemonIntroduction.shared.hasDaemon, let appState = self?.appState else { return 0 }
        return appState.pausedOnQuit.flatMap(\.allAgents).count { $0.status.isAlive && !$0.suspended }
    }

    /// Whether to quit, and whether to ask the next time.
    var confirmStoppingAgents: (Int) -> (quits: Bool, asksAgain: Bool) = { agents in
        let alert = NSAlert()
        alert.messageText = PurePointApplicationDelegate.quitTitle(agents)
        alert.informativeText =
            "While PurePoint is closed, you can’t reach this Mac’s agents from your phone or other computers. "
            + "You can go on with them when you open it again."
        alert.addButton(withTitle: "Quit")
        alert.addButton(withTitle: "Cancel")
        alert.showsSuppressionButton = true
        let quits = alert.runModal() == .alertFirstButtonReturn
        return (quits, alert.suppressionButton?.state != .on)
    }

    static func quitTitle(_ agents: Int) -> String {
        agents == 1 ? "Quit PurePoint and stop 1 agent?" : "Quit PurePoint and stop \(agents) agents?"
    }

    /// Nobody may be there to answer, and a question would hold up the update or the logout.
    var isReplacedOrLoggingOut: () -> Bool = {
        CheckForUpdatesViewModel.shared.isInstalling
            || NSAppleEventManager.shared().currentAppleEvent?.attributeDescriptor(forKeyword: AEKeyword(kAEQuitReason)) != nil
    }

    func applicationWillFinishLaunching(_ notification: Notification) {
        #if DEBUG
        if ChatChromeFixture.current != nil { return }
        #endif
        #if !DEBUG
        // First, for a crash as it starts. Xcode ends a debug build as a crash would.
        if ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] == nil { CrashWatcher.shared.start() }
        #endif
        // Install before launch-time notification responses, independently of window restoration.
        _ = AgentSignalNotifications.shared
        // Before any window or project can ask for the daemon; every daemon start
        // or check awaits this install.
        CLIInstaller.start()
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        #if DEBUG
        if ChatChromeFixture.current != nil || PerfFixture.current != nil { return }
        #endif
        // Tests run inside the app, and must not offer it to this Mac's daemon.
        guard ProcessInfo.processInfo.environment["XCTestConfigurationFilePath"] == nil else { return }
        appUpdates.start()
        #if !DEBUG
        LaunchAtLogin.shared.takeOver()
        #endif
    }

    /// What replacing this app now would lose (C12).
    private func unsavedWork() -> String? {
        MachineUpdatePage.unsaved(
            files: OpenEditors.unsavedCount, recoveryKey: appState?.unsavedRecoveryKey != nil, name: computer)
    }

    private var computer: String { appState?.localMachineName ?? Host.current().localizedName ?? "this Mac" }
}
#endif
