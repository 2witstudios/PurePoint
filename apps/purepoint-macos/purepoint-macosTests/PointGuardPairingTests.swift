#if os(iOS)
import Foundation
import Security
import Testing

@testable import PurePoint

// MARK: - Fixtures

private let endpoint = "wss://100.100.1.2:8787/v1"
private let hostId = "0E6A2B1C-6E4B-4F0B-9A55-1D2C3B4A5F60"
private let deviceId = "7A1B2C3D-4E5F-4A6B-8C7D-9E0F1A2B3C4D"
private let pin = String(repeating: "a", count: 64)
private let token = String(repeating: "t", count: 43)
private let credential = String(repeating: "c", count: 43)

private func codeJSON(
    endpoint: String = endpoint, hostId: String = hostId, pin: String = pin, token: String = token,
    expiresIn seconds: Double = 120, now: Date = Date(), endpoints: [String]? = nil
) -> String {
    let expires = Int64((now.timeIntervalSince1970 + seconds) * 1000)
    let list = endpoints.map { ",\"endpoints\":[" + $0.map { "\"\($0)\"" }.joined(separator: ",") + "]" } ?? ""
    return """
        {"type":"pi-mobile-pairing","version":1,"endpoint":"\(endpoint)","hostId":"\(hostId)",\
        "certificateSHA256":"\(pin)","enrollmentToken":"\(token)","expiresAt":\(expires)\(list)}
        """
}

private func trusted(endpoint: String = endpoint, credential: String = credential) -> TrustedHost {
    TrustedHost(
        version: 1, endpoint: endpoint, hostId: hostId, certificateSHA256: pin, deviceId: deviceId,
        clientId: deviceId, credential: credential)
}

private func json(_ object: [String: Any]) -> Data { try! JSONSerialization.data(withJSONObject: object) }

/// In-memory Keychain stand-in for model tests.
private final class MemoryTrust: @unchecked Sendable {
    private let lock = NSLock()
    private var records: [String: TrustedHost] = [:]
    subscript(endpoint: String) -> TrustedHost? {
        get { lock.lock(); defer { lock.unlock() }; return records[endpoint] }
        set { lock.lock(); records[endpoint] = newValue; lock.unlock() }
    }
    var store: PiTrustStore {
        PiTrustStore(
            load: { [self] in self[$0] }, save: { [self] in self[$0.endpoint] = $0 },
            remove: { [self] in self[$0] = nil })
    }
}

/// Records what the model sent to the fake bridge.
private final class BridgeLog: @unchecked Sendable {
    private let lock = NSLock()
    private var _verified: [TrustedHost] = []
    private var _enrolled: [PiEnrollmentCode] = []
    var verified: [TrustedHost] { lock.lock(); defer { lock.unlock() }; return _verified }
    var enrolled: [PiEnrollmentCode] { lock.lock(); defer { lock.unlock() }; return _enrolled }
    func verify(_ host: TrustedHost) { lock.lock(); _verified.append(host); lock.unlock() }
    func enroll(_ code: PiEnrollmentCode) { lock.lock(); _enrolled.append(code); lock.unlock() }
}

@MainActor
private func waitUntil(_ condition: @MainActor () -> Bool) async {
    for _ in 0..<300 where !condition() { try? await Task.sleep(nanoseconds: 10_000_000) }
}

@MainActor
private func makeModel(trust: MemoryTrust, log: BridgeLog, verify: @escaping @Sendable (TrustedHost) throws -> Void)
    -> PiChatModel
{
    let model = PiChatModel(defaults: UserDefaults(suiteName: "PointGuardPairingTests." + UUID().uuidString)!)
    model.trustStore = trust.store
    model.bridge = PiBridgeClient(
        enroll: { code, _, _ in
            log.enroll(code)
            return TrustedHost(
                version: 1, endpoint: code.endpoint, hostId: code.hostId, certificateSHA256: code.certificateSHA256,
                deviceId: deviceId, clientId: deviceId, credential: credential, endpoints: code.allEndpoints)
        },
        verify: { host, _, _ in log.verify(host); try verify(host) },
        // The fixture addresses are never contacted.
        probe: { _, _ in })
    return model
}

// MARK: - Enrollment code

@Suite("Point Guard enrollment code")
struct PointGuardEnrollmentCodeTests {
    @Test func parsesCurrentQR() throws {
        let code = try #require(PiEnrollmentCode.parse(codeJSON()))
        #expect(code.endpoint == endpoint)
        #expect(code.hostId == hostId)
        #expect(code.isCurrent())
    }

