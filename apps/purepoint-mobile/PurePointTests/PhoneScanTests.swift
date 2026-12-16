import XCTest
@testable import PurePoint

/// Devices' one scanner and paste field on the iPhone (MESH-PHONE wiring, C47): a mesh invite
/// (docs/reference/fixtures/mesh-invite) starts a join, and nothing else is read.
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

    private func message(_ result: Result<MeshInvite, PhoneScan.Failure>) -> String? {
        if case let .failure(failure) = result { return failure.message }
        return nil
    }

    func testGivenAnInviteScannedOrPastedItShouldStartAJoin() throws {
        let fixture = try invites()
        let now = Date(timeIntervalSince1970: TimeInterval(fixture.now))
        let payload = try XCTUnwrap(fixture.valid.first?.payload)
        for input in [payload, "\n " + payload + " \n"] {
            let invite = try PhoneScan.read(input, now: now).get()
            XCTAssertEqual(invite.name, "studio")
            XCTAssertEqual(invite.computer, "m-qrstuvwxyz234567")
        }
    }

    func testGivenAnInviteThatFailsItsChecksItShouldSayWhy() throws {
        let fixture = try invites()
        let payload = try XCTUnwrap(fixture.valid.first?.payload)
        let later = Date(timeIntervalSince1970: TimeInterval(fixture.now + 3600))
        XCTAssertEqual(message(PhoneScan.read(payload, now: later)), MeshInvite.Refusal.expired.message)
        let newer = payload.replacingOccurrences(of: #""version":1"#, with: #""version":2"#)
        XCTAssertEqual(message(PhoneScan.read(newer, now: later)), MeshInvite.Refusal.version.message)
    }

    func testGivenAnythingElseItShouldSayItIsNoInvite() {
        XCTAssertEqual(message(PhoneScan.read("hello")), MeshInvite.Refusal.malformed.message)
        XCTAssertEqual(message(PhoneScan.read(String(repeating: "x", count: 9000))), MeshInvite.Refusal.malformed.message)
        let pairingCode = #"{"type":"pi-mobile-pairing","version":1,"endpoint":"wss://100.94.14.74:8787/v1"}"#
        XCTAssertEqual(message(PhoneScan.read(pairingCode)), MeshInvite.Refusal.type.message,
                       "the deleted LAN pairing code is no longer read (C47)")
    }
}
