import XCTest
import Security
import SwiftUI
import UIKit
@testable import PurePoint
final class ChatDomainTests: XCTestCase {
    func testGivenSavedTrustShouldSurviveKeychainReadAndAtomicCredentialUpdate() throws {
        let endpoint = "wss://fixture-" + UUID().uuidString.lowercased() + ".ts.net/v1"
        // Synthetic unique account only; never touch owner endpoints or legacy trust.
        defer { SecItemDelete([kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "PiMobile.TrustedHost.v1", kSecAttrAccount as String: endpoint] as CFDictionary) }
        let host = UUID().uuidString; let device = UUID().uuidString
        let first = TrustedHost(version: 1, endpoint: endpoint, hostId: host, certificateSHA256: String(repeating: "a", count: 64), deviceId: device, clientId: device, credential: String(repeating: "b", count: 43))
        try PairingSecret.saveTrust(first)
        XCTAssertEqual(try PairingSecret.readTrust(endpoint: endpoint)?.credential, first.credential)
        let updated = TrustedHost(version: 1, endpoint: endpoint, hostId: host, certificateSHA256: first.certificateSHA256, deviceId: device, clientId: device, credential: String(repeating: "c", count: 43))
        try PairingSecret.saveTrust(updated)
        XCTAssertEqual(try PairingSecret.readTrust(endpoint: endpoint)?.credential, updated.credential)
        let invalid = TrustedHost(version: 99, endpoint: endpoint, hostId: host, certificateSHA256: first.certificateSHA256, deviceId: device, clientId: device, credential: String(repeating: "d", count: 43))
        XCTAssertThrowsError(try PairingSecret.saveTrust(invalid))
        XCTAssertEqual(try PairingSecret.readTrust(endpoint: endpoint)?.credential, updated.credential)
    }
    @MainActor func testGivenInterruptedTrustReplacementShouldQuarantineUntilRollbackOrAcceptance() async throws {
        let endpoint = "wss://fixture-" + UUID().uuidString.lowercased() + ".ts.net/v1"
        defer { try? PairingSecret.removeTrust(endpoint: endpoint); try? PairingSecret.finishTrustChange(endpoint: endpoint) }
        let host = UUID().uuidString; let device = UUID().uuidString
        let first = TrustedHost(version: 1, endpoint: endpoint, hostId: host, certificateSHA256: String(repeating: "a", count: 64), deviceId: device, clientId: device, credential: String(repeating: "b", count: 43))
        let updated = TrustedHost(version: 1, endpoint: endpoint, hostId: host, certificateSHA256: first.certificateSHA256, deviceId: device, clientId: device, credential: String(repeating: "c", count: 43))
        try PairingSecret.saveTrust(first)
        let writer = PairingTrustWriter(save: { try PairingSecret.saveTrust($0) }, load: { try PairingSecret.readTrust(endpoint: $0) }, remove: { try PairingSecret.removeTrust(endpoint: $0) }, begin: { try PairingSecret.beginTrustChange(endpoint: $0) }, finish: { try PairingSecret.finishTrustChange(endpoint: $0) }, backup: { try PairingSecret.backupTrust(endpoint: $0) })
        writer.advance(to: 1); try await writer.commit(updated, generation: 1)
        XCTAssertThrowsError(try PairingSecret.readTrust(endpoint: endpoint), "Unaccepted replacement must not release a credential")
        writer.advance(to: 2); await writer.drain()
        XCTAssertEqual(try PairingSecret.readTrust(endpoint: endpoint)?.credential, first.credential, "Cancellation restores original trust")
        try PairingSecret.beginTrustChange(endpoint: endpoint); try PairingSecret.saveTrust(updated)
        XCTAssertThrowsError(try PairingSecret.readTrust(endpoint: endpoint), "An interrupted process leaves a durable quarantine")
        try await writer.commit(first, generation: 2); writer.advance(to: 3); await writer.drain()
        XCTAssertThrowsError(try PairingSecret.readTrust(endpoint: endpoint), "Canceled re-pair must preserve preexisting quarantine")
        try await writer.commit(first, generation: 3); XCTAssertTrue(writer.accept(generation: 3)); await writer.drain()
        XCTAssertEqual(try PairingSecret.readTrust(endpoint: endpoint)?.credential, first.credential, "Deliberate accepted re-pair can finalize quarantined trust")
        let corrupt = Data("unknown or corrupt previous trust".utf8)
        let identity: [String: Any] = [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "PiMobile.TrustedHost.v1", kSecAttrAccount as String: endpoint]
        XCTAssertEqual(SecItemUpdate(identity as CFDictionary, [kSecValueData as String: corrupt] as CFDictionary), errSecSuccess)
        writer.advance(to: 4); try await writer.commit(updated, generation: 4); writer.advance(to: 5); await writer.drain()
        var query = identity; query[kSecReturnData as String] = true; var restored: CFTypeRef?
        XCTAssertEqual(SecItemCopyMatching(query as CFDictionary, &restored), errSecSuccess)
        XCTAssertEqual(restored as? Data, corrupt, "Canceled repair preserves exact opaque previous bytes")
        XCTAssertThrowsError(try PairingSecret.readTrust(endpoint: endpoint), "Corrupt old bytes never authorize a connection")
        try await writer.commit(updated, generation: 5); XCTAssertTrue(writer.accept(generation: 5)); await writer.drain()
        XCTAssertEqual(try PairingSecret.readTrust(endpoint: endpoint)?.credential, updated.credential, "Deliberate repair must not require decoding old bytes")
    }

    func testGivenRepeatedFailuresShouldBoundReconnectAndResetOnNetworkChange() {
        var budget = ReconnectBudget()
        XCTAssertEqual((0..<5).compactMap { _ in budget.nextDelay() }, [1,2,4,8,16])
        XCTAssertNil(budget.nextDelay()); budget.reset(); XCTAssertEqual(budget.nextDelay(), 1)
    }

    @MainActor func testGivenExplicitDisconnectShouldStayDisconnectedOnForegroundWithSavedEndpoint() {
        let suite = "connection-check-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set("wss://100.100.1.2:8787/v1", forKey: "pi.endpoint")
        let model = ChatModel(defaults: defaults, trustLoader: { _ in nil })
        model.disconnect()
        model.setForeground(false)
        model.setForeground(true)
        XCTAssertFalse(model.connected)
        XCTAssertFalse(model.connectionStatus.contains("Connecting"))
    }

