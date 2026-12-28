import CryptoKit
import Foundation
import Testing

@testable import PurePoint

/// PUSH-4.1: what the app and its Notification Service Extension read from a daemon's push.
/// The vector is the daemon's (`crates/pu-engine/src/push/seal_vector.txt`): change both together.
struct PushPayloadTests {
    static let sealed =
        "pp1.pOCSkrZRwni5dyxWn1-puxPZBrRqtoyd-dwrRAn4ogkCAgICAgICAgICAgJyUDjgmqa-m1a9M3e039EJs5vDhl-i1fQUOw"
    static let devicePublic = "E75P6uryBMf9M1j8nAByGIHRdCeBKCJ+xnTzf3/pe20="
    static let device = try! Curve25519.KeyAgreement.PrivateKey(rawRepresentation: Data(repeating: 7, count: 32))

    @Test func givenTheDaemonsVectorShouldOpenItWithTheDeviceKey() {
        #expect(PushKeys.publicKeyBase64(Self.device) == Self.devicePublic)
        let plain = PushSeal.open(Self.sealed, eventID: "e", key: Self.device)
        #expect(plain.map { String(decoding: $0, as: UTF8.self) } == #"{"b":"hi"}"#)
    }

    @Test func givenAnotherEventOrKeyShouldRefuseTheBox() {
        #expect(PushSeal.open(Self.sealed, eventID: "f", key: Self.device) == nil)
        #expect(PushSeal.open(Self.sealed, eventID: "e", key: Curve25519.KeyAgreement.PrivateKey()) == nil)
        #expect(PushSeal.open("pp2." + Self.sealed.dropFirst(4), eventID: "e", key: Self.device) == nil)
        #expect(PushSeal.open("pp1.AAAA", eventID: "e", key: Self.device) == nil)
    }

    @Test func givenAPushShouldReadItsRouteAndPreview() throws {
        let preview = PushPreview(
            title: "builder · purepoint", subtitle: "Question", body: "Ship it?",
            projectRoot: "/code/purepoint", worktreeID: nil)
        let box = try seal(JSONEncoder().encode(preview), to: Self.device.publicKey, eventID: "ev1")
        let userInfo: [AnyHashable: Any] = [
            "aps": ["alert": ["title": "PurePoint", "body": "An agent has a question."]],
            "pp": ["v": 1, "h": "machine-1", "a": "ag-1", "k": "question", "e": "ev1", "s": box] as [String: Any],
        ]
        let route = try #require(PushRoute(userInfo: userInfo))
        #expect(route.hostTag == "machine-1")
        #expect(route.agentID == "ag-1")
        #expect(route.kind == "question")
        #expect(PushSeal.preview(route, key: Self.device) == preview)
    }

    @Test func givenAPushWithoutAPreviewOrFromAnotherVersionShouldStillRouteOrRefuse() {
        let plain = PushRoute(userInfo: ["pp": ["v": 1, "h": "m", "a": "ag", "k": "finished", "e": "x"] as [String: Any]])
        #expect(plain?.sealed == nil)
        #expect(plain.flatMap { PushSeal.preview($0, key: Self.device) } == nil)
        #expect(PushRoute(userInfo: ["pp": ["v": 2, "h": "m", "a": "ag", "k": "finished", "e": "x"] as [String: Any]]) == nil)
        #expect(PushRoute(userInfo: ["aps": [:] as [String: Any]]) == nil)
    }

    @Test func givenARegistrationShouldEncodeWhatTheDaemonReads() throws {
        let device = PushDeviceRegistration(
            deviceID: "dev-12345", label: "iPad", relay: "https://relay.example", ticket: "t",
            previewKey: Self.devicePublic, hostTag: "machine-1", kinds: PushKinds(), previews: true)
        let request = try JSONSerialization.jsonObject(
            with: JSONEncoder().encode(DaemonRequest.pushRegister(device: device))) as? [String: Any]
        #expect(request?["type"] as? String == "push_register")
        let body = request?["device"] as? [String: Any]
        #expect(body?["device_id"] as? String == "dev-12345")
        #expect(body?["preview_key"] as? String == Self.devicePublic)
        #expect(body?["host_tag"] as? String == "machine-1")
        let kinds = body?["kinds"] as? [String: Bool]
        #expect(kinds == ["question": true, "permission": true, "finished": false, "error": false])
        let unregister = try JSONSerialization.jsonObject(
            with: JSONEncoder().encode(DaemonRequest.pushUnregister(deviceId: "dev-12345"))) as? [String: Any]
        #expect(unregister?["type"] as? String == "push_unregister")
        #expect(unregister?["device_id"] as? String == "dev-12345")
    }

