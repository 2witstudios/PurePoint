import Foundation
import Testing
@testable import PurePoint

/// Where the Agents & skills page is: beside the sidebar's selection, in front of the workspace.
@MainActor
struct LibraryPageTests {
    @Test func itsIconShouldOpenItAndCloseItAgain() {
        let app = AppState(followsLocalDaemon: false)
        #expect(!app.showLibrary, "the app opens on workspaces")
        app.toggleLibrary()
        #expect(app.showLibrary && app.isWorkspaceCovered)
        app.toggleLibrary()
        #expect(!app.showLibrary && !app.isWorkspaceCovered)
    }

    @Test func closeTabShouldCloseThePageAndNothingBehindIt() {
        let app = AppState(followsLocalDaemon: false)
        #expect(!app.coverTakes(.closeAgent))
        app.openLibrary()
        #expect(app.coverTakes(.closeAgent))
        #expect(!app.showLibrary)
    }

    @Test func focusingTheContentShouldGoToThePageNotTheTerminalBehindIt() {
        let app = AppState(followsLocalDaemon: false)
        app.openLibrary()
        let before = app.libraryFocusRequests
        #expect(app.coverTakes(.focusContent))
        #expect(app.libraryFocusRequests == before + 1)
        #expect(!app.coverTakes(.focusSidebar), "the sidebar stays in reach")
        #expect(app.showLibrary)
    }

    @Test func settingsShouldOpenOverItAndLeaveItOpen() {
        let app = AppState(followsLocalDaemon: false)
        app.openLibrary()
        app.openSettings(.commitChecks)
        #expect(app.showSettings && app.showLibrary)
        #expect(app.coverTakes(.closeAgent))
        #expect(!app.showSettings && app.showLibrary, "Settings was in front")
    }

    @Test func theWaysInFromSettingsAndAChatShouldLeadToThePage() {
        let app = AppState(followsLocalDaemon: false)
        app.openSettings(.agents)
        app.openLibrary(at: .presets)
        #expect(app.showLibrary && !app.showSettings)
        #expect(app.libraryState.revealing == .presets)
    }

    #if os(iOS)
        @Test func aDebugRouteShouldOpenIt() throws {
            guard case .library = try #require(DebugOpenRoute("library")) else {
                Issue.record("expected the page")
                return
            }
        }
    #endif
}
