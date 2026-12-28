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
/// Questions and permission requests are on by default. Finished turns and errors are opt-in, and so
/// are previews: a command that waits for permission can hold a secret.
nonisolated struct PushSettings: Equatable, Sendable {
    static let enabledKey = "PP_push_enabled"
    static let questionKey = "PP_push_question"
    static let permissionKey = "PP_push_permission"
    static let finishedKey = "PP_push_finished"
    static let errorKey = "PP_push_error"
    static let previewsKey = "PP_push_previews"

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
            previews: flag(previewsKey, false))
    }

    /// Under the switches. It names all that the relay and Apple can read (`push/events.rs`).
    static let explanation =
        "Each computer sends these through the PurePoint relay. Previews show the agent, its project and the question or command. They're encrypted for this device, and off at first. The relay and Apple always see the kind of event, the IDs of the agent and the computer, and the time. The relay also sees the computer's network address."

    /// Whether any daemon should keep this device: on, with at least one kind chosen.
    var wantsPush: Bool { enabled && (kinds.question || kinds.permission || kinds.finished || kinds.error) }
}

/// Where this build sends pushes from, read from Info.plist so the Apple and Vercel setup
/// stays out of the source: `PPPushRelayURL` (https), `PPPushEnvironment` (`development` or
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
            let fallback = "development"
        #else
            let fallback = "production"
        #endif
        let environment = (info["PPPushEnvironment"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? fallback
        guard environment == "development" || environment == "production" else { return nil }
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

/// The relay's ticket for this device. Each launch asks for a new one, since the relay may have
/// changed its secret, and the saved one then opens nothing.
@MainActor final class PushTickets {
    typealias Register = @Sendable (PushConfig, Data) async throws -> String

    private static let ticketKey = "PP_push_ticket"
    private static let tokenKey = "PP_push_ticket_token"
    private static let relayKey = "PP_push_ticket_relay"

    /// What a ticket is good for: one token, at one relay.
    private struct Purpose: Equatable {
        let token: String
        let relay: String
    }

    private let defaults: UserDefaults
    /// Seconds to wait before the relay is asked again.
    private let retryAfter: TimeInterval
    private let register: Register
    private var renewed: Purpose?
    private var tried: (purpose: Purpose, at: Date)?
    private var asking: (purpose: Purpose, answer: Task<String?, Never>)?

    init(
        defaults: UserDefaults, retryAfter: TimeInterval = 0,
        register: @escaping Register = { try await PushRelay.register($0, token: $1) }
    ) {
        self.defaults = defaults
        self.retryAfter = retryAfter
        self.register = register
    }

    /// The saved ticket stands in while the relay can't be reached, if it is for this token and relay.
    func ticket(for token: Data, config: PushConfig) async -> String? {
        let purpose = Purpose(token: PushRelay.hex(token), relay: config.relayString)
        if renewed == purpose { return saved(purpose) }
        if let asking, asking.purpose == purpose { return await asking.answer.value ?? saved(purpose) }
        if let tried, tried.purpose == purpose, tried.at.timeIntervalSinceNow > -retryAfter { return saved(purpose) }
        tried = (purpose, Date())
        let answer = Task { [register] in try? await register(config, token) }
        asking = (purpose, answer)
        let ticket = await answer.value
        // A newer token may have been asked for meanwhile.
        guard asking?.purpose == purpose else { return ticket }
        asking = nil
        guard let ticket else { return saved(purpose) }
        defaults.set(ticket, forKey: Self.ticketKey)
        defaults.set(purpose.token, forKey: Self.tokenKey)
        defaults.set(purpose.relay, forKey: Self.relayKey)
        renewed = purpose
        return ticket
    }

    private func saved(_ purpose: Purpose) -> String? {
        guard defaults.string(forKey: Self.tokenKey) == purpose.token,
            defaults.string(forKey: Self.relayKey) == purpose.relay
        else { return nil }
        return defaults.string(forKey: Self.ticketKey)
    }
}