    @Test func rejectsExpiredOrFarFutureCodes() {
        #expect(PiEnrollmentCode.parse(codeJSON(expiresIn: -1)) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(expiresIn: 301)) == nil)
        let code = PiEnrollmentCode.parse(codeJSON(expiresIn: 5))!
        #expect(!code.isCurrent(now: Date().addingTimeInterval(10)))
    }

    @Test func requiresPinnedWSSOnTheTailnet() {
        #expect(PiEnrollmentCode.parse(codeJSON(endpoint: "ws://100.100.1.2:8787/v1")) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoint: "wss://example.com:8787/v1")) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoint: "wss://100.100.1.2:8787/other")) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoint: "wss://mac.tail1234.ts.net:8787/v1")) != nil)
    }

    @Test func rejectsMalformedIdentityPinOrToken() {
        #expect(PiEnrollmentCode.parse(codeJSON(hostId: "not-a-uuid")) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(pin: String(repeating: "A", count: 64))) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(pin: String(repeating: "a", count: 63))) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(token: String(repeating: "t", count: 42))) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(token: String(repeating: "+", count: 43))) == nil)
        #expect(PiEnrollmentCode.parse(#"{"type":"pi-mobile-pairing","version":1,"endpoint":"ws://100.100.1.2:8787/v1","secret":"x"}"#) == nil)
    }
}

// MARK: - Bridge trust decisions

@Suite("Point Guard bridge trust")
struct PointGuardBridgeTrustTests {
    @Test func pairingRoutesShareTheWSSHostAndPort() {
        #expect(PiBridgeTrust.httpURL(endpoint, path: "/pair/verify")?.absoluteString == "https://100.100.1.2:8787/pair/verify")
        #expect(PiBridgeTrust.httpURL(endpoint, path: "/pair/enroll")?.absoluteString == "https://100.100.1.2:8787/pair/enroll")
        #expect(PiBridgeTrust.httpURL("ws://100.100.1.2:8787/v1", path: "/pair/verify") == nil)
    }

    @Test func socketUpgradePresentsTheDeviceCredentialAndClientId() throws {
        let url = try #require(PiConnectionAddress.url(endpoint))
        let request = PiBridgeTrust.socketRequest(url: url, credential: credential, clientId: deviceId)
        #expect(request.url?.absoluteString == endpoint)
        #expect(request.value(forHTTPHeaderField: "Authorization") == "Bearer " + credential)
        #expect(request.value(forHTTPHeaderField: "X-PointGuard-Client-ID") == deviceId)
    }

    @Test func revokedCloseCodeOrPinMismatchRequiresRepair() {
        #expect(PiBridgeTrust.requiresRepair(closeCode: 4001, identityRejected: false))
        #expect(PiBridgeTrust.requiresRepair(closeCode: 1006, identityRejected: true))
        #expect(!PiBridgeTrust.requiresRepair(closeCode: 1006, identityRejected: false))
        #expect(!PiBridgeTrust.requiresRepair(closeCode: 1001, identityRejected: false))
    }

    @Test func enrollmentResponseBecomesTrustBoundToTheQR() throws {
        let code = PiEnrollmentCode.parse(codeJSON())!
        let body = json(["version": 1, "hostId": hostId, "deviceId": deviceId, "clientId": deviceId, "credential": credential])
        let saved = try PiBridgeTrust.trust(enrolled: body, status: 200, code: code)
        #expect(saved.valid)
        #expect(saved.endpoint == endpoint && saved.certificateSHA256 == pin && saved.credential == credential)

        #expect(throws: TrustFailure.self) { try PiBridgeTrust.trust(enrolled: body, status: 401, code: code) }
        let otherHost = json(["version": 1, "hostId": UUID().uuidString, "deviceId": deviceId, "clientId": deviceId, "credential": credential])
        #expect(throws: TrustFailure.self) { try PiBridgeTrust.trust(enrolled: otherHost, status: 200, code: code) }
        let badCredential = json(["version": 1, "hostId": hostId, "deviceId": deviceId, "clientId": deviceId, "credential": "short"])
        #expect(throws: TrustFailure.self) { try PiBridgeTrust.trust(enrolled: badCredential, status: 200, code: code) }
    }

