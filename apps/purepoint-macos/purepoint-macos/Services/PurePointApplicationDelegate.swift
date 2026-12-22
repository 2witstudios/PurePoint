#if os(macOS)
import AppKit

/// What must happen before the first window exists.
@MainActor final class PurePointApplicationDelegate: NSObject, NSApplicationDelegate {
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
