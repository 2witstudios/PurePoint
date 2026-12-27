//
//  purepoint_macosUITests.swift
//  purepoint-macosUITests
//
//  Created by Jonathan Woodall on 2/28/26.
//

import AppKit
import XCTest

final class purepoint_macosUITests: XCTestCase {

    override func setUpWithError() throws {
        // Put setup code here. This method is called before the invocation of each test method in the class.

        // In UI tests it is usually best to stop immediately when a failure occurs.
        continueAfterFailure = false

        // In UI tests it’s important to set the initial state - such as interface orientation - required for your tests before they run. The setUp method is a good place to do this.
    }

    override func tearDownWithError() throws {
        // Put teardown code here. This method is called after the invocation of each test method in the class.
    }

    @MainActor
    func testExample() throws {
        // UI tests must launch the application that they test.
        let app = XCUIApplication()
        app.launch()

        // Use XCTAssert and related functions to verify your tests produce the correct results.
    }

    @MainActor
    func testFreshCodexShowsAndOpensPaneControls() throws {
        try skipIfQuarantined("MESH-ISSUE.38: divider drag after split sometimes leaves tab(3).minY and the divider value unchanged on CI runners")
        try exerciseChatChrome(active: false)
    }

    @MainActor
    func testExistingCodexShowsAndRestoresPaneControls() throws {
        try skipIfQuarantined("MESH-ISSUE.38: divider drag after split sometimes leaves tab(3).minY and the divider value unchanged on CI runners")
        try exerciseChatChrome(active: true)
    }

    /// Opens Settings; returns its close button.
    @MainActor
    private func openSettings(_ app: XCUIApplication) -> XCUIElement {
        app.typeKey(",", modifierFlags: .command)
        let close = app.buttons["settings-close"]
        XCTAssertTrue(close.waitForExistence(timeout: 5))
        return close
    }

    /// Every way a person can close an open Settings.
    @MainActor
    private func waysToCloseSettings(_ app: XCUIApplication) -> [(name: String, go: @MainActor () -> Void)] {
        [
            ("close button", { app.buttons["settings-close"].click() }),
            ("Escape", { app.typeKey(.escape, modifierFlags: []) }),
            ("Command-W", { app.typeKey("w", modifierFlags: .command) }),
            // The dialog keeps 24 points clear on each side.
            ("click outside", {
                app.windows.firstMatch.coordinate(withNormalizedOffset: CGVector(dx: 0, dy: 0.5))
                    .withOffset(CGVector(dx: 12, dy: 0)).click()
            }),
        ]
    }

    /// Settings is a dialog over the workspace, with every section, and each way out gives the
    /// workspace back.
    @MainActor
    func testSettingsIsADialogWithEachSectionAndWaysToCloseIt() throws {
        let app = XCUIApplication()
        app.launchEnvironment["PP_CHAT_CHROME_FIXTURE"] = UUID().uuidString
        app.launch()
        defer { app.terminate() }

        let welcome = app.staticTexts["agent-chat-welcome-title"]
        XCTAssertTrue(welcome.waitForExistence(timeout: 12))
        let close = openSettings(app)
        XCTAssertTrue(welcome.waitForNonExistence(timeout: 5), "the workspace is out of reach behind it")
        for section in ["general", "devices", "agents", "computerUse", "commitChecks", "hotkeys", "display", "about"] {
            let row = app.buttons["settings-section-\(section)"]
            XCTAssertTrue(row.exists, section)
            row.click()
            XCTAssertTrue(close.waitForExistence(timeout: 5), "\(section) has the close button")
        }
        app.buttons["settings-section-devices"].click()
        XCTAssertTrue(app.descendants(matching: .any)["machines-page"].firstMatch.waitForExistence(timeout: 5))
        app.buttons["settings-section-general"].click()

        for (index, way) in waysToCloseSettings(app).enumerated() {
            if index > 0 { _ = openSettings(app) }
            way.go()
            XCTAssertTrue(close.waitForNonExistence(timeout: 5), way.name)
            XCTAssertTrue(welcome.waitForExistence(timeout: 5), "\(way.name) leaves the workspace as it was")
        }
    }