    @Test func verifySeparatesRevocationFromOutages() throws {
        let saved = trusted()
        let ok = json(["version": 1, "hostId": hostId, "deviceId": deviceId, "clientId": deviceId])
        try PiBridgeTrust.verify(ok, status: 200, saved: saved)
        #expect(throws: TrustFailure.self) { try PiBridgeTrust.verify(Data(), status: 401, saved: saved) }
        #expect(throws: TrustFailure.self) { try PiBridgeTrust.verify(Data(), status: 403, saved: saved) }
        #expect(throws: MobileError.self) { try PiBridgeTrust.verify(Data(), status: 503, saved: saved) }
        let moved = json(["version": 1, "hostId": hostId, "deviceId": UUID().uuidString, "clientId": deviceId])
        #expect(throws: TrustFailure.self) { try PiBridgeTrust.verify(moved, status: 200, saved: saved) }
    }

    @Test func iPadStringsNameTheDevice() {
        #expect(PiBridgeTrust.deviceName == "iPad")
        #expect(PiChatModel.localDevice == "iPad")
        // The iPhone's shared Keychain messages name the iPad in this target only.
        #expect(PairingSecret.device == "iPad")
        do {
            try PiBridgeTrust.verify(Data(), status: 401, saved: trusted())
            Issue.record("A revoked device must not verify")
        } catch {
            #expect(error.localizedDescription == "This iPad’s trust was revoked or lost. Scan a new Mac QR code deliberately.")
        }
    }
}

// MARK: - Saved Macs

@Suite("Point Guard saved Macs")
struct PointGuardSavedMacsTests {
    @Test func rememberSelectsAndKeepsNamesAcrossRepair() {
        var macs = PiPairedMacs()
        let first = macs.remember(hostId: hostId, endpoint: endpoint)
        #expect(first.name == "100.100.1.2" && macs.selectedId == hostId)
        macs.rename(hostId, to: "  Studio\nMac  ")
        #expect(macs.selected?.name == "StudioMac")
        // The same Mac re-paired at a new address keeps its name and replaces its entry.
        let moved = macs.remember(hostId: hostId, endpoint: "wss://100.100.1.3:8787/v1")
        #expect(moved.name == "StudioMac" && macs.machines.count == 1)
        let other = UUID().uuidString
        _ = macs.remember(hostId: other, endpoint: endpoint)
        #expect(macs.machines.count == 2 && macs.selectedId == other && macs.valid)
    }

    @Test func forgetFallsBackToAnotherMac() {
        var macs = PiPairedMacs()
        _ = macs.remember(hostId: hostId, endpoint: endpoint)
        let other = UUID().uuidString
        _ = macs.remember(hostId: other, endpoint: "wss://100.100.1.3:8787/v1")
        macs.forget(other)
        #expect(macs.selectedId == hostId)
        macs.forget(hostId)
        #expect(macs.selectedId == nil && macs.machines.isEmpty && macs.valid)
    }

