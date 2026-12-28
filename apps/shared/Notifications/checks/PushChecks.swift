import CryptoKit
import Foundation

/// Standalone proof for the shared push sources (run by check-push.sh in CI, no Xcode build):
/// the app opens what the daemon seals, and reads what the daemon sends.
@main
struct PushChecks {
    static func main() async throws {
        let args = CommandLine.arguments
        let sealed = try String(contentsOfFile: args[1], encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
        let publicKey = try String(contentsOfFile: args[2], encoding: .utf8).trimmingCharacters(in: .whitespacesAndNewlines)
        // The daemon's test device secret is 32 bytes of 7 (crates/pu-engine/src/push/seal.rs).
        let device = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: Data(repeating: 7, count: 32))
        check(PushKeys.publicKeyBase64(device) == publicKey, "device public key matches the daemon's vector")
        let plain = PushSeal.open(sealed, eventID: "e", key: device)
        check(plain.map { String(decoding: $0, as: UTF8.self) } == #"{"b":"hi"}"#, "opens the daemon's sealed vector")
        check(PushSeal.open(sealed, eventID: "f", key: device) == nil, "refuses the box under another event")
        check(PushSeal.open(sealed, eventID: "e", key: Curve25519.KeyAgreement.PrivateKey()) == nil,
            "refuses the box under another key")
        let route = PushRoute(userInfo: ["pp": ["v": 1, "h": "m", "a": "ag", "k": "question", "e": "e", "s": sealed] as [String: Any]])
        check(route?.agentID == "ag" && route?.sealed == sealed, "reads the route a daemon sends")
        check(PushRoute(userInfo: ["pp": ["v": 2, "h": "m", "a": "ag", "k": "question", "e": "e"] as [String: Any]]) == nil,
            "ignores another payload version")
        let registration = PushDeviceRegistration(
            deviceID: "dev-12345", label: "iPad", relay: "https://relay.example", ticket: "t", previewKey: publicKey,
            hostTag: "m", kinds: PushKinds(), previews: true)
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        let json = String(decoding: try encoder.encode(registration), as: UTF8.self)
        check(json.contains(#""device_id":"dev-12345""#) && json.contains(#""preview_key""#)
            && json.contains(#""kinds":{"error":false,"finished":false,"permission":true,"question":true}"#),
            "encodes the registration the daemon reads")
        check(PushConfig.from(["PPPushRelayURL": "http://relay.example"], bundleID: "a") == nil, "refuses a plain-http relay")
        check(PushConfig.from(["PPPushRelayURL": ""], bundleID: "a") == nil, "has no push in a build that names no relay")
        // The relay takes these two names and no other (services/push-relay/lib/apns.js, HOSTS).
        for (name, taken) in [("development", true), ("production", true), ("sandbox", false)] {
            let config = PushConfig.from(["PPPushRelayURL": "https://relay.example", "PPPushEnvironment": name], bundleID: "a")
            check((config?.environment == name) == taken, "takes only the relay's environment names: \(name)")
        }
        await tickets()
        print("push checks passed")
    }

    /// A relay that counts how often it is asked, and can be away.
    private final class Relay {
        var asked = 0
        var isAway = false
        func register(_ config: PushConfig, _ token: Data) async throws -> String {
            asked += 1
            let number = asked
            await Task.yield()
            if isAway { throw PushRelay.Failure.rejected(status: 503, error: nil) }
            return "\(config.relay.host ?? "")-\(PushRelay.hex(token))-\(number)"
        }
    }

    static func tickets() async {
        let suite = "push-checks-\(UUID().uuidString)"
        guard let defaults = UserDefaults(suiteName: suite) else { return check(false, "has settings of its own") }
        defer { defaults.removePersistentDomain(forName: suite) }
        let relay = Relay()
        func config(_ host: String) -> PushConfig {
            PushConfig(relay: URL(string: "https://\(host)")!, topic: "t", environment: "development", keychainGroup: nil)
        }
        func launch(retryAfter: TimeInterval = 0) -> PushTickets {
            PushTickets(defaults: defaults, retryAfter: retryAfter) { try await relay.register($0, $1) }
        }
        let token = Data([1])

        let first = launch()
        async let one = first.ticket(for: token, config: config("a"))
        async let other = first.ticket(for: token, config: config("a"))
        let both = await [one, other]
        check(both == ["a-01-1", "a-01-1"], "asks the relay once for two machines at once")
        check(await first.ticket(for: token, config: config("a")) == "a-01-1", "keeps the ticket for this launch")
        check(await launch().ticket(for: token, config: config("a")) == "a-01-2", "gets a new ticket at the next launch")

        relay.isAway = true
        let away = launch()
        check(await away.ticket(for: token, config: config("a")) == "a-01-2", "uses the last ticket while the relay is away")
        check(await launch().ticket(for: token, config: config("b")) == nil, "uses no ticket of another relay")
        check(await launch().ticket(for: Data([2]), config: config("a")) == nil, "uses no ticket for another token")
        relay.isAway = false
        let before = relay.asked
        check(await away.ticket(for: token, config: config("a")) == "a-01-\(before + 1)", "renews it once the relay is back")

        relay.isAway = true
        let patient = launch(retryAfter: 60)
        _ = await patient.ticket(for: token, config: config("a"))
        let asked = relay.asked
        check(await patient.ticket(for: token, config: config("a")) != nil && relay.asked == asked, "waits before it asks again")
        relay.isAway = false
        check(await patient.ticket(for: token, config: config("b")) == "b-01-\(asked + 1)", "asks another relay at once")
    }

    static func check(_ condition: Bool, _ name: String) {
        guard condition else {
            FileHandle.standardError.write(Data("FAIL: \(name)\n".utf8))
            exit(1)
        }
    }
}