    /// The Agents & skills page takes the workspace's place until its icon or Close Tab closes it, and
    /// never a tab behind it. Escape leaves it, and Settings opens over it.
    @MainActor
    func testTheAgentsAndSkillsPageCoversTheWorkspaceAndGivesItBack() throws {
        let app = XCUIApplication()
        app.launchEnvironment["PP_CHAT_CHROME_FIXTURE"] = UUID().uuidString
        app.launch()
        defer { app.terminate() }

        let welcome = app.staticTexts["agent-chat-welcome-title"]
        XCTAssertTrue(welcome.waitForExistence(timeout: 12))
        let tabs = app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH %@", "pane-tab-"))
        let before = tabs.count
        let icon = app.buttons["sidebar-library"]
        let find = app.textFields["library-find"]

        icon.click()
        XCTAssertTrue(find.waitForExistence(timeout: 5))
        XCTAssertTrue(welcome.waitForNonExistence(timeout: 5), "the workspace is out of reach behind it")
        app.typeKey(.escape, modifierFlags: [])
        XCTAssertTrue(find.exists, "Escape leaves the page")
        icon.click()
        XCTAssertTrue(find.waitForNonExistence(timeout: 5))
        XCTAssertTrue(welcome.waitForExistence(timeout: 5))

        // Settings has the other way in, and opens over the page.
        _ = openSettings(app)
        app.buttons["settings-section-agents"].click()
        app.buttons["settings-open-library"].click()
        XCTAssertTrue(find.waitForExistence(timeout: 5))
        let close = openSettings(app)
        app.typeKey("w", modifierFlags: .command)
        XCTAssertTrue(close.waitForNonExistence(timeout: 5))
        XCTAssertTrue(find.exists, "Command-W closed Settings, which was in front")
        app.typeKey("w", modifierFlags: .command)
        XCTAssertTrue(find.waitForNonExistence(timeout: 5))
        XCTAssertTrue(welcome.waitForExistence(timeout: 5))
        XCTAssertEqual(tabs.count, before, "no tab behind the page closed")
    }

    /// Command-W closes the window in front: About first, and only then a tab of the main window.
    @MainActor
    func testCommandWClosesTheWindowInFrontNotATabBehindIt() throws {
        let app = XCUIApplication()
        app.launchEnvironment["PP_CHAT_CHROME_FIXTURE"] = UUID().uuidString
        app.launch()
        defer { app.terminate() }

        XCTAssertTrue(app.staticTexts["agent-chat-welcome-title"].waitForExistence(timeout: 12))
        let tabs = app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH %@", "pane-tab-"))
        XCTAssertTrue(waitUntil(timeout: 5) { tabs.count == 2 })
        // Accessibility may call the About panel a window or a dialog.
        func windows() -> Int { app.windows.count + app.dialogs.count }
        let before = windows()

        app.menuBars.menuBarItems["PurePoint"].click()
        app.menuItems["About PurePoint"].click()
        XCTAssertTrue(waitUntil(timeout: 5) { windows() > before }, "About is open")

        app.typeKey("w", modifierFlags: .command)
        XCTAssertTrue(waitUntil(timeout: 5) { windows() == before }, "About is closed")
        XCTAssertEqual(tabs.count, 2, "no tab behind it closed")

        app.typeKey("w", modifierFlags: .command)
        XCTAssertTrue(waitUntil(timeout: 5) { tabs.count == 1 }, "the main window's current tab is closed")
        XCTAssertEqual(windows(), before, "the main window stays")
    }

    /// The daemon gives a new mesh's recovery key once: nothing closes Settings until it is saved.
    @MainActor
    func testSettingsStaysOpenWhileARecoveryKeyIsUnsaved() throws {
        let app = XCUIApplication()
        app.launchEnvironment["PP_CHAT_CHROME_FIXTURE"] = UUID().uuidString
        app.launchEnvironment["PP_CHAT_CHROME_RECOVERY_KEY"] = "PAPER"
        app.launch()
        defer { app.terminate() }

        XCTAssertTrue(app.staticTexts["agent-chat-welcome-title"].waitForExistence(timeout: 12))
        let close = openSettings(app)
        for way in waysToCloseSettings(app) {
            way.go()
            XCTAssertFalse(close.waitForNonExistence(timeout: 1), "\(way.name) closed Settings")
        }
    }