    @Test func storageRoundTripsAndRejectsTampering() throws {
        let defaults = UserDefaults(suiteName: "PointGuardSavedMacsTests." + UUID().uuidString)!
        #expect(PiPairedMacs.load(defaults) == PiPairedMacs())
        var macs = PiPairedMacs()
        _ = macs.remember(hostId: hostId, endpoint: endpoint)
        macs.save(defaults)
        #expect(PiPairedMacs.load(defaults) == macs)
        // Saved Macs hold no credential or pin; those live only in the Keychain record.
        let stored = String(data: try #require(defaults.data(forKey: PiPairedMacs.storageKey)), encoding: .utf8)!
        #expect(!stored.contains("credential") && !stored.contains("certificate"))
        defaults.set(Data("{\"version\":1,\"machines\":[{\"id\":\"x\",\"endpoint\":\"ws://evil/v1\",\"name\":\"x\"}]}".utf8), forKey: PiPairedMacs.storageKey)
        #expect(PiPairedMacs.load(defaults) == nil)
    }
}

// MARK: - Certificate pinning

/// A self-signed P-256 certificate for 100.100.1.2, valid until 2126.
private let certificateDER = Data(
    base64Encoded:
        "MIIBlDCCATqgAwIBAgIUZJaECjIn6+xvdcJeY3AuN13U0aEwCgYIKoZIzj0EAwIwFjEUMBIGA1UEAwwLMTAwLjEwMC4xLjIwIBcNMjYxMDIxMDYxMzQ0WhgPMjEyNjA5MjcwNjEzNDRaMBYxFDASBgNVBAMMCzEwMC4xMDAuMS4yMFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE5lZQcFZy8JpuSwADYzd3Wn8IcdNJJ/fBw1ZXW+N5UsKT3EU7M9csOcV1PE3YXKNP7/yjmV4ds3/CcOGVsYceRqNkMGIwHQYDVR0OBBYEFBEIzFEsObUeNgv6QCxtXEKUETjKMB8GA1UdIwQYMBaAFBEIzFEsObUeNgv6QCxtXEKUETjKMA8GA1UdEwEB/wQFMAMBAf8wDwYDVR0RBAgwBocEZGQBAjAKBggqhkjOPQQDAgNIADBFAiEAqF6L2dTvgQh1tWp4ArdXi7huzc37PI088xD38uqe0RYCIDrz1NbuaeK72u4iKezWE5WuwtxtNIxPPLRfyzpsIZP0"
)!
private let certificatePin = "14513a36518365314811164430276798612b7910e685c90803f086953976db22"

private final class TrustProtectionSpace: URLProtectionSpace, @unchecked Sendable {
    let trust: SecTrust
    init(host: String, trust: SecTrust) {
        self.trust = trust
        super.init(
            host: host, port: 8787, protocol: "https", realm: nil,
            authenticationMethod: NSURLAuthenticationMethodServerTrust)
    }
    required init?(coder: NSCoder) { nil }
    override var serverTrust: SecTrust? { trust }
}

private final class IgnoringSender: NSObject, URLAuthenticationChallengeSender {
    func use(_ credential: URLCredential, for challenge: URLAuthenticationChallenge) {}
    func continueWithoutCredential(for challenge: URLAuthenticationChallenge) {}
    func cancel(_ challenge: URLAuthenticationChallenge) {}
}

private func challenge(host: String) -> URLAuthenticationChallenge {
    let certificate = SecCertificateCreateWithData(nil, certificateDER as CFData)!
    var trust: SecTrust?
    SecTrustCreateWithCertificates(certificate, SecPolicyCreateSSL(true, host as CFString), &trust)
    return URLAuthenticationChallenge(
        protectionSpace: TrustProtectionSpace(host: host, trust: trust!), proposedCredential: nil,
        previousFailureCount: 0, failureResponse: nil, error: nil, sender: IgnoringSender())
}

private func disposition(_ session: PinnedHostSession, host: String) -> URLSession.AuthChallengeDisposition {
    var result: URLSession.AuthChallengeDisposition?
    session.urlSession(URLSession.shared, didReceive: challenge(host: host)) { disposition, _ in result = disposition }
    return result!
}

@Suite("Point Guard certificate pinning")
struct PointGuardPinningTests {
    @Test func pinnedCertificateIsTheOnlyTrustAnchor() {
        let session = PinnedHostSession(endpoint: endpoint, certificateSHA256: certificatePin)
        #expect(disposition(session, host: "100.100.1.2") == .useCredential)
        #expect(!session.identityRejected)
    }

    @Test func pinMismatchCancelsBeforeTheCredentialIsSent() {
        let session = PinnedHostSession(endpoint: endpoint, certificateSHA256: pin)
        #expect(disposition(session, host: "100.100.1.2") == .cancelAuthenticationChallenge)
        #expect(session.identityRejected)
    }

    @Test func challengeFromAnotherHostIsRefused() {
        let session = PinnedHostSession(endpoint: endpoint, certificateSHA256: certificatePin)
        #expect(disposition(session, host: "100.100.1.9") == .cancelAuthenticationChallenge)
    }
}

// MARK: - Model transitions

@MainActor
@Suite("Point Guard paired connection")
struct PointGuardPairedConnectionTests {
    @Test func pairingStoresTrustSavesTheMacAndVerifiesWithTheBearerCredential() async {
        let trust = MemoryTrust()
        let log = BridgeLog()
        let model = makeModel(trust: trust, log: log) { _ in throw MobileError("Mac trust verification is unavailable.") }
        model.pair(PiEnrollmentCode.parse(codeJSON())!)
        await waitUntil { !log.verified.isEmpty }
        #expect(log.enrolled.first?.enrollmentToken == token)
        #expect(trust[endpoint]?.credential == credential)
        #expect(model.pairedMacs.selected?.id == hostId)
        #expect(model.endpoint == endpoint)
        #expect(!model.pairing && model.pairingError == nil)
        // The stored credential and pin are what the connection presents to the paired Mac.
        #expect(log.verified.first?.credential == credential)
        #expect(log.verified.first?.certificateSHA256 == pin)
    }

