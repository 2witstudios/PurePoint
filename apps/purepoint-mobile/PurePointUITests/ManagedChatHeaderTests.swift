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
    /// The fixture's user message, read with its VoiceOver label.
    private var fixtureMessage: XCUIElement {
        app.staticTexts["Your message: Read the fixture and check the saved tabs. Actions available"]
    }
    private var meter: XCUIElement { app.descendants(matching: .any)["managed-chat-context-meter"].firstMatch }

    override func setUpWithError() throws {
        try super.setUpWithError()
        try skipIfQuarantined("MESH-ISSUE.117: these header UI tests failed unrelated PRs at random on CI runners")
        continueAfterFailure = false
    }

    func testFreshRootChatShowsCompactControls() {
        launch("fresh")
        XCTAssertTrue(context.wait(for: \.label, toEqual: "Project PurePoint, machine Mac Studio", timeout: 10))
        XCTAssertTrue(tab(0, 0).waitForExistence(timeout: 5))
        XCTAssertTrue(tab(0, 0).wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertFalse(meter.exists)
        XCTAssertTrue(app.staticTexts["What are we working on?"].waitForExistence(timeout: 10))
        assertCompactControls()
        capture("iPhone managed chat · fresh root")
    }

    /// A chat in a machine's Home has the same two rows. Its tabs are Home's agents.
    func testHomeChatHasTheSameHeader() {
        launch("home")
        XCTAssertTrue(context.wait(for: \.label, toEqual: "Project Home, machine Mac Studio", timeout: 10))
        assertCompactControls()
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        let first = tab(0, 0), second = tab(0, 2)
        XCTAssertTrue(first.wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertEqual(second.label, "Notes")
        capture("iPhone Home chat")
        second.tap()
        XCTAssertTrue(second.wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertFalse(first.isSelected)
        more.tap()
        XCTAssertTrue(app.buttons["New Agent"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Split Below"].exists, "Home has no saved panes to split.")
    }

    /// A terminal has the same two rows, with its workspace's saved tabs.
    func testTerminalHasTheSameHeader() {
        launch("terminal")
        // Without usage to open, the place is text.
        XCTAssertTrue(
            app.staticTexts["managed-chat-context"].wait(for: \.label, toEqual: "Project PurePoint, branch pu/chat, machine Mac Studio", timeout: 10))
        XCTAssertTrue(add.wait(for: \.isEnabled, toEqual: true, timeout: 10))
        assertCompactControls()
        XCTAssertFalse(meter.exists)
        XCTAssertTrue(tab(0, 0).wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertTrue(tab(0, 1).exists)
        capture("iPhone terminal")
        more.tap()
        XCTAssertTrue(app.buttons["Split Below"].waitForExistence(timeout: 5))
    }

    func testActiveWorkspacePlacementSelectionAndReopen() {
        launch("active", narrow: true)
        XCTAssertTrue(
            context.wait(for: \.label, toEqual: "Project PurePoint, branch pu/chat, machine Mac Studio", timeout: 10))
        assertCompactControls()
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        XCTAssertEqual(meter.value as? String, "38%")
        let first = tab(0, 0), second = tab(0, 1), far = tab(1, 7)
        XCTAssertTrue(first.wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertTrue(second.wait(for: \.isHittable, toEqual: true, timeout: 10))
        XCTAssertLessThan(first.frame.midX, second.frame.midX)
        XCTAssertGreaterThanOrEqual(add.frame.minX - back.frame.maxX, 180)
        XCTAssertEqual(add.frame.maxX - back.frame.minX, 320, accuracy: 2)
        XCTAssertTrue(fixtureMessage.waitForExistence(timeout: 10))
        capture("iPhone managed chat · active workspace at 320 points")

        let strip = app.scrollViews["managed-chat-tabs"]
        XCTAssertTrue(strip.waitForExistence(timeout: 10))
        strip.swipeLeft(velocity: .slow)
        XCTAssertTrue(first.isSelected, "A drag only scrolls the strip.")
        if !far.wait(for: \.isHittable, toEqual: true, timeout: 2) { strip.swipeLeft() }
        // The strip decelerates after a swipe; wait for the tab to settle in view.
        XCTAssertTrue(far.wait(for: \.isHittable, toEqual: true, timeout: 10))
        far.tap()
        waitUntil { far.isSelected && !self.meter.exists }

        more.tap()
        XCTAssertTrue(app.buttons["Split Below"].waitForExistence(timeout: 5))
        app.buttons["Workspace tabs"].tap()
        // The native menu mounts after the tap; checking at once races its presentation.
        XCTAssertTrue(menuTab("Prepare regression evidence").waitForExistence(timeout: 5), "More exposes full tab names.")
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
        XCTAssertTrue(split.waitForNonExistence(timeout: 10))
        XCTAssertTrue(app.staticTexts["What are we working on?"].waitForExistence(timeout: 5))

        back.tap()
        XCTAssertTrue(app.buttons["Open fixture workspace"].waitForExistence(timeout: 5))
        relaunchWorkspace()
        XCTAssertTrue(split.wait(for: \.isSelected, toEqual: true, timeout: 15))
        XCTAssertTrue(created.waitForExistence(timeout: 10))
        capture("iPhone managed chat · saved split after reopen")
        more.tap()
        app.buttons["Workspace tabs"].tap()
        XCTAssertTrue(menuTab("Review diff").waitForExistence(timeout: 5))
        XCTAssertFalse(menuTab("Codex 12").exists, "Separate launch must leave the source workspace alone.")
        menuTab("Review diff").tap()
        waitUntil { first.isSelected && self.meter.exists }
    }

    /// MESH-ISSUE.115: a new tab says which machine its agent starts on, and offers the others.
    func testNewTabShowsItsMachineAndOffersTheOthers() {
        launch("locations")
        XCTAssertTrue(add.wait(for: \.isEnabled, toEqual: true, timeout: 10))
        add.tap()
        XCTAssertTrue(app.staticTexts["New Tab"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["Location"].exists)
        let location = labelled("Mac Studio", type: .button)
        XCTAssertTrue(location.waitForExistence(timeout: 5))
        XCTAssertFalse(labelled("own workspace", type: .staticText).exists)
        capture("iPhone new tab · its own machine")

        location.tap()
        tapMenuItem(app.buttons["MacBook"].firstMatch)
        XCTAssertTrue(app.staticTexts["Opens in its own workspace on MacBook."].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["MacBook · PurePoint · root"].exists)
        XCTAssertTrue(app.buttons["Codex"].waitForExistence(timeout: 5))
        capture("iPhone new tab · another machine")
    }

    func testMoreInDarkNativeMenuAndViewGrant() {
        launch("active")
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        more.tap()
        XCTAssertTrue(app.buttons["Split Below"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Usage"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["PurePoint · pu/chat · Mac Studio"].waitForExistence(timeout: 5))
        capture("iPhone managed chat · More open")
        app.buttons["Remove agent…"].tap()
        let remove = app.buttons["Remove agent"]
        XCTAssertTrue(remove.waitForExistence(timeout: 5))
        let cancel = app.buttons["Cancel"]
        if cancel.exists {
            cancel.tap()
        } else {
            // iOS can present this confirmation as a popover dismissed by an outside tap.
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.08, dy: 0.70)).tap()
        }
        waitUntil { !remove.exists }
        app.terminate()

        launch("view")
        XCTAssertTrue(add.waitForExistence(timeout: 10))
        XCTAssertTrue(add.wait(for: \.isEnabled, toEqual: false, timeout: 10), "A view grant cannot add tabs.")
        XCTAssertTrue(fixtureMessage.waitForExistence(timeout: 5))
        XCTAssertTrue(meter.waitForExistence(timeout: 5))
        more.tap()
        if !app.buttons["Workspace tabs"].waitForExistence(timeout: 2) {
            // The navigation transition can consume the first tap before the native menu mounts.
            more.tap()
        }
        XCTAssertTrue(app.buttons["Usage"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Split Below"].exists)
        XCTAssertFalse(app.buttons["New Agent"].exists)
        XCTAssertFalse(app.buttons["Remove agent…"].exists)
        app.buttons["Workspace tabs"].tap()
        XCTAssertTrue(menuTab("Notes").waitForExistence(timeout: 5))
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
        tapMenuItem(app.buttons["Refresh"])
        XCTAssertTrue(notes.wait(for: \.label, toEqual: "Notes", timeout: 15))
        notes.tap()
        XCTAssertTrue(fixtureMessage.waitForExistence(timeout: 10))
        XCTAssertTrue(notes.wait(for: \.isSelected, toEqual: true, timeout: 10))
        XCTAssertTrue(meter.waitForNonExistence(timeout: 10))
    }

    /// Test quarantine (AOPS-3): skips a known-flaky test, named by its issue code, unless the
    /// run sets PU_RUN_QUARANTINED=1 (the nightly Build & Test passes it as
    /// TEST_RUNNER_PU_RUN_QUARANTINED).
    private func skipIfQuarantined(_ reason: String) throws {
        if ProcessInfo.processInfo.environment["PU_RUN_QUARANTINED"] != "1" {
            throw XCTSkip(reason)
        }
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
        XCTAssertTrue(back.wait(for: \.isHittable, toEqual: true, timeout: 10))
        XCTAssertTrue(more.wait(for: \.isHittable, toEqual: true, timeout: 10))
        XCTAssertTrue(add.wait(for: \.isHittable, toEqual: true, timeout: 10))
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

    /// Tap an item in the native More menu once the menu has settled. A tap
    /// while the menu is still presenting can be swallowed; the menu then stays
    /// open, so tap again.
    private func tapMenuItem(_ item: XCUIElement, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertTrue(item.wait(for: \.isHittable, toEqual: true, timeout: 10), file: file, line: line)
        item.tap()
        if !item.waitForNonExistence(timeout: 3), item.isHittable { item.tap() }
    }

    private func waitUntil(_ condition: @escaping () -> Bool, file: StaticString = #filePath, line: UInt = #line) {
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate { _, _ in condition() }, object: nil)
        // Matches the tab-selection waits above; a loaded CI simulator can take longer than 8 s.
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 15), .completed, file: file, line: line)
    }

    private func capture(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
