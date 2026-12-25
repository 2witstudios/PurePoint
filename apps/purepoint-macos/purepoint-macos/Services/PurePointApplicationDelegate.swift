#if os(macOS)
import AppKit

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

    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard appState?.unsavedRecoveryKey != nil, !confirmLosingRecoveryKey() else { return .terminateNow }
        return .terminateCancel
    }

    func applicationWillFinishLaunching(_ notification: Notification) {
        #if DEBUG
        if ChatChromeFixture.current != nil { return }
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
    }

    /// What replacing this app now would lose (C12).
    private func unsavedWork() -> String? {
        MachineUpdatePage.unsaved(
            files: OpenEditors.unsavedCount, recoveryKey: appState?.unsavedRecoveryKey != nil, name: computer)
    }

    private var computer: String { appState?.localMachineName ?? Host.current().localizedName ?? "this Mac" }
}
#endif
