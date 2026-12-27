import XCTest

/// Scanning a mesh invite in Devices opens the join sheet (MESH-PHONE; #597 review finding 1): the
/// scanner sheet closes first, and the join sheet presents once it has.
@MainActor
final class MeshJoinScanTests: XCTestCase {
    /// docs/reference/fixtures/mesh-invite's first valid invite, live for the next four minutes.
    private func invite() -> String {
        let expires = Int(Date().timeIntervalSince1970) + 240
        return #"{"type":"pu-mesh-invite","version":1,"mesh_id":"x-abcdefghijklmnop","root_sha256":"825a5feb71d0941a71ca8b6c637bf92eb736c01c1f7aaeac206eac9e5245d23b","computer":"m-qrstuvwxyz234567","name":"studio","endpoints":["192.168.1.20:47950","studio.local:47950"],"hub":["hub.example.com:47950"],"token":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8","expires_at":\#(expires)}"#
    }

    override func setUpWithError() throws {
        try super.setUpWithError()
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .phone, "The iPhone app's Devices.")
        continueAfterFailure = false
    }

    func testGivenAScannedInviteTheJoinSheetShouldOpen() {
        let app = XCUIApplication()
        app.launchEnvironment["PUREPOINT_TEST_SCAN"] = invite()
        app.launch()
        let connect = app.buttons["welcome-connect"]
        XCTAssertTrue(connect.waitForExistence(timeout: 10), "with no computer, the app offers to connect one")
        connect.tap()
        let scan = app.buttons["devices-add-scan"]
        XCTAssertTrue(scan.waitForExistence(timeout: 10))
        scan.tap()
        let testScan = app.buttons["test-scan"]
        XCTAssertTrue(testScan.waitForExistence(timeout: 10))
        testScan.tap()
        XCTAssertTrue(app.textFields["mesh-join-name"].waitForExistence(timeout: 10), "the join sheet shows the name to join as")
        let computer = app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS 'studio'")).firstMatch
        XCTAssertTrue(computer.exists, "for the inviting computer")
        XCTAssertFalse(app.descendants(matching: .any)["mesh-key-mode"].exists, "and no key mode")
    }
}