    @Test func givenADaemonFromV22OnShouldTakePush() {
        #expect(!DaemonProtocol.supportsPush(21))
        #expect(DaemonProtocol.supportsPush(22))
        #expect(DaemonProtocol.supportsPush(23))
    }

    @Test func givenNoChoicesYetShouldPushQuestionsAndPermissionsOnly() throws {
        let defaults = try #require(UserDefaults(suiteName: "PushPayloadTests-\(UUID().uuidString)"))
        let settings = PushSettings.load(defaults)
        #expect(settings.enabled && !settings.previews && settings.wantsPush)
        #expect(settings.kinds == PushKinds(question: true, permission: true, finished: false, error: false))
        defaults.set(false, forKey: PushSettings.questionKey)
        defaults.set(false, forKey: PushSettings.permissionKey)
        #expect(!PushSettings.load(defaults).wantsPush)
    }

    @Test func givenInfoPlistShouldTakeOnlyASafeRelay() {
        let config = PushConfig.from(
            ["PPPushRelayURL": "https://relay.example/", "PPPushEnvironment": "development", "PPPushKeychainGroup": "G.x"],
            bundleID: "com.example.app")
        #expect(config?.relayString == "https://relay.example")
        #expect(config?.topic == "com.example.app")
        #expect(config?.environment == "development")
        #expect(config?.keychainGroup == "G.x")
        #expect(PushConfig.from(["PPPushRelayURL": "http://relay.example"], bundleID: "a") == nil)
        #expect(PushConfig.from(["PPPushRelayURL": "http://localhost:3000"], bundleID: "a") != nil)
        #expect(PushConfig.from(["PPPushRelayURL": "https://r.example", "PPPushEnvironment": "x"], bundleID: "a") == nil)
        #expect(PushConfig.from([:], bundleID: "a") == nil)
    }

    @Test func givenTheRelaysAnswerShouldTakeItsTicketOrSayWhy() throws {
        let config = try #require(PushConfig.from(["PPPushRelayURL": "https://relay.example"], bundleID: "a.b"))
        let request = try PushRelay.registerRequest(config, token: Data([0xAB, 0x01]))
        #expect(request.url?.absoluteString == "https://relay.example/v1/register")
        let body = try JSONSerialization.jsonObject(with: request.httpBody ?? Data()) as? [String: String]
        #expect(body?["apnsToken"] == "ab01")
        #expect(body?["topic"] == "a.b")
        // Tests are a debug build; the relay knows its environment only by this name.
        #expect(body?["environment"] == "development")
        #expect(try PushRelay.ticket(from: Data(#"{"ticket":"T"}"#.utf8), status: 200) == "T")
        #expect(throws: PushRelay.Failure.rejected(status: 400, error: "unknown_topic")) {
            try PushRelay.ticket(from: Data(#"{"error":"unknown_topic"}"#.utf8), status: 400)
        }
        #expect(throws: PushRelay.Failure.malformed) { try PushRelay.ticket(from: Data("{}".utf8), status: 200) }
    }

    /// The daemon's sealing, written out with CryptoKit, for building pushes in tests.
    private func seal(_ plaintext: Data, to device: Curve25519.KeyAgreement.PublicKey, eventID: String) throws -> String {
        let ephemeral = Curve25519.KeyAgreement.PrivateKey()
        let shared = try ephemeral.sharedSecretFromKeyAgreement(with: device)
        let key = shared.hkdfDerivedSymmetricKey(
            using: SHA256.self, salt: ephemeral.publicKey.rawRepresentation + device.rawRepresentation,
            sharedInfo: PushSeal.info, outputByteCount: 32)
        let box = try ChaChaPoly.seal(plaintext, using: key, authenticating: Data(eventID.utf8))
        let raw = ephemeral.publicKey.rawRepresentation + box.nonce.withUnsafeBytes { Data($0) } + box.ciphertext + box.tag
        return "pp1." + raw.base64EncodedString().replacingOccurrences(of: "+", with: "-")
            .replacingOccurrences(of: "/", with: "_").replacingOccurrences(of: "=", with: "")
    }
}
