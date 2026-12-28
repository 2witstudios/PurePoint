import CryptoKit
import Foundation

/// Standalone proof for the shared push sources (run by check-push.sh in CI, no Xcode build):
/// the app opens what the daemon seals, and reads what the daemon sends.
@main
struct PushChecks {
    static func main() throws {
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
        print("push checks passed")
    }

    static func check(_ condition: Bool, _ name: String) {
        guard condition else {
            FileHandle.standardError.write(Data("FAIL: \(name)\n".utf8))
            exit(1)
        }
    }
}