    @MainActor
    func testDraggingSidebarDividerReleasesKeyboardFocus() throws {
        let app = XCUIApplication()
        app.launchEnvironment["PP_CHAT_CHROME_FIXTURE"] = UUID().uuidString
        app.launchArguments += ["-PP_appearance", "light"]
        app.launch()
        defer { app.terminate() }

        XCTAssertTrue(app.staticTexts["agent-chat-welcome-title"].waitForExistence(timeout: 12))
        let window = app.windows.firstMatch
        let divider = window.descendants(matching: .any).matching(identifier: "sidebar-resize-handle").firstMatch
        XCTAssertTrue(divider.waitForExistence(timeout: 5))

        func dividerCenter() -> XCUICoordinate {
            divider.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        }

        let initialX = divider.frame.midX
        // Prove the keyboard event reaches the divider when it retains focus.
        dividerCenter().click()
        app.typeKey(XCUIKeyboardKey.rightArrow.rawValue, modifierFlags: [])
        XCTAssertEqual(divider.frame.midX, initialX + 10, accuracy: 1)

        let start = dividerCenter()
        start.press(forDuration: 0.1, thenDragTo: start.withOffset(CGVector(dx: -105, dy: 0)))
        let resizedX = divider.frame.midX
        XCTAssertEqual(resizedX, initialX + 10 - 105, accuracy: 3)

        // If the drag leaves the divider focused, this key resizes it again.
        app.typeKey(XCUIKeyboardKey.rightArrow.rawValue, modifierFlags: [])
        XCTAssertEqual(divider.frame.midX, resizedX, accuracy: 1)

        let footer = window.descendants(matching: .any).matching(identifier: "sidebar-footer").firstMatch
        XCTAssertTrue(footer.waitForExistence(timeout: 5))
        XCTAssertLessThan(footer.frame.width, 170)
        try assertHorizontalSeparator(above: footer)
    }

    @MainActor
    private func assertHorizontalSeparator(above footer: XCUIElement) throws {
        let screenshot = footer.screenshot()
        retain(screenshot, named: "Narrow sidebar footer")
        let pixels = try XCTUnwrap(NSBitmapImageRep(data: screenshot.pngRepresentation))
        let scale = CGFloat(pixels.pixelsHigh) / footer.frame.height
        let paddingRow = Int(5 * scale)
        for fraction in [0.2, 0.5, 0.8] {
            let column = Int(Double(pixels.pixelsWide) * fraction)
            let background = try XCTUnwrap(pixels.colorAt(x: column, y: paddingRow)?.usingColorSpace(.deviceRGB))
            let topRows = try (0..<max(1, Int(3 * scale))).map { row in
                try XCTUnwrap(pixels.colorAt(x: column, y: row)?.usingColorSpace(.deviceRGB))
            }
            XCTAssertTrue(topRows.contains { abs($0.redComponent - background.redComponent) > 0.03 },
                          "Expected the separator across the top of the footer at column \(column)")
        }
    }

    /// Test quarantine (AOPS-3): skips a known-flaky test, named by its issue code, unless the
    /// run sets PU_RUN_QUARANTINED=1 (the nightly Build & Test passes it as
    /// TEST_RUNNER_PU_RUN_QUARANTINED).
    private func skipIfQuarantined(_ reason: String) throws {
        if ProcessInfo.processInfo.environment["PU_RUN_QUARANTINED"] != "1" {
            throw XCTSkip(reason)
        }
    }

