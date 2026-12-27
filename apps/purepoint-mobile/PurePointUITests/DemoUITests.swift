import XCTest

/// With no computer connected the app offers two ways in, and the demo is one of them.
@MainActor
final class DemoUITests: XCTestCase {
    private let app = XCUIApplication()

    override func setUp() {
        super.setUp()
        continueAfterFailure = false
        app.launch()
    }

    private func capture(_ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot())
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }
    private func row(_ name: String) -> XCUIElement {
        app.descendants(matching: .any).matching(NSPredicate(format: "label CONTAINS %@", name)).firstMatch
    }

    func testGivenNoComputerTheDemoShouldOpenAnswerAndClose() {
        let demo = app.buttons["welcome-demo"]
        XCTAssertTrue(demo.waitForExistence(timeout: 15))
        XCTAssertTrue(app.buttons["welcome-connect"].exists)
        XCTAssertFalse(app.buttons["demo-exit"].exists, "nothing starts by itself")
        capture("Welcome")
        demo.tap()

        XCTAssertTrue(app.buttons["demo-connect"].waitForExistence(timeout: 10), "the demo says it is one")
        let agent = row("Refund webhooks")
        XCTAssertTrue(agent.waitForExistence(timeout: 10))
        capture("Demo home")
        agent.tap()
        let allow = app.buttons["Allow"]
        XCTAssertTrue(allow.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["demo-connect"].exists, "on an agent too")
        capture("Demo permission")
        allow.tap()
        XCTAssertTrue(row("The branch is ready for you to review").waitForExistence(timeout: 10))
        capture("Demo answered")

        app.buttons["demo-connect"].tap()
        XCTAssertTrue(app.buttons["devices-add-scan"].waitForExistence(timeout: 10))
        app.buttons["Done"].tap()
        app.buttons["demo-exit"].tap()
        XCTAssertTrue(demo.waitForExistence(timeout: 10))
    }
}
