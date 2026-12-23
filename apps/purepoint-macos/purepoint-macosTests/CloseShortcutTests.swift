#if os(macOS)
import AppKit
import Testing

@testable import PurePoint

// What ⌘W closes, with real windows.

@Suite(.serialized)
@MainActor
struct CloseShortcutTests {
    private func window(workspace: Bool = false) -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 300, height: 200), styleMask: [.titled, .closable],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        if workspace { CloseShortcut.workspaceWindows.add(window) }
        window.orderFront(nil)
        return window
    }

    /// How many times ⌘W closed a tab (or Settings) with `front` in front.
    private func tabsClosed(front: NSWindow?, modal: NSWindow? = nil) -> Int {
        var closed = 0
        CloseShortcut.perform(front: front, modal: modal) { closed += 1 }
        return closed
    }

    @Test func givenTheMainWindowInFrontShouldCloseItsTabAndKeepTheWindow() {
        let main = window(workspace: true)
        defer { main.close() }
        #expect(tabsClosed(front: main) == 1)
        #expect(main.isVisible)
    }

    @Test func givenAnotherWindowInFrontShouldCloseItAndNoTabBehindIt() {
        let main = window(workspace: true)
        let about = window()
        defer { main.close() }
        #expect(tabsClosed(front: about) == 0)
        #expect(!about.isVisible)
        #expect(main.isVisible)
    }

    @Test func givenTheCommandPaletteInFrontShouldDismissItAndCloseNoTab() {
        let main = window(workspace: true)
        defer { main.close() }
        let palette = CommandPalettePanel()
        main.addChildWindow(palette, ordered: .above)
        #expect(palette.isVisible)
        #expect(tabsClosed(front: palette) == 0)
        #expect(!palette.isVisible)
        #expect(main.isVisible)
    }

    @Test func givenASheetShouldCloseNothing() {
        let main = window(workspace: true)
        let sheet = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 100, height: 80), styleMask: [.titled], backing: .buffered, defer: false)
        sheet.isReleasedWhenClosed = false
        main.beginSheet(sheet)
        #expect(tabsClosed(front: sheet) == 0)
        #expect(tabsClosed(front: main) == 0)
        #expect(sheet.isVisible && main.isVisible)
        main.endSheet(sheet)
        main.close()
    }

    @Test func givenAnAlertShouldCloseNothing() {
        let main = window(workspace: true)
        let alert = window()
        defer { main.close(); alert.close() }
        #expect(tabsClosed(front: alert, modal: alert) == 0)
        #expect(tabsClosed(front: main, modal: alert) == 0)
        #expect(alert.isVisible && main.isVisible)
    }

    @Test func givenNoWindowInFrontShouldCloseNothing() {
        #expect(tabsClosed(front: nil) == 0)
    }
}
#endif
