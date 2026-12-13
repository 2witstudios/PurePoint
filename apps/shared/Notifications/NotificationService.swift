#if os(iOS) && PUREPOINT_PUSH_EXTENSION
import UserNotifications

/// The Notification Service Extension's entry point (PUSH-4.1). A PurePoint push arrives with a
/// generic alert ("An agent needs you"); when it carries a sealed preview this opens it with the
/// device's key from the shared Keychain group and shows the agent, project and question
/// instead. Anything it cannot open is delivered unchanged.
///
/// The extension target compiles this file with `PUREPOINT_PUSH_EXTENSION` set, together with
/// `PushPayload.swift` and `PushKeys.swift`, and names the Keychain group in its Info.plist
/// (`PPPushKeychainGroup`), the same group as the app.
nonisolated final class NotificationService: UNNotificationServiceExtension {
    private var handler: ((UNNotificationContent) -> Void)?
    private var fallback: UNNotificationContent?

    override func didReceive(
        _ request: UNNotificationRequest, withContentHandler contentHandler: @escaping (UNNotificationContent) -> Void
    ) {
        handler = contentHandler
        fallback = request.content
        contentHandler(Self.decorate(request.content, group: Bundle.main.object(forInfoDictionaryKey: "PPPushKeychainGroup") as? String))
        handler = nil
    }

    override func serviceExtensionTimeWillExpire() {
        if let handler, let fallback { handler(fallback) }
        handler = nil
    }

    static func decorate(_ content: UNNotificationContent, group: String?) -> UNNotificationContent {
        guard let route = PushRoute(userInfo: content.userInfo),
            let key = PushKeys.existingKey(accessGroup: group),
            let preview = PushSeal.preview(route, key: key),
            let mutable = content.mutableCopy() as? UNMutableNotificationContent
        else { return content }
        mutable.title = preview.title
        mutable.subtitle = preview.subtitle
        mutable.body = preview.body
        mutable.threadIdentifier = "\(route.hostTag):\(route.agentID)"
        return mutable
    }
}
#endif
