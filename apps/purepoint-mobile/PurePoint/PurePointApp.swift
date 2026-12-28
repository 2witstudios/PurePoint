import SwiftUI
import OSLog

// Static markers only: no endpoint, credential, message, or device details.
enum LaunchLog {
    static let logger = Logger(subsystem: "PurePoint", category: "Launch")
}
@main struct PurePointApp: App {
    @UIApplicationDelegateAdaptor(PhonePushAppDelegate.self) private var pushDelegate
    init() {
        LaunchLog.logger.notice("SwiftUI App initialized")
        PointGuardCleanup.run()
    }
    var body: some Scene {
        WindowGroup {
            root.tint(Theme.accentText).preferredColorScheme(.dark)
                // The iPhone has no tree-sitter grammars; fenced code uses the shared regex highlighter.
                .environment(\.chatCodeHighlighter, .regex)
        }
    }

    @ViewBuilder private var root: some View {
        #if DEBUG
        let environment = ProcessInfo.processInfo.environment
        if let mode = environment["PUREPOINT_MANAGED_CHAT_FIXTURE"], ["fresh", "active", "view", "inventory-gap", "actions", "locations", "home", "terminal"].contains(mode),
           let session = environment["PUREPOINT_MANAGED_CHAT_SESSION"].flatMap(UUID.init(uuidString:)) {
            ManagedChatAcceptanceFixture(
                mode: mode, width: environment["PUREPOINT_MANAGED_CHAT_WIDTH"] == "320" ? 320 : nil, session: session)
        } else {
            PhoneRootView()
        }
        #else
        PhoneRootView()
        #endif
    }
}
