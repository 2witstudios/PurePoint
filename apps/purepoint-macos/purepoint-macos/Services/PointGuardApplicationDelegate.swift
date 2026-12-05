#if os(macOS)
import AppKit

/// Quit and update wait for the exact owned runtime; busy work needs a deliberate choice.
@MainActor final class PointGuardApplicationDelegate: NSObject, NSApplicationDelegate {
    weak var pointGuardService: PointGuardServiceModel?
    private var terminationPending = false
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
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        guard let service = pointGuardService else { return .terminateNow }
        guard !terminationPending else { return .terminateLater }
        terminationPending = true
        Task {
            var mayTerminate = false
            defer {
                terminationPending = false
                sender.reply(toApplicationShouldTerminate: mayTerminate)
            }
            do {
                try await service.stop()
                mayTerminate = true
            } catch {
                service.error = error.localizedDescription
                let alert = NSAlert()
                alert.alertStyle = .warning
                alert.messageText = "Point Guard is still running"
                alert.informativeText = "\(error.localizedDescription)\n\nStop Point Guard and Quit ends the current Point Guard run. Your saved conversation and drafts remain available; uncertain prompts will not be resent. Quit and updates wait until the owned runtime exits."
                alert.addButton(withTitle: "Cancel")
                alert.addButton(withTitle: "Stop Point Guard and Quit")
                guard alert.runModal() == .alertSecondButtonReturn else { return }
                do {
                    try await service.stopOwnedForQuit()
                    mayTerminate = true
                } catch {
                    service.error = error.localizedDescription
                    let failure = NSAlert()
                    failure.alertStyle = .warning
                    failure.messageText = "Quit is paused"
                    failure.informativeText = error.localizedDescription
                    failure.addButton(withTitle: "Keep App Open")
                    failure.runModal()
                }
            }
        }
        return .terminateLater
    }
}
#endif