    @Test func outageRetriesWithoutRequiringRepair() async {
        let trust = MemoryTrust()
        trust[endpoint] = trusted()
        let log = BridgeLog()
        let model = makeModel(trust: trust, log: log) { _ in throw MobileError("Mac trust verification is unavailable.") }
        model.pair(PiEnrollmentCode.parse(codeJSON())!)
        await waitUntil { model.connectionStatus.hasPrefix("Connection lost") }
        #expect(model.connectionStatus == "Connection lost · Point Guard continues on your Mac")
        #expect(!model.repairRequired)
        #expect(
            model.error?.hasSuffix(
                "Check that PurePoint is running on your Mac and that this iPad is on the same Wi-Fi or Tailscale network.")
                == true)
        model.disconnect()
    }

    @Test func revokedDeviceStopsReconnectingUntilRepaired() async {
        let trust = MemoryTrust()
        let log = BridgeLog()
        let model = makeModel(trust: trust, log: log) { _ in
            throw TrustFailure("This iPad’s trust was revoked or lost. Scan a new Mac QR code deliberately.")
        }
        model.pair(PiEnrollmentCode.parse(codeJSON())!)
        await waitUntil { model.repairRequired }
        #expect(model.connectionStatus == "Re-pair with your Mac")
        #expect(model.error == "This iPad’s trust was revoked or lost. Scan a new Mac QR code deliberately.")
        #expect(!model.connected)
        // No retry is scheduled: verification is not attempted again on its own.
        let attempts = log.verified.count
        try? await Task.sleep(nanoseconds: 2_500_000_000)
        #expect(log.verified.count == attempts)
    }

    @Test func missingTrustRequiresRepair() async {
        let trust = MemoryTrust()
        let log = BridgeLog()
        // Verification stays offline so no socket is opened to the fixture address.
        let model = makeModel(trust: trust, log: log) { _ in throw MobileError("offline") }
        model.pair(PiEnrollmentCode.parse(codeJSON())!)
        await waitUntil { !log.verified.isEmpty || model.repairRequired }
        // Losing the Keychain record behaves like a revocation.
        trust[endpoint] = nil
        model.disconnect(); model.connect()
        await waitUntil { model.repairRequired }
        #expect(model.repairRequired)
        #expect(model.error == "No saved device trust. Scan a new Mac QR code.")
    }

    @Test func freshPairingClearsRepairAndSelectingSwitchesMacs() async {
        let trust = MemoryTrust()
        let log = BridgeLog()
        let model = makeModel(trust: trust, log: log) { _ in throw TrustFailure("revoked") }
        model.pair(PiEnrollmentCode.parse(codeJSON())!)
        await waitUntil { model.repairRequired }
        model.bridge.verify = { host, _, _ in log.verify(host); throw MobileError("offline") }
        let other = UUID().uuidString
        let otherEndpoint = "wss://100.100.1.3:8787/v1"
        model.pair(PiEnrollmentCode.parse(codeJSON(endpoint: otherEndpoint, hostId: other))!)
        await waitUntil { model.pairedMacs.selectedId == other }
        #expect(!model.repairRequired)
        #expect(model.endpoint == otherEndpoint && model.pairedMacs.machines.count == 2)
        model.selectMac(hostId)
        #expect(model.endpoint == endpoint)
        model.renameMac(hostId, name: "Studio")
        #expect(model.pairedMacs.selected?.name == "Studio")
        model.forgetMac(hostId)
        #expect(trust[endpoint] == nil)
        #expect(model.pairedMacs.selectedId == other && model.endpoint == otherEndpoint)
        model.disconnect()
    }

    @Test func revokedSocketCloseRequiresRepairAndStopsRetrying() async {
        let trust = MemoryTrust()
        let log = BridgeLog()
        let model = makeModel(trust: trust, log: log) { _ in throw MobileError("Mac trust verification is unavailable.") }
        model.pair(PiEnrollmentCode.parse(codeJSON())!)
        await waitUntil { model.connectionStatus.hasPrefix("Connection lost") }
        // An ordinary drop keeps retrying.
        model.socketFailed(closeCode: 1006, reason: "The network connection was lost.")
        #expect(!model.repairRequired && model.connectionStatus.hasPrefix("Connection lost"))
        // The bridge closes a revoked or rotated device with 4001.
        model.socketFailed(closeCode: PiBridgeTrust.revokedCloseCode, reason: "closed")
        #expect(model.repairRequired && !model.connected)
        #expect(model.connectionStatus == "Re-pair with your Mac")
        #expect(model.error == "Mac trust changed or this iPad was revoked. Scan a new QR code deliberately.")
        let attempts = log.verified.count
        // Neither the retry scheduled by the earlier drop nor reopening Point Guard reconnects it.
        model.connect()
        try? await Task.sleep(nanoseconds: 2_500_000_000)
        #expect(log.verified.count == attempts && model.repairRequired)
    }

