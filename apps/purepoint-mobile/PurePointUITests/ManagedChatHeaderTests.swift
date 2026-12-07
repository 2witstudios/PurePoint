import UIKit
import XCTest

@MainActor
final class ManagedChatHeaderTests: XCTestCase {
    private let app = XCUIApplication()
    private var back: XCUIElement { app.buttons["managed-chat-back"] }
    private var more: XCUIElement { app.buttons["managed-chat-more"] }
    private var add: XCUIElement { app.buttons["managed-chat-new-tab"] }
    /// The context line is a button that opens Usage, read as "Project …, branch …, machine …".
    private var context: XCUIElement { app.buttons["managed-chat-context"] }
    private var meter: XCUIElement { app.descendants(matching: .any)["managed-chat-context-meter"].firstMatch }

    override func setUpWithError() throws {
        try super.setUpWithError()
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .phone, "Requires the iPhone managed chat header.")
        continueAfterFailure = false
    }

    func testFreshRootChatShowsCompactControls() {
        launch("fresh")
        XCTAssertEqual(context.label, "Project PurePoint, machine Mac Studio")
        XCTAssertTrue(tab(0, 0).waitForExistence(timeout: 5))
        XCTAssertTrue(tab(0, 0).isSelected)
        XCTAssertFalse(meter.exists)
        XCTAssertTrue(app.staticTexts["What are we working on?"].exists)
        assertCompactControls()
        capture("iPhone managed chat · fresh root")
    }

    func testActiveWorkspacePlacementSelectionAndReopen() {
        launch("active", narrow: true)
        XCTAssertEqual(context.label, "Project PurePoint, branch pu/chat, machine Mac Studio")
        assertCompactControls()
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        XCTAssertEqual(meter.value as? String, "38%")
        let first = tab(0, 0), second = tab(0, 1), far = tab(1, 7)
        XCTAssertTrue(first.isSelected)
        XCTAssertTrue(second.isHittable)
        XCTAssertLessThan(first.frame.midX, second.frame.midX)
        XCTAssertGreaterThanOrEqual(add.frame.minX - back.frame.maxX, 180)
        XCTAssertEqual(add.frame.maxX - back.frame.minX, 320, accuracy: 2)
        XCTAssertTrue(app.staticTexts["Read the fixture and check the saved tabs."].exists)
        capture("iPhone managed chat · active workspace at 320 points")

        let strip = app.scrollViews["managed-chat-tabs"]
        XCTAssertTrue(strip.exists)
        strip.swipeLeft(velocity: .slow)
        XCTAssertTrue(first.isSelected, "A drag only scrolls the strip.")
        if !far.isHittable { strip.swipeLeft() }
        XCTAssertTrue(far.isHittable)
        far.tap()
        waitUntil { far.isSelected && !self.meter.exists }

        more.tap()
        XCTAssertTrue(app.buttons["Split Below"].waitForExistence(timeout: 5))
        app.buttons["Workspace tabs"].tap()
        XCTAssertTrue(menuTab("Prepare regression evidence").exists, "More exposes full tab names.")
        XCTAssertFalse(menuTab("Separate agent").exists)
        menuTab("Reopen fixture").tap()
        XCTAssertTrue(tab(1, 6).wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertTrue(add.wait(for: \.isEnabled, toEqual: true, timeout: 10))
        openSplitDialog()
        app.buttons["Close"].tap()
        XCTAssertFalse(tab(2, 10).exists, "Cancel leaves the saved layout intact.")

        add.tap()
        XCTAssertTrue(app.staticTexts["New Tab"].waitForExistence(timeout: 5))
        app.buttons["Codex"].tap()
        let created = tab(1, 10)
        waitUntil { created.exists && created.isSelected }

        openSplitDialog()
        app.buttons["Codex"].tap()
        let split = tab(2, 11)
        waitUntil { split.exists && split.isSelected }
        XCTAssertTrue(created.exists)
        addNewAgentSeparately()
        waitUntil { self.tab(0, 0).exists && self.tab(0, 0).label == "Codex 12" }
        XCTAssertFalse(split.exists)
        XCTAssertTrue(app.staticTexts["What are we working on?"].waitForExistence(timeout: 5))

        back.tap()
        XCTAssertTrue(app.buttons["Open fixture workspace"].waitForExistence(timeout: 5))
        relaunchWorkspace()
        XCTAssertTrue(split.wait(for: \.isSelected, toEqual: true, timeout: 15))
        XCTAssertTrue(created.exists)
        capture("iPhone managed chat · saved split after reopen")
        more.tap()
        app.buttons["Workspace tabs"].tap()
        XCTAssertTrue(menuTab("Review diff").waitForExistence(timeout: 5))
        XCTAssertFalse(menuTab("Codex 12").exists, "Separate launch must leave the source workspace alone.")
        menuTab("Review diff").tap()
        waitUntil { first.isSelected && self.meter.exists }
    }

    func testMoreInDarkNativeMenuAndViewGrant() {
        launch("active")
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        more.tap()
        XCTAssertTrue(app.buttons["Split Below"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Usage"].exists)
        XCTAssertTrue(app.staticTexts["PurePoint · pu/chat · Mac Studio"].exists)
        capture("iPhone managed chat · More open")
        app.buttons["Stop agent…"].tap()
        let stop = app.buttons["Stop agent"]
        XCTAssertTrue(stop.waitForExistence(timeout: 5))
        let cancel = app.buttons["Cancel"]
        if cancel.exists {
            cancel.tap()
        } else {
            // iOS can present this confirmation as a popover dismissed by an outside tap.
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.08, dy: 0.70)).tap()
        }
        waitUntil { !stop.exists }
        app.terminate()

        launch("view")
        XCTAssertFalse(add.isEnabled)
        XCTAssertTrue(app.staticTexts["Read the fixture and check the saved tabs."].waitForExistence(timeout: 5))
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        more.tap()
        if !app.buttons["Workspace tabs"].waitForExistence(timeout: 2) {
            // The navigation transition can consume the first tap before the native menu mounts.
            more.tap()
        }
        XCTAssertTrue(app.buttons["Usage"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Split Below"].exists)
        XCTAssertFalse(app.buttons["New Agent"].exists)
        XCTAssertFalse(app.buttons["Stop agent…"].exists)
        app.buttons["Workspace tabs"].tap()
        menuTab("Notes").tap()
        XCTAssertTrue(tab(0, 1).wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertTrue(meter.waitForNonExistence(timeout: 10))
        back.tap()
        XCTAssertTrue(app.buttons["Open fixture workspace"].waitForExistence(timeout: 5))
        relaunchWorkspace()
        XCTAssertTrue(tab(0, 0).wait(for: \.isSelected, toEqual: true, timeout: 15))
        XCTAssertTrue(meter.waitForExistence(timeout: 10))
    }

    /// VIS-A, CL-B: the context line opens Usage as a sheet with Done; opening it asks for the
    /// context breakdown, which it shows.
    func testContextLineOpensUsageAsASheetWithTheBreakdown() {
        launch("actions")
        XCTAssertTrue(context.waitForExistence(timeout: 5))
        XCTAssertEqual(context.label, "Project PurePoint, branch pu/chat, machine Mac Studio")
        context.tap()
        let done = app.buttons["Done"]
        XCTAssertTrue(done.waitForExistence(timeout: 5), "Usage opens as a sheet with Done")
        XCTAssertTrue(app.staticTexts["context used"].exists)
        XCTAssertTrue(labelled("System prompt").waitForExistence(timeout: 5), "the breakdown the agent returned")
        capture("iPhone managed chat · Usage sheet")
        done.tap()
        XCTAssertTrue(done.waitForNonExistence(timeout: 5))
    }

    /// SES-C, SES-B: long-press on a user message lists Copy, the agent's rewind options and
    /// Fork from here.
    func testLongPressOnAUserMessageListsCopyRewindAndFork() {
        launch("actions")
        let bubble = labelled("Your message: Try it with a cache. Actions available")
        XCTAssertTrue(bubble.waitForExistence(timeout: 10))
        bubble.press(forDuration: 1.2)
        XCTAssertTrue(app.buttons["Copy"].waitForExistence(timeout: 5))
        XCTAssertTrue(labelled("Rewind conversation", type: .button).exists)
        XCTAssertTrue(app.buttons["Fork from here"].exists)
        capture("iPhone managed chat · message actions")
    }

    /// CX-D: ⋯ › Review… opens a sheet listing the daemon's review sources, on the recorded base.
    func testReviewOpensASheetFromTheDaemonsSources() {
        launch("actions")
        XCTAssertTrue(meter.waitForExistence(timeout: 10))
        more.tap()
        let review = app.buttons["Review…"]
        if !review.waitForExistence(timeout: 3) { more.tap() }
        XCTAssertTrue(review.waitForExistence(timeout: 5))
        review.tap()
        XCTAssertTrue(app.buttons["Start review"].waitForExistence(timeout: 5))
        XCTAssertTrue(labelled("main (recorded base)").waitForExistence(timeout: 5), "conversation_review_sources' base")
        XCTAssertTrue(app.buttons["Done"].exists)
        capture("iPhone managed chat · Review sheet")
    }

    func testSelectedTabCanOpenWhenAgentArrivesInInventory() {
        launch("inventory-gap")
        let notes = tab(0, 1)
        XCTAssertTrue(notes.wait(for: \.label, toEqual: "ag-second", timeout: 10))
        notes.tap()
        XCTAssertTrue(app.staticTexts["ag-second"].waitForExistence(timeout: 10))
        more.tap()
        let refresh = app.buttons["Refresh"]
        XCTAssertTrue(refresh.waitForExistence(timeout: 10))
        refresh.tap()
        XCTAssertTrue(notes.wait(for: \.label, toEqual: "Notes", timeout: 10))
        notes.tap()
        XCTAssertTrue(app.staticTexts["Read the fixture and check the saved tabs."].waitForExistence(timeout: 10))
        XCTAssertTrue(notes.isSelected)
        XCTAssertTrue(meter.waitForNonExistence(timeout: 10))
    }

    private func launch(_ mode: String, narrow: Bool = false) {
        app.launchEnvironment = [
            "PUREPOINT_MANAGED_CHAT_FIXTURE": mode,
            "PUREPOINT_MANAGED_CHAT_SESSION": UUID().uuidString,
        ]
        if narrow { app.launchEnvironment["PUREPOINT_MANAGED_CHAT_WIDTH"] = "320" }
        openFixture()
    }

    private func relaunchWorkspace() {
        app.terminate()
        openFixture()
    }

    private func openFixture() {
        app.launch()
        XCTAssertTrue(back.waitForExistence(timeout: 20))
    }

    private func tab(_ pane: Int, _ surface: Int) -> XCUIElement {
        app.buttons["managed-tab-\(pane)-\(surface)"]
    }

    private func menuTab(_ title: String) -> XCUIElement {
        app.collectionViews.buttons.matching(NSPredicate(format: "label == %@", title)).firstMatch
    }

    private func assertCompactControls() {
        XCTAssertTrue(back.isHittable)
        XCTAssertTrue(more.isHittable)
        XCTAssertTrue(add.isHittable)
        XCTAssertEqual(back.frame.midY, more.frame.midY, accuracy: 1)
        XCTAssertLessThanOrEqual(add.frame.maxY - back.frame.minY, 72)
        XCTAssertLessThanOrEqual(back.frame.maxY, add.frame.minY + 1)
        XCTAssertFalse(app.staticTexts["Ready"].exists)
    }

    private func openSplitDialog() {
        more.tap()
        let split = app.buttons["Split Below"]
        XCTAssertTrue(split.wait(for: \.isHittable, toEqual: true, timeout: 10))
        XCTAssertTrue(split.isEnabled)
        split.tap()
        XCTAssertTrue(app.staticTexts["Split Below"].waitForExistence(timeout: 10))
    }

    private func addNewAgentSeparately() {
        more.tap()
        app.buttons["New Agent"].tap()
        XCTAssertTrue(app.staticTexts["New Agent"].waitForExistence(timeout: 5))
        app.buttons["Codex"].tap()
    }

    private func labelled(_ text: String, type: XCUIElement.ElementType = .any) -> XCUIElement {
        app.descendants(matching: type).matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    private func waitUntil(_ condition: @escaping () -> Bool, file: StaticString = #filePath, line: UInt = #line) {
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 8), .completed, file: file, line: line)
    }

    private func capture(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
