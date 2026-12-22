#if os(macOS)
import AppKit

/// What must happen before the first window exists.
@MainActor final class PurePointApplicationDelegate: NSObject, NSApplicationDelegate {
    weak var appState: AppState?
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
}
#endif