    @MainActor
    private func exerciseChatChrome(active: Bool) throws {
        let app = XCUIApplication()
        app.launchEnvironment["PP_CHAT_CHROME_FIXTURE"] = UUID().uuidString
        app.launchEnvironment["PP_CHAT_CHROME_ACTIVE"] = active ? "1" : "0"
        app.launchArguments += ["-PP_appearance", active ? "dark" : "light"]
        app.launch()
        defer { app.terminate() }

        let message = "Check restored workspace tabs"
        let chat = active
            ? app.staticTexts.containing(NSPredicate(format: "label CONTAINS %@ OR value CONTAINS %@", message, message)).firstMatch
            : app.staticTexts["agent-chat-welcome-title"]
        retain(app.screenshot(), named: "Candidate launch")
        XCTAssertTrue(chat.waitForExistence(timeout: 12), app.debugDescription)
        let plus = app.buttons.matching(identifier: "pane-action-New Tab").firstMatch
        let split = app.buttons.matching(identifier: "pane-action-Split Below").firstMatch
        try assertPainted(plus)
        try assertPainted(split)
        retain(app.windows.firstMatch.screenshot(), named: active ? "Existing Codex" : "Fresh Codex")

        let window = app.windows.firstMatch
        let hideSidebar = app.buttons.matching(identifier: "pane-action-Hide Workspace Sidebar").firstMatch
        XCTAssertTrue(hideSidebar.waitForExistence(timeout: 3))
        hideSidebar.click()
        let showSidebar = app.buttons.matching(identifier: "pane-action-Show Workspace Sidebar").firstMatch
        XCTAssertTrue(showSidebar.waitForExistence(timeout: 3))
        let originalWidth = window.frame.width
        window.coordinate(withNormalizedOffset: CGVector(dx: 0.998, dy: 0.998))
            .press(forDuration: 0.1, thenDragTo: window.coordinate(withNormalizedOffset: CGVector(dx: 0.72, dy: 0.998)))
        XCTAssertLessThan(window.frame.width, originalWidth)
        try assertPainted(plus)
        try assertPainted(split)
        retain(window.screenshot(), named: "Narrow workspace with files sidebar hidden")

        let tab = { (surface: Int) in
            app.descendants(matching: .any).matching(identifier: "pane-tab-\(surface)").firstMatch
        }
        let paletteSearch = app.descendants(matching: .any).matching(identifier: "command-palette-search").firstMatch
        // Click the coordinate instead of asking accessibility to invoke the button.
        plus.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).click()
        XCTAssertTrue(paletteSearch.waitForExistence(timeout: 4))
        app.typeKey(XCUIKeyboardKey.escape.rawValue, modifierFlags: [])
        XCTAssertTrue(tab(2).waitForExistence(timeout: 4))
        split.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).click()
        XCTAssertTrue(paletteSearch.waitForExistence(timeout: 4))
        app.typeKey(XCUIKeyboardKey.escape.rawValue, modifierFlags: [])
        XCTAssertTrue(app.buttons.matching(identifier: "pane-action-Close Pane").firstMatch.waitForExistence(timeout: 4))

        let divider = app.descendants(matching: .any).matching(identifier: "pane-split-divider").firstMatch
        XCTAssertTrue(divider.waitForExistence(timeout: 3))
        XCTAssertTrue(tab(3).exists)
        // While the palette is up, its mouse monitor takes the next click to dismiss it.
        XCTAssertTrue(waitUntil(timeout: 4) { !paletteSearch.exists }, "The command palette is still open")
        let unadjusted = tab(3).frame.minY
        let percentBefore = divider.value as? String
        let dividerPoint = divider.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
        // MESH-ISSUE.38: which element the query found, where the drag presses, and whether a
        // window (a late command palette, whose mouse monitor eats a click) is up. Logged on
        // every run, not asserted: XCUITest reads the divider's value as empty even when the
        // drag works (run 49498109176), so it cannot tell a stand-in element from the divider.
        let dragSetup = "divider frame \(divider.frame), window frame \(window.frame), "
            + "press point \(dividerPoint.screenPoint), divider value \(percentBefore ?? "nil"), "
            + "windows \(app.windows.count)"
        print("MESH-ISSUE.38 drag setup: \(dragSetup)")
        dividerPoint.press(forDuration: 0.1, thenDragTo: dividerPoint.withOffset(CGVector(dx: 0, dy: 48)))
        let moved = waitUntil(timeout: 2, { tab(3).frame.minY > unadjusted + 24 })
        print(
            "MESH-ISSUE.38 drag \(moved ? "moved" : "did not move") the split; divider value "
                + "\(percentBefore ?? "nil") -> \((divider.value as? String) ?? "nil")")
        if !moved {
            retain(window.screenshot(), named: "Divider drag did not move the split")
            XCTFail(
                "tab(3).minY \(tab(3).frame.minY), was \(unadjusted); divider value "
                    + "\(percentBefore ?? "nil") -> \((divider.value as? String) ?? "nil"); \(dragSetup)")
        }
        let ratio = splitFraction(top: tab(0), bottom: tab(3), window: window)
        tab(1).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).click()
        XCTAssertTrue(tab(1).isSelected)
        app.typeKey("q", modifierFlags: .command)
        XCTAssertTrue(app.wait(for: .notRunning, timeout: 5))

        app.launch()
        XCTAssertTrue(app.buttons.matching(identifier: "pane-action-Close Pane").firstMatch.waitForExistence(timeout: 12))
        XCTAssertEqual(app.buttons.matching(identifier: "pane-action-New Tab").count, 2)
        XCTAssertTrue(tab(1).isSelected)
        XCTAssertTrue(tab(1).label.contains("Companion Codex"))
        XCTAssertTrue(tab(3).exists)
        XCTAssertFalse([0, 2, 1, 3].contains { tab($0).label.contains("Separate Codex") })
        XCTAssertEqual(app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH %@", "pane-tab-")).count, 4)
        XCTAssertTrue(showSidebar.exists)
        XCTAssertLessThan(tab(0).frame.minX, tab(2).frame.minX)
        XCTAssertLessThan(tab(2).frame.minX, tab(1).frame.minX)
        XCTAssertLessThan(tab(2).frame.minY, tab(3).frame.minY)
        XCTAssertEqual(splitFraction(top: tab(0), bottom: tab(3), window: window), ratio, accuracy: 0.02)
        retain(app.windows.firstMatch.screenshot(), named: "Reopened workspace")
        tab(0).coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).click()
        XCTAssertTrue(chat.waitForExistence(timeout: 4))
    }

    /// Polls `condition` until it holds or `timeout` passes; returns whether it held.
    private func waitUntil(timeout: TimeInterval, _ condition: () -> Bool) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if condition() { return true }
            Thread.sleep(forTimeInterval: 0.1)
        }
        return condition()
    }

    private func splitFraction(top: XCUIElement, bottom: XCUIElement, window: XCUIElement) -> CGFloat {
        (bottom.frame.minY - top.frame.minY) / (window.frame.maxY - top.frame.minY)
    }

    @MainActor
    private func assertPainted(_ button: XCUIElement, file: StaticString = #filePath, line: UInt = #line) throws {
        XCTAssertTrue(button.waitForExistence(timeout: 4), file: file, line: line)
        XCTAssertTrue(button.isHittable, file: file, line: line)
        let pixels = try XCTUnwrap(NSBitmapImageRep(data: button.screenshot().pngRepresentation), file: file, line: line)
        let x = pixels.pixelsWide / 2
        let y = pixels.pixelsHigh / 2
        var darkPixels = 0
        var lightPixels = 0
        for column in max(0, x - 5)..<min(pixels.pixelsWide, x + 6) {
            for row in max(0, y - 5)..<min(pixels.pixelsHigh, y + 6) {
                guard let pixel = pixels.colorAt(x: column, y: row)?.usingColorSpace(.deviceRGB) else { continue }
                let brightness = (pixel.redComponent + pixel.greenComponent + pixel.blueComponent) / 3
                if brightness < 0.3 { darkPixels += 1 }
                if brightness > 0.5 { lightPixels += 1 }
            }
        }
        XCTAssertGreaterThan(darkPixels, 4, "The icon needs a visible dark strip behind it", file: file, line: line)
        XCTAssertGreaterThan(lightPixels, 4, "The strip must paint a visible icon", file: file, line: line)
    }

    private func retain(_ screenshot: XCUIScreenshot, named name: String) {
        let attachment = XCTAttachment(screenshot: screenshot)
        attachment.name = name
        attachment.lifetime = .keepAlways
        add(attachment)
    }

}