    @Test func expiredCodeIsNeverSent() {
        let log = BridgeLog()
        let model = makeModel(trust: MemoryTrust(), log: log) { _ in }
        let past = Date().addingTimeInterval(-60)
        model.pair(PiEnrollmentCode.parse(codeJSON(expiresIn: 1, now: past), now: past)!)
        #expect(model.pairingError == "This QR expired. Create a new code on your Mac.")
        #expect(!model.pairing && log.enrolled.isEmpty)
    }
}

// MARK: - LAN pairing (LANP-1, LANP-3, LANP-4, LANP-5)

private struct AddressVector: Decodable {
    let host: String
    var hostClass: String?
    enum CodingKeys: String, CodingKey { case host, hostClass = "class" }
}
private struct AddressVectors: Decodable { let accept: [AddressVector]; let reject: [AddressVector] }

/// The bridge's table, read from the repository (apps/purepoint-mobile/address-rule/vectors.json).
/// Only readable where the source checkout is (a simulator or the Mac), not on a device.
private let addressVectorsURL = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().appendingPathComponent("purepoint-mobile/address-rule/vectors.json")
private func addressVectors() throws -> AddressVectors {
    try JSONDecoder().decode(AddressVectors.self, from: Data(contentsOf: addressVectorsURL))
}

private func wss(_ host: String) -> String { "wss://" + (host.contains(":") ? "[" + host + "]" : host) + ":8787/v1" }

private final class Flag: @unchecked Sendable {
    private let lock = NSLock()
    private var raised = false
    func set() { lock.lock(); raised = true; lock.unlock() }
    var value: Bool { lock.lock(); defer { lock.unlock() }; return raised }
}

private final class Recorded: @unchecked Sendable {
    private let lock = NSLock()
    private var recorded: [String] = []
    func append(_ value: String) { lock.lock(); recorded.append(value); lock.unlock() }
    var values: [String] { lock.lock(); defer { lock.unlock() }; return recorded }
}

/// Waits until cancelled. Only cancellation ends it: a race that never cancels hangs the test.
private func untilCancelled(_ cancelled: Flag) async throws -> String {
    do { try await Task.sleep(nanoseconds: 3_600 * 1_000_000_000) } catch { cancelled.set(); throw error }
    Issue.record("A losing attempt ran to completion instead of being cancelled")
    throw CancellationError()
}

private func nap(_ milliseconds: UInt64) async { try? await Task.sleep(nanoseconds: milliseconds * 1_000_000) }

@Suite("Point Guard LAN pairing")
struct PointGuardLANPairingTests {
    @Test(.enabled(if: FileManager.default.isReadableFile(atPath: addressVectorsURL.path),
                   "vectors.json is read from the source checkout; run on a simulator or the Mac"))
    func sharedVectorsMatchTheBridge() throws {
        let table = try addressVectors()
        #expect(!table.accept.isEmpty && !table.reject.isEmpty)
        for vector in table.accept {
            #expect(PiConnectionAddress.hostClass(vector.host)?.rawValue == vector.hostClass, "accept \(vector.host)")
            #expect(PiConnectionAddress.url(wss(vector.host)) != nil, "accept URL \(vector.host)")
        }
        for vector in table.reject {
            #expect(PiConnectionAddress.hostClass(vector.host) == nil, "reject \(vector.host)")
            #expect(PiConnectionAddress.url(wss(vector.host)) == nil, "reject URL \(vector.host)")
        }
    }

    @Test func enrollmentCodeCarriesEveryEndpointAndOldCodesStillParse() throws {
        let all = ["wss://studio.local:8787/v1", "wss://192.168.1.20:8787/v1", endpoint]
        let code = try #require(PiEnrollmentCode.parse(codeJSON(endpoints: all)))
        #expect(code.allEndpoints == all && code.endpoint == endpoint)
        #expect(code.isCurrent(), "Re-encoding keeps the endpoints")
        let old = try #require(PiEnrollmentCode.parse(codeJSON()))
        #expect(old.endpoints == nil && old.allEndpoints == [endpoint])
        let lan = "wss://192.168.1.20:8787/v1"
        #expect(PiEnrollmentCode.parse(codeJSON(endpoint: lan, endpoints: [lan])) != nil)
    }

