import XCTest
@testable import PurePoint

/// Devices' one scanner and paste field on the iPhone (MESH-PHONE wiring): a pairing code still
/// pairs a computer's bridge, and a mesh invite (docs/reference/fixtures/mesh-invite) starts a join.
final class PhoneScanTests: XCTestCase {
    private static let fixture = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("docs/reference/fixtures/mesh-invite/invites.json")

    private struct Invites: Decodable {
        struct Valid: Decodable { let payload: String }
        let now: Int64
        let valid: [Valid]
    }

    private func invites() throws -> Invites {
        // The fixture is read from the source tree, which a test run on a device cannot see.
        try XCTSkipUnless(FileManager.default.isReadableFile(atPath: Self.fixture.path),
                          "the shared fixture is only readable from the source tree (simulator)")
        return try JSONDecoder().decode(Invites.self, from: Data(contentsOf: Self.fixture))
    }

    private func message(_ result: Result<PhoneScan, PhoneScan.Failure>) -> String? {
        if case let .failure(failure) = result { return failure.message }
        return nil
    }

    func testGivenAnInviteScannedOrPastedItShouldStartAJoin() throws {
        let fixture = try invites()
        let now = Date(timeIntervalSince1970: TimeInterval(fixture.now))
        let payload = try XCTUnwrap(fixture.valid.first?.payload)
        for input in [payload, "\n " + payload + " \n"] {
            for source in [PairingSource.scanned, .pasted] {
                guard case let .meshInvite(invite) = try PhoneScan.read(input, from: source, now: now).get() else {
                    return XCTFail("not an invite: \(source)")
                }
                XCTAssertEqual(invite.name, "studio")
                XCTAssertEqual(invite.computer, "m-qrstuvwxyz234567")
            }
        }
    }

    func testGivenAnInviteThatFailsItsChecksItShouldSayWhy() throws {
        let fixture = try invites()
        let payload = try XCTUnwrap(fixture.valid.first?.payload)
        let later = Date(timeIntervalSince1970: TimeInterval(fixture.now + 3600))
        XCTAssertEqual(message(PhoneScan.read(payload, from: .scanned, now: later)), MeshInvite.Refusal.expired.message)
        let newer = payload.replacingOccurrences(of: #""version":1"#, with: #""version":2"#)
        XCTAssertEqual(message(PhoneScan.read(newer, from: .scanned, now: later)), MeshInvite.Refusal.version.message)
    }

    func testGivenNeitherItShouldKeepThePairingCodesMessage() {
        XCTAssertEqual(message(PhoneScan.read("hello", from: .pasted)), PairingInputFailure.missingPrefix.message)
        XCTAssertEqual(message(PhoneScan.read("{}", from: .scanned)), PairingInputFailure.invalid.message)
        XCTAssertEqual(message(PhoneScan.read(String(repeating: "x", count: 5000), from: .pasted)),
                       PairingInputFailure.oversized.message)
    }

    func testGivenAPairingCodeItShouldStillPair() throws {
        let code = "{\"type\":\"pi-mobile-pairing\",\"version\":1,\"endpoint\":\"wss://100.94.14.74:8787/v1\",\"hostId\":\"550e8400-e29b-41d4-a716-446655440000\",\"certificateSHA256\":\"" + String(repeating: "a", count: 64) + "\",\"enrollmentToken\":\"" + String(repeating: "b", count: 43) + "\",\"expiresAt\":" + String(Int64(Date().timeIntervalSince1970 * 1000) + 120_000) + "}"
        guard case let .pairing(pairing) = try PhoneScan.read(code, from: .scanned).get() else { return XCTFail("not a pairing code") }
        XCTAssertEqual(pairing.hostId, "550e8400-e29b-41d4-a716-446655440000")
        guard case .pairing = try PhoneScan.read("purepoint-pair:" + code, from: .pasted).get() else { return XCTFail("not a pairing code") }
    }
}
