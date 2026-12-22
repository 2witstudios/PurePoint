import Foundation

/// Which events a device wants pushed. Mirrors `PushKinds` in `crates/pu-core/src/protocol/push.rs`.
nonisolated struct PushKinds: Codable, Equatable, Sendable {
    var question = true
    var permission = true
    var finished = false
    var error = false
}

/// What a daemon stores for one device (`PushDeviceRegistration` in pu-core).
nonisolated struct PushDeviceRegistration: Codable, Equatable, Sendable {
    let deviceID: String
    let label: String
    let relay: String
    let ticket: String
    let previewKey: String
    let hostTag: String
    let kinds: PushKinds
    let previews: Bool

    enum CodingKeys: String, CodingKey {
        case deviceID = "device_id", label, relay, ticket, previewKey = "preview_key"
        case hostTag = "host_tag", kinds, previews
    }

    /// The `device_id` a phone or tablet registers as with every machine of its mesh (C2.1, V3.1:
    /// `principal.rs` `device_push_id`): one device to each, whichever session it registers through.
    static func deviceID(member: String) -> String { "device-" + member }
}

/// The person's push choices, kept in UserDefaults beside the other `PP_` settings.
/// Questions and permission requests are on by default; finished turns and errors are opt-in.
nonisolated struct PushSettings: Equatable, Sendable {
    static let enabledKey = "PP_push_enabled"
    static let questionKey = "PP_push_question"
    static let permissionKey = "PP_push_permission"
    static let finishedKey = "PP_push_finished"
    static let errorKey = "PP_push_error"
    static let previewsKey = "PP_push_previews"
    static let deviceIDKey = "PP_push_device_id"

    var enabled: Bool
    var kinds: PushKinds
    var previews: Bool

    static func load(_ defaults: UserDefaults = .standard) -> PushSettings {
        func flag(_ key: String, _ fallback: Bool) -> Bool {
            defaults.object(forKey: key) == nil ? fallback : defaults.bool(forKey: key)
        }
        return PushSettings(
            enabled: flag(enabledKey, true),
            kinds: PushKinds(
                question: flag(questionKey, true), permission: flag(permissionKey, true),
                finished: flag(finishedKey, false), error: flag(errorKey, false)),
            previews: flag(previewsKey, true))
    }

    /// Whether any daemon should keep this device: on, with at least one kind chosen.
    var wantsPush: Bool { enabled && (kinds.question || kinds.permission || kinds.finished || kinds.error) }

    /// This install's stable id, made on first use. The daemon keys devices by it, so
    /// re-registering replaces rather than duplicates.
    static func deviceID(_ defaults: UserDefaults = .standard) -> String {
        if let existing = defaults.string(forKey: deviceIDKey), !existing.isEmpty { return existing }
        let id = UUID().uuidString.lowercased()
        defaults.set(id, forKey: deviceIDKey)
        return id
    }
}

/// Where this build sends pushes from, read from Info.plist so the Apple and Vercel setup
/// stays out of the source: `PPPushRelayURL` (https), `PPPushEnvironment` (`sandbox` or
/// `production`) and `PPPushKeychainGroup` (shared with the Notification Service Extension).
nonisolated struct PushConfig: Equatable, Sendable {
    let relay: URL
    let topic: String
    let environment: String
    let keychainGroup: String?

    static func from(_ info: [String: Any], bundleID: String) -> PushConfig? {
        guard let raw = info["PPPushRelayURL"] as? String, let relay = URL(string: raw),
            relay.scheme == "https" || isLoopback(relay)
        else { return nil }
        #if DEBUG
            let fallback = "sandbox"
        #else
            let fallback = "production"
        #endif
        let environment = (info["PPPushEnvironment"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? fallback
        guard environment == "sandbox" || environment == "production" else { return nil }
        let group = (info["PPPushKeychainGroup"] as? String).flatMap { $0.isEmpty ? nil : $0 }
        return PushConfig(relay: relay, topic: bundleID, environment: environment, keychainGroup: group)
    }

    static var main: PushConfig? {
        guard let bundleID = Bundle.main.bundleIdentifier else { return nil }
        return from(Bundle.main.infoDictionary ?? [:], bundleID: bundleID)
    }

    private static func isLoopback(_ url: URL) -> Bool {
        url.scheme == "http" && ["localhost", "127.0.0.1", "::1"].contains(url.host ?? "")
    }

    /// The relay base as daemons take it, without a trailing slash.
    var relayString: String {
        var text = relay.absoluteString
        while text.hasSuffix("/") { text.removeLast() }
        return text
    }
}

/// The relay's one call a device makes: trade an APNs token for a sealed ticket that daemons
/// present when they send. The ticket is opaque here.
nonisolated enum PushRelay {
    enum Failure: Error, Equatable {
        case rejected(status: Int, error: String?)
        case malformed
    }

    static func hex(_ token: Data) -> String {
        token.map { String(format: "%02x", $0) }.joined()
    }

    static func registerRequest(_ config: PushConfig, token: Data) throws -> URLRequest {
        var request = URLRequest(url: URL(string: config.relayString + "/v1/register")!)
        request.httpMethod = "POST"
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.timeoutInterval = 15
        request.httpBody = try JSONSerialization.data(withJSONObject: [
            "apnsToken": hex(token), "topic": config.topic, "environment": config.environment,
        ])
        return request
    }

    static func ticket(from data: Data, status: Int) throws -> String {
        let body = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
        guard status == 200 else { throw Failure.rejected(status: status, error: body?["error"] as? String) }
        guard let ticket = body?["ticket"] as? String, !ticket.isEmpty else { throw Failure.malformed }
        return ticket
    }

    static func register(_ config: PushConfig, token: Data, session: URLSession = .shared) async throws -> String {
        let (data, response) = try await session.data(for: registerRequest(config, token: token))
        return try ticket(from: data, status: (response as? HTTPURLResponse)?.statusCode ?? 0)
    }
}