    @Test func enrollmentCodeRejectsUnsafeDuplicateOrUnlistedEndpoints() {
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [endpoint, "wss://8.8.8.8:8787/v1"])) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [endpoint, "wss://169.254.10.20:8787/v1"])) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [endpoint, "wss://[fe80::1]:8787/v1"])) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: ["wss://192.168.1.20:8787/v1"])) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [endpoint, endpoint])) == nil)
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [endpoint, "wss://Studio.local:8787/v1", "wss://studio.local:8787/v1"])) == nil,
                "duplicate by case")
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [endpoint, "wss://[FD12:3456:789a::42]:8787/v1", "wss://[fd12:3456:789a:0::42]:8787/v1"])) == nil,
                "duplicate IPv6 spelling")
        #expect(PiEnrollmentCode.parse(codeJSON(endpoint: "wss://studio.local/v1", endpoints: ["wss://studio.local:443/v1", "wss://studio.local/v1"])) == nil,
                "duplicate default port")
        let mixedCase = PiEnrollmentCode.parse(codeJSON(endpoint: "wss://Studio.local:8787/v1", endpoints: ["wss://Studio.local:8787/v1", endpoint]))
        #expect(mixedCase?.allEndpoints == ["wss://Studio.local:8787/v1", endpoint], "The original strings are kept")
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: [])) == nil)
        let nine = [endpoint] + (1...8).map { "wss://192.168.1.\($0):8787/v1" }
        #expect(PiEnrollmentCode.parse(codeJSON(endpoints: nine)) == nil)
    }

    @Test func savedMacsFromBeforeLANPairingMigrateInPlace() throws {
        let defaults = UserDefaults(suiteName: "PointGuardLANPairingTests." + UUID().uuidString)!
        let stored = #"{"version":1,"machines":[{"id":"\#(hostId)","endpoint":"\#(endpoint)","name":"Studio"}],"selectedId":"\#(hostId)"}"#
        defaults.set(Data(stored.utf8), forKey: PiPairedMacs.storageKey)
        var macs = try #require(PiPairedMacs.load(defaults))
        #expect(macs.version == 1 && macs.selected?.name == "Studio")
        #expect(macs.selected?.endpoints == [endpoint] && macs.selected?.allEndpoints == [endpoint])
        // A re-pair merges by hostId: the name stays and the new code's addresses replace the old.
        let all = ["wss://studio.local:8787/v1", "wss://192.168.1.20:8787/v1", endpoint]
        let merged = macs.remember(hostId: hostId, endpoint: endpoint, endpoints: all)
        #expect(merged.name == "Studio" && merged.allEndpoints == all && macs.machines.count == 1 && macs.valid)
        macs.save(defaults)
        #expect(PiPairedMacs.load(defaults)?.selected?.allEndpoints == all)
        var unsafe = macs
        unsafe.machines[0].endpoints = [endpoint, "wss://8.8.8.8:8787/v1"]
        #expect(!unsafe.valid)
    }

    @Test func trustRecordWithoutEndpointsDecodesWithItsOneEndpoint() throws {
        let data = try JSONSerialization.data(withJSONObject: [
            "version": 1, "endpoint": endpoint, "hostId": hostId, "certificateSHA256": pin, "deviceId": deviceId,
            "clientId": deviceId, "credential": credential,
        ])
        let old = try JSONDecoder().decode(TrustedHost.self, from: data)
        #expect(old.endpoints == [endpoint] && old.valid)
        let code = try #require(PiEnrollmentCode.parse(codeJSON(endpoints: ["wss://192.168.1.20:8787/v1", endpoint])))
        let body = json(["version": 1, "hostId": hostId, "deviceId": deviceId, "clientId": deviceId, "credential": credential])
        let saved = try PiBridgeTrust.trust(enrolled: body, status: 200, code: code)
        #expect(saved.endpoint == endpoint && saved.allEndpoints == code.allEndpoints && saved.valid)
    }

    @Test func raceKeepsTheFirstPinnedSuccessAndCancelsTheRest() async throws {
        let cancelledA = Flag(), cancelledC = Flag()
        let result = try await EndpointRace.first(of: ["a", "b", "c"]) { endpoint -> String in
            switch endpoint {
            case "a": return try await untilCancelled(cancelledA)
            case "b": return "route-b"
            default: return try await untilCancelled(cancelledC)
            }
        }
        #expect(result.endpoint == "b" && result.value == "route-b")
        #expect(cancelledA.value && cancelledC.value, "Every other attempt is cancelled once one wins")
    }

    @Test func pinMismatchNeverWinsEvenWhenFastest() async throws {
        let result = try await EndpointRace.first(of: ["impostor", "mac"]) { endpoint -> String in
            if endpoint == "impostor" {
                throw EndpointFailure(kind: .pinMismatch, endpoint: endpoint, underlying: URLError(.cancelled))
            }
            return "verified"
        }
        #expect(result.endpoint == "mac")
    }

    @Test func lateSecondSuccessIsDiscarded() async throws {
        let discarded = Recorded()
        // Neither attempt observes cancellation, so both succeed; either may finish first.
        let result = try await EndpointRace.first(of: ["a", "b"], attempt: { endpoint -> String in endpoint },
                                                  discard: { discarded.append($0) })
        #expect(result.value == result.endpoint)
        #expect(discarded.values == [result.endpoint == "a" ? "b" : "a"], "Only the losing success is discarded")
    }

    @Test func allFailuresReportTheMostInformativeError() async {
        await #expect(throws: EndpointFailure.self) {
            _ = try await EndpointRace.first(of: ["a"]) { _ -> String in throw URLError(.timedOut) }
        }
        do {
            _ = try await EndpointRace.first(of: ["lan", "local", "tailnet"]) { endpoint -> String in
                switch endpoint {
                case "lan": throw URLError(.cannotConnectToHost)
                case "local": throw TrustFailure("revoked")
                default:
                    await nap(30)
                    throw EndpointFailure(kind: .pinMismatch, endpoint: endpoint, underlying: URLError(.cancelled))
                }
            }
            Issue.record("Every endpoint failed")
        } catch let failure as EndpointFailure {
            #expect(failure.kind == .pinMismatch && failure.endpoint == "tailnet")
        } catch { Issue.record("Unexpected \(error)") }
        do {
            _ = try await EndpointRace.first(of: ["lan", "local"]) { endpoint -> String in
                if endpoint == "lan" { throw URLError(.timedOut) }
                throw TrustFailure("Saved Mac identity changed. Scan a new QR code deliberately.")
            }
            Issue.record("Every endpoint failed")
        } catch let failure as EndpointFailure {
            #expect(failure.kind == .trust)
        } catch { Issue.record("Unexpected \(error)") }
    }
}