    @MainActor func testGivenConnectionIntentShouldReconnectOnForeground() {
        let suite = "connection-check-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set("wss://100.100.1.2:8787/v1", forKey: "pi.endpoint")
        let model = ChatModel(defaults: defaults, trustLoader: { _ in nil })
        model.connect()
        model.setForeground(false)
        model.setForeground(true)
        XCTAssertEqual(model.connectionStatus, "Connecting to your computer…")
        model.disconnect()
    }

    func testGivenAttachedFilesShouldComposeNativeImagesAndReadableTextWithinBudgets() throws {
        let file = ComposerAttachment(id: "file", name: "notes.txt", mimeType: "text/plain", data: Data("Project notes".utf8))
        let photo = ComposerAttachment(id: "photo", name: "photo.jpg", mimeType: "image/jpeg", data: Data([255,216,255,1]))
        let content = try ComposerPayload.make(text: "Read these", attachments: [file,photo])
        XCTAssertTrue(content.message.contains("Project notes"))
        XCTAssertTrue(content.message.contains("notes.txt"))
        XCTAssertEqual(content.images.count, 1)
        XCTAssertEqual(content.images[0]["data"], photo.data.base64EncodedString())
        XCTAssertThrowsError(try ComposerPayload.make(text: "", attachments: Array(repeating: photo, count: 5)))
        XCTAssertThrowsError(try ComposerPayload.make(text: String(repeating: "x", count: 65537), attachments: []))
        let saved = Submission(id: "one", text: "Draft", sessionId: "session", status: "Delivery uncertain", recoverable: true, attachments: [photo])
        let recovered = try JSONDecoder().decode(Submission.self, from: JSONEncoder().encode(saved))
        XCTAssertEqual(recovered.attachments?.first?.data, photo.data)
    }
    func testGivenNativeAndLiveToolsShouldGroupOnceWithoutBlankAssistantRows() {
        let messages = [
            ChatMessage(id: "toolResult-1-call-a", role: "toolResult", text: "Read output", activity: "read"),
            ChatMessage(id: "assistant-2", role: "assistant", text: " "),
            ChatMessage(id: "toolResult-3-call-b", role: "toolResult", text: "Shell output", activity: "bash")
        ]
        let live = [ToolActivity(id: "call-a", name: "read", state: "finished", text: "Read output"), ToolActivity(id: "call-b", name: "bash", state: "finished", text: "Shell output"), ToolActivity(id: "call-c", name: "read", state: "running", text: "Working")]
        let rows = TranscriptRows.make(messages: messages, tools: live)
        XCTAssertEqual(rows.count, 1)
        guard let first = rows.first, case .activity(let tools) = first else { return XCTFail("Expected one activity group") }
        XCTAssertEqual(tools.map(\.id), ["call-a", "call-b", "call-c"])
        XCTAssertEqual(tools.last?.state, "running")
    }
    func testGivenProseBetweenToolsShouldPreserveConversationOrderAndErrors() {
        let rows = TranscriptRows.make(messages: [
            ChatMessage(id: "first", role: "toolResult", text: "Output", activity: "read"),
            ChatMessage(id: "explanation", role: "assistant", text: "What I found"),
            ChatMessage(id: "second", role: "toolResult", text: "", activity: "bash", error: "Permission denied"),
            ChatMessage(id: "error", role: "assistant", text: "", error: "Provider failed")
        ], tools: [])
        XCTAssertEqual(rows.count, 4)
        guard case .activity(let failed) = rows[2] else { return XCTFail("Expected tool group after prose") }
        XCTAssertEqual(failed[0].state, "failed")
        XCTAssertTrue(failed[0].text.contains("Permission denied"))
        XCTAssertEqual(rows[3].id, "message:error")
    }
    func testGivenPairingQRShouldAcceptNativePayloadAndRejectUnsafeOrUnsupportedCodes() {
        let payload = "{\"type\":\"pi-mobile-pairing\",\"version\":1,\"endpoint\":\"wss://100.94.14.74:8787/v1\",\"hostId\":\"550e8400-e29b-41d4-a716-446655440000\",\"certificateSHA256\":\"" + String(repeating: "a", count: 64) + "\",\"enrollmentToken\":\"" + String(repeating: "b", count: 43) + "\",\"expiresAt\":" + String(Int64(Date().timeIntervalSince1970 * 1000) + 120000) + "}"
        XCTAssertEqual(PairingCode.parse(payload)?.endpoint, "wss://100.94.14.74:8787/v1")
        XCTAssertNil(PairingCode.parse(payload.replacingOccurrences(of: "100.94.14.74", with: "example.com")))
        XCTAssertNil(PairingCode.parse(payload.replacingOccurrences(of: "\"version\":1", with: "\"version\":2")))
        XCTAssertNil(PairingCode.parse(payload.replacingOccurrences(of: String(repeating: "b", count: 43), with: "short")))
        XCTAssertNil(PairingCode.parse(String(repeating: "x", count: 8193)))
        XCTAssertNil(PairingCode.parse("https://example.com"))
    }
    func testGivenLaterTypingShouldPreserveItWhenRestoringSubmission() {
        var draft = DraftState(text: "First instruction")
        let submitted = draft.takeSubmission()
        draft.text = "A later thought"
        draft.restore(submitted)
        XCTAssertEqual(draft.text, "A later thought\n\nFirst instruction")
    }
    func testGivenRepeatedSnapshotShouldRejectOlderRevision() {
        var cursor = SnapshotCursor()
        XCTAssertTrue(cursor.accept(epoch: "one", revision: 5))
        XCTAssertFalse(cursor.accept(epoch: "one", revision: 4))
        XCTAssertFalse(cursor.accept(epoch: "one", revision: 5))
        XCTAssertTrue(cursor.accept(epoch: "two", revision: 1))
    }
    func testGivenFencedCodeShouldKeepCodeSeparateAndCopyable() {
        let blocks = MarkdownBlocks.split("Hello\n```swift\nlet x = 1\n```\nGoodbye")
        XCTAssertEqual(blocks.count, 3)
        XCTAssertEqual(blocks[1], .code(language: "swift", text: "let x = 1"))
        XCTAssertEqual(MarkdownBlocks.split("```\npartial").last, .code(language: "", text: "partial"))
    }
    func testGivenNumericLookingPublicHostnameShouldRejectManualAndQRPairing() {
        for host in ["100.64.1.2.attacker.example", "100.attacker.64.1.2", "100..64.1.2", "100.064.1.2", "100.63.1.2", "100.128.1.2", "100.64.1.256"] {
            XCTAssertNil(ConnectionAddress.url("ws://" + host + "/v1"))
            let qr = "{\"type\":\"pi-mobile-pairing\",\"version\":1,\"endpoint\":\"ws://" + host + "/v1\",\"secret\":\"fixture-pairing-secret-0123456789abcdef\"}"
            XCTAssertNil(PairingCode.parse(qr))
        }
        XCTAssertNotNil(ConnectionAddress.url("ws://100.64.0.1/v1"))
        XCTAssertNotNil(ConnectionAddress.url("ws://100.127.255.254/v1"))
    }
    func testGivenUnsafeEndpointShouldRejectPublicAndWildcardHosts() {
        XCTAssertNotNil(ConnectionAddress.url("ws://100.100.1.2:8787/v1"))
        XCTAssertNotNil(ConnectionAddress.url("wss://mac.example.ts.net/v1"))
        XCTAssertNil(ConnectionAddress.url("ws://0.0.0.0:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("ws://example.com/v1"))
    }
    func testGivenChatAccessShouldFailClosedOnUnknownValues() throws {
        XCTAssertEqual(ChatGrant.from("read"), .read)
        XCTAssertEqual(ChatGrant.from("admin"), .off)
        XCTAssertEqual(ChatGrant.from(nil), .send, "Bridges without chat gating allowed full chat")
        XCTAssertFalse(ChatGrant.read.canSend)
        XCTAssertFalse(ChatGrant.off.canRead)
        let envelope = try JSONDecoder().decode(WireEnvelope.self, from: Data(#"{"type":"permissions","chat":"off"}"#.utf8))
        XCTAssertEqual(ChatGrant.from(envelope.chat), .off)
    }

    private func enrollment(endpoint: String = "wss://100.94.14.74:8787/v1", pin: String = String(repeating: "a", count: 64), expiresIn: Int64 = 120000) -> String {
        "{\"type\":\"pi-mobile-pairing\",\"version\":1,\"endpoint\":\"" + endpoint + "\",\"hostId\":\"550e8400-e29b-41d4-a716-446655440000\",\"certificateSHA256\":\"" + pin + "\",\"enrollmentToken\":\"" + String(repeating: "b", count: 43) + "\",\"expiresAt\":" + String(Int64(Date().timeIntervalSince1970 * 1000) + expiresIn) + "}"
    }
    private func failure(_ result: Result<PairingCode, PairingInputFailure>) -> PairingInputFailure? {
        if case .failure(let failure) = result { return failure }
        return nil
    }
    func testGivenPastedEnrollmentShouldRequireExactPrefixAndApplyScannedValidation() throws {
        let json = enrollment()
        let scanned = try PairingCode.read(json, from: .scanned).get()
        let pasted = try PairingCode.read("purepoint-pair:" + json, from: .pasted).get()
        XCTAssertEqual(pasted.endpoint, scanned.endpoint)
        XCTAssertEqual(pasted.hostId, scanned.hostId)
        XCTAssertEqual(pasted.certificateSHA256, scanned.certificateSHA256)
        XCTAssertEqual(pasted.enrollmentToken, scanned.enrollmentToken)
        XCTAssertEqual(try PairingCode.read("\n  purepoint-pair:" + json + " \r\n", from: .pasted).get().hostId, scanned.hostId, "Surrounding whitespace is trimmed")

        XCTAssertEqual(failure(PairingCode.read(json, from: .pasted)), .missingPrefix, "Raw QR JSON is not a paste code")
        XCTAssertEqual(failure(PairingCode.read("PurePoint-Pair:" + json, from: .pasted)), .missingPrefix)
        XCTAssertEqual(failure(PairingCode.read("pair:" + json, from: .pasted)), .missingPrefix)
        XCTAssertEqual(failure(PairingCode.read("x purepoint-pair:" + json, from: .pasted)), .missingPrefix)
        XCTAssertEqual(failure(PairingCode.read("purepoint-pair: " + json, from: .pasted)), .invalid, "Only surrounding whitespace is trimmed")
        XCTAssertEqual(failure(PairingCode.read("purepoint-pair:", from: .pasted)), .invalid)
        XCTAssertEqual(failure(PairingCode.read("purepoint-pair:" + json + String(repeating: " ", count: 4096), from: .pasted)), .oversized, "Size is checked before trimming or parsing")
        XCTAssertEqual(failure(PairingCode.read("purepoint-pair:" + json, from: .scanned)), .invalid, "QR payloads are unchanged and carry no prefix")

        // Tampered pastes fail the same pin, expiry and endpoint allow-list checks as a scan.
        for tampered in [enrollment(endpoint: "wss://example.com/v1"), enrollment(endpoint: "ws://100.94.14.74:8787/v1"), enrollment(pin: String(repeating: "a", count: 63)), enrollment(pin: String(repeating: "A", count: 64)), enrollment(expiresIn: -1000), enrollment(expiresIn: 600000), json.replacingOccurrences(of: "\"version\":1", with: "\"version\":2")] {
            XCTAssertEqual(failure(PairingCode.read("purepoint-pair:" + tampered, from: .pasted)), .invalid)
            XCTAssertEqual(failure(PairingCode.read(tampered, from: .scanned)), .invalid)
            XCTAssertNil(PairingCode.parse(tampered))
        }
    }
    func testGivenVerifyResponseShouldReadHostDescriptionStrictlyAndIgnoreUnknownValues() {
        func verify(_ extra: String) -> HostIdentity {
            HostIdentity.fromVerify(Data(("{\"version\":1,\"hostId\":\"550e8400-e29b-41d4-a716-446655440000\",\"deviceId\":\"d\",\"clientId\":\"d\"" + extra + "}").utf8))
        }
        XCTAssertEqual(verify(""), HostIdentity(), "Older bridges send neither field")
        XCTAssertEqual(verify(#","hostKind":"linux","hostLabel":"build-box""#), HostIdentity(kind: .linux, label: "build-box"))
        XCTAssertEqual(verify(#","hostKind":"mac","hostLabel":"Jonos-MacBook-Pro""#), HostIdentity(kind: .mac, label: "Jonos-MacBook-Pro"))
        XCTAssertEqual(verify(#","hostKind":"windows","hostLabel":"box""#), HostIdentity(kind: nil, label: "box"), "Unknown kinds are absent, not an error")
        XCTAssertNil(verify(#","hostKind":"Linux""#).kind, "Kinds are exact")
        XCTAssertNil(verify(#","hostKind":1,"hostLabel":true"#).kind)
        XCTAssertNil(verify(#","hostKind":1,"hostLabel":true"#).label)
        XCTAssertEqual(verify(#","hostLabel":""# + String(repeating: "a", count: 63) + "\"").label?.count, 63)
        for label in ["", "Linux host", "<script>", "build.box", "büro", "a\nb", String(repeating: "a", count: 64)] {
            let encoded = String(data: try! JSONEncoder().encode(label), encoding: .utf8)!
            XCTAssertNil(verify(",\"hostKind\":\"linux\",\"hostLabel\":" + encoded).label, "Rejects label " + label.debugDescription)
        }
        XCTAssertEqual(HostIdentity.fromVerify(Data("not json".utf8)), HostIdentity())
        XCTAssertEqual(HostIdentity.fromVerify(Data("[\"linux\"]".utf8)), HostIdentity())
    }
    func testGivenHostDescriptionsShouldNameByLabelKeepHostsDistinctAndSurviveRelaunch() throws {
        let mac = UUID().uuidString, linux = UUID().uuidString
        var registry = MachineRegistry()
        _ = registry.remember(hostId: mac, endpoint: "wss://100.100.1.2:8787/v1")
        _ = registry.remember(hostId: linux, endpoint: "wss://100.100.1.3:8787/v1")
        XCTAssertEqual(registry.machines.first { $0.id == linux }?.name, "100.100.1.3")
        XCTAssertFalse(registry.describe(hostId: linux, as: HostIdentity()), "Older bridges change nothing")
        XCTAssertFalse(registry.describe(hostId: UUID().uuidString, as: HostIdentity(kind: .linux, label: "build-box")), "Only a saved hostId is described")
        XCTAssertTrue(registry.describe(hostId: mac, as: HostIdentity(kind: .mac, label: "build-box")))
        XCTAssertTrue(registry.describe(hostId: linux, as: HostIdentity(kind: .linux, label: "build-box")))
        let byId = Dictionary(uniqueKeysWithValues: registry.machines.map { ($0.id, $0) })
        XCTAssertEqual(registry.machines.count, 2, "Matching labels never merge hosts")
        XCTAssertEqual(byId[mac]?.name, "build-box"); XCTAssertEqual(byId[linux]?.name, "build-box")
        XCTAssertEqual(byId[mac]?.host, HostIdentity(kind: .mac, label: "build-box"))
        XCTAssertEqual(byId[linux]?.host, HostIdentity(kind: .linux, label: "build-box"))
        XCTAssertEqual(HostCopy.symbol(byId[linux]?.host.kind), "server.rack")
        XCTAssertEqual(HostCopy.symbol(byId[mac]?.host.kind), "desktopcomputer")
        XCTAssertEqual(HostCopy.symbol(nil), "desktopcomputer")
        XCTAssertTrue(registry.valid)

        let index = try XCTUnwrap(registry.machines.firstIndex { $0.id == linux })
        registry.machines[index].name = "Home server"
        XCTAssertTrue(registry.describe(hostId: linux, as: HostIdentity(kind: .linux, label: "renamed-box")))
        XCTAssertEqual(registry.machines[index].name, "Home server", "A user-chosen name wins over the host label")
        XCTAssertEqual(registry.machines[index].hostLabel, "renamed-box")
        _ = registry.remember(hostId: linux, endpoint: "wss://100.100.1.9:8787/v1")
        XCTAssertEqual(registry.selected?.host, HostIdentity(kind: .linux, label: "renamed-box"), "Re-pair and address changes keep the description")

        let relaunched = try JSONDecoder().decode(MachineRegistry.self, from: JSONEncoder().encode(registry))
        XCTAssertTrue(relaunched.valid)
        XCTAssertEqual(relaunched.machines, registry.machines)
        let legacy = try JSONDecoder().decode(MachineRegistry.self, from: Data(("{\"version\":1,\"selectedId\":\"" + mac + "\",\"machines\":[{\"id\":\"" + mac + "\",\"endpoint\":\"wss://100.100.1.2:8787/v1\",\"name\":\"Desk\",\"stateKey\":\"" + mac + "\"}]}").utf8))
        XCTAssertTrue(legacy.valid); XCTAssertEqual(legacy.selected?.host, HostIdentity())
        let future = try JSONDecoder().decode(MachineRegistry.self, from: Data(("{\"version\":1,\"selectedId\":\"" + mac + "\",\"machines\":[{\"id\":\"" + mac + "\",\"endpoint\":\"wss://100.100.1.2:8787/v1\",\"name\":\"Desk\",\"stateKey\":\"" + mac + "\",\"hostKind\":\"windows\",\"hostLabel\":\"bad label\"}]}").utf8))
        XCTAssertTrue(future.valid, "Unknown saved descriptions never invalidate the list")
        XCTAssertEqual(future.selected?.host, HostIdentity())
    }
    func testGivenHostKindShouldWordRepairHintForThatHost() {
        let linux = HostCopy.repairHint(kind: .linux, label: "build-box")
        XCTAssertTrue(linux.contains("`pu phone pair` on build-box"))
        XCTAssertFalse(linux.contains("Mac"))
        XCTAssertTrue(HostCopy.repairHint(kind: .linux, label: nil).contains("`pu phone pair` on that computer"))
        let mac = HostCopy.repairHint(kind: .mac, label: "Desk")
        XCTAssertTrue(mac.contains("Add device") && mac.contains("Mac"))
        XCTAssertFalse(mac.contains("pu phone pair"))
        let unknown = HostCopy.repairHint(kind: nil, label: nil)
        XCTAssertTrue(unknown.contains("Add device") && unknown.contains("pu phone pair"), "Without a verified kind, name both ways to create a code")
    }
    @MainActor func testGivenLinuxHostTrustLostShouldAskToRunPuPhonePairOnThatHost() async throws {
        let suite = "connection-check-" + UUID().uuidString
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let host = UUID().uuidString
        var registry = MachineRegistry()
        _ = registry.remember(hostId: host, endpoint: "wss://100.100.1.2:8787/v1")
        _ = registry.describe(hostId: host, as: HostIdentity(kind: .linux, label: "build-box"))
        defaults.set(try JSONEncoder().encode(registry), forKey: "pi.machines.v1")
        let model = ChatModel(defaults: defaults, trustLoader: { _ in nil })
        XCTAssertEqual(model.selectedMachine?.name, "build-box")
        model.connect()
        for _ in 0..<300 where model.connectionStatus != "Re-pair needed" { try await Task.sleep(nanoseconds: 10_000_000) }
        XCTAssertEqual(model.connectionStatus, "Re-pair needed")
        XCTAssertEqual(model.error, "No saved device trust. Run `pu phone pair` on build-box, then scan or paste the new code.")
        model.disconnect()
    }
}

extension ChatDomainTests {
    #if DEBUG
    @MainActor func testGivenBundledPiHistoryShouldCaptureOrdinaryChatBesidePointGuard() async throws {
        let suite = "point-guard-presentation-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let model = ChatModel(defaults: defaults, trustLoader: { _ in nil }, recoveryDirectory: directory)
        model.connected = true
        let prompt = "Read the fixture"
        let reply = "The **fixture** is ready.\n\n```swift\nlet ready = true\n```"
        model.snapshot = Snapshot(
            version: 1, epoch: "fixture", revision: 1, busy: false, sessionId: "pi-fixture",
            title: "Fixture", messages: [
                ChatMessage(id: "user", role: "user", text: prompt),
                ChatMessage(id: "tool", role: "toolResult", text: "Fixture notes", activity: "read"),
                ChatMessage(id: "assistant", role: "assistant", text: reply),
            ], tools: [], queue: [], dialogs: [], notices: [])
        let reference: [ConversationItem] = [
            ConversationItem(id: "user", turnId: "one", status: .completed, body: .userMessage(text: prompt)),
            ConversationItem(id: "tool", turnId: "one", status: .completed,
                             body: .tool(name: "read", category: "read", title: "read", input: "", output: "Fixture notes")),
            ConversationItem(id: "assistant", turnId: "one", status: .completed, body: .assistantMessage(text: reply)),
        ]
        var referenceSnapshot = try JSONDecoder().decode(ConversationSnapshot.self, from: Data("""
            {"agent_id":"fixture-agent","revision":1,"thread":{"driver":"fixture"},
             "capabilities":{"interrupt":true,"attachments":true},"items":[],"requests":[],
             "session":{"title":"Fixture"}}
            """.utf8))
        referenceSnapshot.items = reference
        let comparison = HStack(spacing: 1) {
            pointGuard(model).frame(width: 390)
            AgentChatScreenContent(
                snapshot: referenceSnapshot, draft: .constant(""),
                actions: AgentChatActions(send: { _, _, _ in false }, interrupt: {}, respond: { _, _ in }),
                agentName: "Agent", codeHighlighter: .treeSitter, phoneLayout: true) {
                    AgentChatTranscript(followKey: 0) {
                        AgentChatTranscriptItems(
                            items: reference, context: AgentChatTranscriptContext(agentName: "Agent"))
                    }
                }
                .frame(width: 390)
        }
        try await capturePointGuard(comparison, width: 781, name: "Bundled Pi Point Guard (left) and ordinary chat (right)",
                                    expectedMarkdownDocuments: 2)

        model.snapshot = Snapshot(
            version: 1, epoch: "fixture", revision: 2, busy: true, runId: "run", sessionId: "pi-fixture",
            title: "Fixture", messages: [ChatMessage(id: "user", role: "user", text: prompt)],
            tools: [ToolActivity(id: "read", name: "read", state: "running", text: "Opening file")],
            queue: [QueuedText(id: "next", clientId: nil, mode: "after", text: "Read the second fixture")],
            dialogs: [], notices: [])
        model.applyChatGrant(.read, resync: false)
        XCTAssertEqual(model.snapshot?.queue.first?.id, "next")
        XCTAssertFalse(model.chatGrant.canSend)
        try await capturePointGuard(pointGuard(model), width: 390, name: "iPhone Point Guard with View grant and queued message")

        model.applyChatGrant(.off, resync: false)
        XCTAssertTrue(model.connected)
        XCTAssertNil(model.snapshot)
        XCTAssertTrue(model.transcriptRows.isEmpty)
        try await capturePointGuard(pointGuard(model), width: 390, name: "iPhone Point Guard after downgrade to Off")
    }
    #endif

    @MainActor func testGivenOffAndASessionSwitchShouldKeepDraftsAndLateImportsScoped() throws {
        let suite = "point-guard-scoped-draft-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = ChatModel(defaults: defaults, trustLoader: { _ in nil }, recoveryDirectory: directory)
        func snapshot(_ session: String, _ revision: Int) -> Snapshot {
            Snapshot(version: 1, epoch: "fixture", revision: revision, busy: false, sessionId: session,
                     title: session, messages: [], tools: [], queue: [], dialogs: [], notices: [])
        }
        func file(_ id: String) -> ComposerAttachment {
            ComposerAttachment(id: id, name: id + ".txt", mimeType: "text/plain", data: Data(id.utf8))
        }
        try model.apply(snapshot("B", 1))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        try model.apply(snapshot("A", 2))
        model.draft = "Draft A"
        model.addAttachment(file("A"))
        let scope = try XCTUnwrap(model.writeScope)

        model.applyChatGrant(.read, resync: false)
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scope))
        model.applyChatGrant(.send, resync: false)
        XCTAssertFalse(model.completeAttachmentImport(file("late"), within: scope))
        model.applyChatGrant(.off, resync: false)
        try model.apply(snapshot("B", 3))
        XCTAssertNil(model.snapshot)
        model.applyChatGrant(.send, resync: false)
        try model.apply(snapshot("B", 3))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        try model.apply(snapshot("A", 4))
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.attachments.map(\.id), ["A"])
    }

    @MainActor func testGivenReceiptFromAnotherSessionShouldRestoreOnlyOnReturnToItsOrigin() throws {
        let suite = "point-guard-scoped-restore-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(suite, isDirectory: true)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: directory)
        }
        let model = ChatModel(defaults: defaults, trustLoader: { _ in nil }, recoveryDirectory: directory)
        func snapshot(_ session: String, _ revision: Int) -> Snapshot {
            Snapshot(version: 1, epoch: "fixture", revision: revision, busy: false, sessionId: session,
                     title: session, messages: [], tools: [], queue: [], dialogs: [], notices: [])
        }
        func file(_ id: String) -> ComposerAttachment {
            ComposerAttachment(id: id, name: id + ".txt", mimeType: "text/plain", data: Data(id.utf8))
        }
        try model.apply(snapshot("A", 1))
        model.draft = "Draft A"
        model.addAttachment(file("A"))
        let receipt = Submission(id: "saved", text: "Recovered A", sessionId: "A", status: "Canceled by Stop",
                                 recoverable: true, attachments: [file("saved-A")])
        model.submissions = [receipt]
        XCTAssertEqual(model.recoverable.map(\.id), ["saved"])
        let scopeA = try XCTUnwrap(model.writeScope)

        try model.apply(snapshot("B", 2))
        model.draft = "Draft B"
        model.addAttachment(file("B"))
        XCTAssertTrue(model.recoverable.isEmpty)
        XCTAssertEqual(model.dismissibleRecoveries.map(\.id), ["saved"])
        model.restore(receipt, within: scopeA)
        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        XCTAssertEqual(model.submissions.map(\.id), ["saved"])

        try model.apply(snapshot("A", 3))
        let priorGrant = try XCTUnwrap(model.writeScope)
        model.applyChatGrant(.read, resync: false)
        XCTAssertTrue(model.recoverable.isEmpty)
        XCTAssertTrue(model.dismissibleRecoveries.isEmpty)
        model.restore(receipt, within: priorGrant)
        model.applyChatGrant(.send, resync: false)
        model.restore(receipt, within: priorGrant)
        let priorConnection = try XCTUnwrap(model.writeScope)
        model.disconnect()
        model.restore(receipt, within: priorConnection)
        XCTAssertEqual(model.draft, "Draft A")
        XCTAssertEqual(model.submissions.map(\.id), ["saved"])

        model.restore(receipt, within: try XCTUnwrap(model.writeScope))
        XCTAssertEqual(model.draft, "Draft A\n\nRecovered A")
        XCTAssertEqual(model.attachments.map(\.id), ["A", "saved-A"])
        XCTAssertTrue(model.submissions.isEmpty)
        try model.apply(snapshot("B", 4))
        XCTAssertEqual(model.draft, "Draft B")
        XCTAssertEqual(model.attachments.map(\.id), ["B"])
        model.submissions = [receipt]
        XCTAssertEqual(model.dismissibleRecoveries.map(\.id), ["saved"])
        model.dismissSubmission(receipt.id)
        XCTAssertTrue(model.submissions.isEmpty)
    }

    #if DEBUG
    @MainActor private func pointGuard(_ model: ChatModel) -> some View {
        NavigationStack {
            PointGuardScreen(model: model, showPhotos: .constant(false), showFiles: .constant(false),
                             openHistory: {}, openConnection: {})
        }
    }

    @MainActor private func capturePointGuard(
        _ view: some View, width: CGFloat, name: String, expectedMarkdownDocuments: Int = 0
    ) async throws {
        var documents: [ChatMarkdownRenderedDocument] = []
        let comparison = view
            .frame(width: width, height: 630)
            .environment(\.horizontalSizeClass, .compact)
            .preferredColorScheme(.dark)
            .onPreferenceChange(ChatMarkdownRenderedDocumentKey.self) { documents = $0 }
        let host = UIHostingController(rootView: comparison)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: width, height: 630))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        let deadline = ContinuousClock.now + .seconds(10)
        repeat {
            try await Task.sleep(for: .milliseconds(50))
            host.view.layoutIfNeeded()
        } while documents.count < expectedMarkdownDocuments && ContinuousClock.now < deadline
        XCTAssertGreaterThanOrEqual(documents.count, expectedMarkdownDocuments, "Markdown views must finish rendering")
        if expectedMarkdownDocuments > 0 {
            XCTAssertEqual(documents.filter(Self.showsRenderedFixtureMarkdown).count, expectedMarkdownDocuments)
        }

        // SwiftUI has updated its view tree. UIKit still needs to draw that tree into the snapshot.
        try await Task.sleep(for: .milliseconds(50))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
            XCTAssertTrue(host.view.drawHierarchy(in: window.bounds, afterScreenUpdates: true))
        }
        let attachment = XCTAttachment(image: image)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

    private static func showsRenderedFixtureMarkdown(_ document: ChatMarkdownRenderedDocument) -> Bool {
        guard document.blocks.count == 2,
              case .paragraph(let source) = document.blocks[0],
              let prose = document.inlineContent[source],
              String(prose.characters) == "The fixture is ready.",
              case .code(language: "swift", text: "let ready = true") = document.blocks[1] else { return false }
        return prose.runs.contains {
            $0.inlinePresentationIntent?.contains(.stronglyEmphasized) == true
                && String(prose[$0.range].characters) == "fixture"
        }
    }
    #endif
}

/// LAN pairing (LANP-1, LANP-3, LANP-4, LANP-5): one address rule shared with the bridge and
/// the iPad, multi-endpoint pairing codes, trust migration and the reconnect race.
final class LANPairingTests: XCTestCase {
    private struct Vector: Decodable {
        let host: String; var hostClass: String?
        enum CodingKeys: String, CodingKey { case host, hostClass = "class" }
    }
    private struct Vectors: Decodable { let accept: [Vector]; let reject: [Vector] }
    /// The bridge's table, read from the repository rather than copied into the test bundle.
    private func vectors() throws -> Vectors {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("address-rule/vectors.json")
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: url.path),
                          "vectors.json is read from the source checkout; run on a simulator or the Mac")
        return try JSONDecoder().decode(Vectors.self, from: Data(contentsOf: url))
    }
    private static func wss(_ host: String) -> String { "wss://" + (host.contains(":") ? "[" + host + "]" : host) + ":8787/v1" }
    private func code(endpoint: String = "wss://100.94.14.74:8787/v1", endpoints: [String]?) -> String {
        var object: [String: Any] = ["type": "pi-mobile-pairing", "version": 1, "endpoint": endpoint, "hostId": "550E8400-E29B-41D4-A716-446655440000",
                                     "certificateSHA256": String(repeating: "a", count: 64), "enrollmentToken": String(repeating: "b", count: 43),
                                     "expiresAt": Int64(Date().timeIntervalSince1970 * 1000) + 120000]
        if let endpoints { object["endpoints"] = endpoints }
        return String(decoding: try! JSONSerialization.data(withJSONObject: object), as: UTF8.self)
    }

    func testGivenSharedVectorsShouldAcceptAndRejectExactlyAsTheBridge() throws {
        let table = try vectors()
        XCTAssertFalse(table.accept.isEmpty || table.reject.isEmpty)
        for vector in table.accept {
            XCTAssertEqual(ConnectionAddress.hostClass(vector.host)?.rawValue, vector.hostClass, "accept " + vector.host)
            XCTAssertNotNil(ConnectionAddress.url(Self.wss(vector.host)), "accept URL for " + vector.host)
        }
        for vector in table.reject {
            XCTAssertNil(ConnectionAddress.hostClass(vector.host), "reject " + vector.host)
            XCTAssertNil(ConnectionAddress.url(Self.wss(vector.host)), "reject URL for " + vector.host)
        }
    }
    func testGivenEndpointURLShouldKeepSchemePathAndNoCredentialsOrQuery() {
        XCTAssertNotNil(ConnectionAddress.url("ws://192.168.1.20:8787/v1"))
        XCTAssertNotNil(ConnectionAddress.url("wss://[fd12:3456:789a::42]:8787/v1"))
        XCTAssertNotNil(ConnectionAddress.url("wss://studio.local:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("https://192.168.1.20:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("wss://192.168.1.20:8787/v2"))
        XCTAssertNil(ConnectionAddress.url("wss://user:pw@192.168.1.20:8787/v1"))
        XCTAssertNil(ConnectionAddress.url("wss://192.168.1.20:8787/v1?x=1"))
        XCTAssertNil(ConnectionAddress.url("wss://192.168.1.20:8787/v1#x"))
        XCTAssertNil(ConnectionAddress.url("wss://[fe80::1]:8787/v1"))
    }
    func testGivenPairingCodeWithEndpointsShouldParseEveryAddressAndOldCodesShouldStillParse() throws {
        let all = ["wss://studio.local:8787/v1", "wss://192.168.1.20:8787/v1", "wss://100.94.14.74:8787/v1"]
        let multi = try XCTUnwrap(PairingCode.parse(code(endpoints: all)))
        XCTAssertEqual(multi.allEndpoints, all)
        XCTAssertEqual(multi.endpoint, "wss://100.94.14.74:8787/v1")
        let old = try XCTUnwrap(PairingCode.parse(code(endpoints: nil)))
        XCTAssertNil(old.endpoints)
        XCTAssertEqual(old.allEndpoints, ["wss://100.94.14.74:8787/v1"])
        let pasted = try PairingCode.read(PairingCode.pastePrefix + code(endpoints: all), from: .pasted).get()
        XCTAssertEqual(pasted.allEndpoints, all)
        let lanOnly = try XCTUnwrap(PairingCode.parse(code(endpoint: "wss://192.168.1.20:8787/v1", endpoints: ["wss://192.168.1.20:8787/v1"])))
        XCTAssertEqual(lanOnly.allEndpoints, ["wss://192.168.1.20:8787/v1"])
    }
    func testGivenPairingCodeEndpointsShouldRejectUnsafeDuplicateOrUnlistedEntries() {
        let base = "wss://100.94.14.74:8787/v1"
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, "wss://8.8.8.8:8787/v1"])), "public")
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, "wss://169.254.10.20:8787/v1"])), "link-local")
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, "wss://[fe80::1]:8787/v1"])), "IPv6 link-local")
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, "ws://192.168.1.20:8787/v1"])), "not WSS")
        XCTAssertNil(PairingCode.parse(code(endpoints: ["wss://192.168.1.20:8787/v1"])), "endpoint not in the list")
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, base])), "duplicate")
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, "wss://Studio.local:8787/v1", "wss://studio.local:8787/v1"])), "duplicate by case")
        XCTAssertNil(PairingCode.parse(code(endpoints: [base, "wss://[FD12:3456:789a::42]:8787/v1", "wss://[fd12:3456:789a:0::42]:8787/v1"])), "duplicate IPv6 spelling")
        XCTAssertNil(PairingCode.parse(code(endpoint: "wss://studio.local/v1", endpoints: ["wss://studio.local:443/v1", "wss://studio.local/v1"])), "duplicate default port")
        let mixedCase = PairingCode.parse(code(endpoint: "wss://Studio.local:8787/v1", endpoints: ["wss://Studio.local:8787/v1", base]))
        XCTAssertEqual(mixedCase?.allEndpoints, ["wss://Studio.local:8787/v1", base], "The original strings are kept")
        XCTAssertNil(PairingCode.parse(code(endpoints: [])), "empty")
        let nine = [base] + (1...8).map { "wss://192.168.1.\($0):8787/v1" }
        XCTAssertNil(PairingCode.parse(code(endpoints: nine)), "more than eight")
        XCTAssertNotNil(PairingCode.parse(code(endpoints: Array(nine.prefix(8)))))
    }
    func testGivenTrustRecordFromBeforeLANPairingShouldDecodeWithItsOneEndpoint() throws {
        let device = UUID().uuidString
        let stored = """
        {"version":1,"endpoint":"wss://100.94.14.74:8787/v1","hostId":"\(UUID().uuidString)","certificateSHA256":"\(String(repeating: "a", count: 64))","deviceId":"\(device)","clientId":"\(device)","credential":"\(String(repeating: "b", count: 43))"}
        """
        let old = try JSONDecoder().decode(TrustedHost.self, from: Data(stored.utf8))
        XCTAssertEqual(old.endpoints, ["wss://100.94.14.74:8787/v1"])
        XCTAssertEqual(old.allEndpoints, [old.endpoint])
        XCTAssertTrue(old.valid)
        var multi = old; multi.endpoints = ["wss://studio.local:8787/v1", old.endpoint]
        let roundTrip = try JSONDecoder().decode(TrustedHost.self, from: JSONEncoder().encode(multi))
        XCTAssertEqual(roundTrip.allEndpoints, multi.endpoints)
        XCTAssertTrue(roundTrip.valid)
        var unlisted = old; unlisted.endpoints = ["wss://studio.local:8787/v1"]
        XCTAssertFalse(unlisted.valid, "The storage endpoint must stay one of the host's endpoints")
        var unsafe = old; unsafe.endpoints = [old.endpoint, "wss://8.8.8.8:8787/v1"]
        XCTAssertFalse(unsafe.valid)
    }

    private static func nap(_ ms: UInt64) async { try? await Task.sleep(nanoseconds: ms * 1_000_000) }
    /// Waits until cancelled. Only cancellation ends it: a race that never cancels hangs the test.
    private static func untilCancelled(_ cancelled: Flag) async throws -> String {
        do { try await Task.sleep(nanoseconds: 3_600 * 1_000_000_000) } catch { cancelled.set(); throw error }
        XCTFail("A losing attempt ran to completion instead of being cancelled")
        throw CancellationError()
    }
    func testGivenRaceShouldKeepFirstPinnedSuccessAndCancelTheRest() async throws {
        let cancelledA = Flag(), cancelledC = Flag()
        let result = try await EndpointRace.first(of: ["a", "b", "c"], attempt: { endpoint -> String in
            switch endpoint {
            case "a": return try await Self.untilCancelled(cancelledA)
            case "b": return "route-b"
            default: return try await Self.untilCancelled(cancelledC)
            }
        }, discard: { _ in })
        XCTAssertEqual(result.endpoint, "b")
        XCTAssertEqual(result.value, "route-b")
        XCTAssertTrue(cancelledA.value && cancelledC.value, "Every other attempt is cancelled once one wins")
    }
    func testGivenFastestEndpointFailsThePinShouldNeverWin() async throws {
        let result = try await EndpointRace.first(of: ["impostor", "mac"], attempt: { endpoint -> String in
            if endpoint == "impostor" { throw EndpointFailure(kind: .pinMismatch, endpoint: endpoint, underlying: URLError(.cancelled)) }
            return "verified"
        })
        XCTAssertEqual(result.endpoint, "mac")
    }
    func testGivenLateSecondSuccessShouldBeDiscarded() async throws {
        let discarded = Recorded()
        // Neither attempt observes cancellation, so both succeed; either may finish first.
        let result = try await EndpointRace.first(of: ["a", "b"], attempt: { endpoint -> String in endpoint },
                                                  discard: { discarded.append($0) })
        XCTAssertEqual(result.value, result.endpoint)
        XCTAssertEqual(discarded.values, [result.endpoint == "a" ? "b" : "a"], "Only the losing success is discarded")
    }
    func testGivenPinMismatchOnlyAtAMovedLANAddressShouldKeepRetryingNotRequirePairing() async {
        let paired = "wss://100.94.14.74:8787/v1", lan = "wss://192.168.1.10:8787/v1", local = "wss://studio.local:8787/v1"
        // Another computer now answers at the old LAN address; the tailnet route is down.
        do {
            _ = try await EndpointRace.first(of: [lan, paired], pairedAt: paired, attempt: { endpoint -> String in
                if endpoint == lan { throw EndpointFailure(kind: .pinMismatch, endpoint: endpoint, underlying: URLError(.serverCertificateUntrusted)) }
                throw URLError(.cannotConnectToHost)
            })
            XCTFail("Every endpoint failed")
        } catch let failure as EndpointFailure {
            XCTAssertEqual(failure.kind, .unreachable)
        } catch { XCTFail("Unexpected \(error)") }
        // A mismatch at the paired address, a tailnet address or the .local name stays fatal.
        for fatal in [paired, local] {
            do {
                _ = try await EndpointRace.first(of: [lan, fatal], pairedAt: paired, attempt: { endpoint -> String in
                    if endpoint == fatal { throw EndpointFailure(kind: .pinMismatch, endpoint: endpoint, underlying: URLError(.serverCertificateUntrusted)) }
                    throw URLError(.cannotConnectToHost)
                })
                XCTFail("Every endpoint failed")
            } catch let failure as EndpointFailure {
                XCTAssertEqual(failure.kind, .pinMismatch, fatal)
            } catch { XCTFail("Unexpected \(error)") }
        }
        // A LAN-only computer paired at that LAN address still asks for re-pairing.
        let reported = EndpointRace.reportable(EndpointFailure(kind: .pinMismatch, endpoint: lan, underlying: URLError(.serverCertificateUntrusted)), pairedAt: lan)
        XCTAssertEqual(reported.kind, .pinMismatch)
        // The same address written with the default port is still the paired address.
        let samePaired = EndpointRace.reportable(
            EndpointFailure(kind: .pinMismatch, endpoint: "wss://192.168.1.20:443/v1", underlying: URLError(.serverCertificateUntrusted)),
            pairedAt: "wss://192.168.1.20/v1")
        XCTAssertEqual(samePaired.kind, .pinMismatch)
    }

    func testGivenEveryEndpointFailsShouldReportPinMismatchOverTrustOverUnreachable() async {
        do {
            _ = try await EndpointRace.first(of: ["lan", "local", "tailnet"], attempt: { endpoint -> String in
                switch endpoint {
                case "lan": throw URLError(.cannotConnectToHost)
                case "local": throw TrustFailure("This phone’s trust was revoked or lost.")
                default: await Self.nap(30); throw EndpointFailure(kind: .pinMismatch, endpoint: endpoint, underlying: URLError(.cancelled))
                }
            })
            XCTFail("Every endpoint failed")
        } catch let failure as EndpointFailure {
            XCTAssertEqual(failure.kind, .pinMismatch); XCTAssertEqual(failure.endpoint, "tailnet")
        } catch { XCTFail("Unexpected \(error)") }
        do {
            _ = try await EndpointRace.first(of: ["lan", "local"], attempt: { endpoint -> String in
                if endpoint == "lan" { throw URLError(.timedOut) }
                throw TrustFailure("Saved computer identity changed.")
            })
            XCTFail("Every endpoint failed")
        } catch let failure as EndpointFailure {
            XCTAssertEqual(failure.kind, .trust); XCTAssertEqual(failure.localizedDescription, "Saved computer identity changed.")
        } catch { XCTFail("Unexpected \(error)") }
        do {
            _ = try await EndpointRace.first(of: ["a", "b"], attempt: { _ -> String in throw URLError(.cannotConnectToHost) })
            XCTFail("Every endpoint failed")
        } catch let failure as EndpointFailure {
            XCTAssertEqual(failure.kind, .unreachable); XCTAssertEqual(failure.endpoint, "a", "Ties report the preferred address")
        } catch { XCTFail("Unexpected \(error)") }
    }
}
private final class Recorded: @unchecked Sendable {
    private let lock = NSLock(); private var recorded: [String] = []
    func append(_ value: String) { lock.lock(); recorded.append(value); lock.unlock() }
    var values: [String] { lock.lock(); defer { lock.unlock() }; return recorded }
}
private final class Flag: @unchecked Sendable {
    private let lock = NSLock(); private var raised = false
    func set() { lock.lock(); raised = true; lock.unlock() }
    var value: Bool { lock.lock(); defer { lock.unlock() }; return raised }
}