@MainActor
@Suite("Point Guard LAN reconnect")
struct PointGuardLANReconnectTests {
    @Test func pairingSavesEveryEndpointAndReconnectTriesThemAll() async throws {
        let trust = MemoryTrust()
        let log = BridgeLog()
        let tried = Addresses()
        let model = makeModel(trust: trust, log: log) { _ in throw MobileError("offline") }
        model.bridge.verify = { host, address, _ in tried.add(address); log.verify(host); throw MobileError("offline") }
        let all = ["wss://studio.local:8787/v1", "wss://192.168.1.20:8787/v1", endpoint]
        model.pair(try #require(PiEnrollmentCode.parse(codeJSON(endpoints: all))))
        await waitUntil { tried.values.count >= all.count }
        #expect(trust[endpoint]?.allEndpoints == all, "Trust stays keyed by the compatibility endpoint")
        #expect(model.pairedMacs.selected?.allEndpoints == all)
        #expect(Set(tried.values.prefix(all.count)) == Set(all))
        model.disconnect()
    }

    @Test func pinMismatchOnEveryEndpointRequiresRepair() async throws {
        let trust = MemoryTrust()
        let log = BridgeLog()
        let model = makeModel(trust: trust, log: log) { _ in throw MobileError("offline") }
        model.bridge.verify = { host, address, _ in
            log.verify(host)
            if address == endpoint { throw EndpointFailure(kind: .pinMismatch, endpoint: address, underlying: URLError(.cancelled)) }
            throw MobileError("offline")
        }
        model.pair(try #require(PiEnrollmentCode.parse(codeJSON(endpoints: ["wss://192.168.1.20:8787/v1", endpoint]))))
        await waitUntil { model.repairRequired }
        #expect(model.repairRequired)
        #expect(model.error == "Mac certificate changed. Scan a new QR code deliberately.")
    }
}

private final class Addresses: @unchecked Sendable {
    private let lock = NSLock()
    private var list: [String] = []
    func add(_ value: String) { lock.lock(); list.append(value); lock.unlock() }
    var values: [String] { lock.lock(); defer { lock.unlock() }; return list }
}
#endif
