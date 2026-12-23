#if os(macOS)
import AppKit
import OSLog
import SwiftUI

private let logger = Logger(subsystem: "com.purepoint.macos", category: "WindowChrome")

/// Makes the window's content view span the title bar, so the sidebar and each pane's tab strip
/// start at the top edge. `.ignoresSafeArea` only removes a safe-area inset; it cannot move content
/// that AppKit lays out below the title bar, which happens unless the window has `.fullSizeContentView`.
struct WindowChromeConfigurator: NSViewRepresentable {
    func makeNSView(context: Context) -> NSView { WindowChromeView() }

    func updateNSView(_ nsView: NSView, context: Context) {
        (nsView as? WindowChromeView)?.configureWindow()
    }
}

private final class WindowChromeView: NSView {
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        configureWindow()
        guard let window else { return }
        // If the strip still stops short, these say whether AppKit or SwiftUI holds the gap.
        logger.debug(
            "fullSizeContentView=\(window.styleMask.contains(.fullSizeContentView)) toolbar=\(window.toolbar != nil) contentTopInset=\(Double(window.contentView?.safeAreaInsets.top ?? -1))"
        )
    }

    /// Reapplied on updates in case SwiftUI resets the window's style.
    func configureWindow() {
        guard let window else { return }
        CloseShortcut.workspaceWindows.add(window)
        window.styleMask.insert(.fullSizeContentView)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.titlebarSeparatorStyle = .none
    }

    // Purely a window hook; never take clicks from the content above it.
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

/// What ⌘W closes: the window in front, or in the main window its current tab (or Settings).
@MainActor
enum CloseShortcut {
    enum Target: Equatable {
        /// The main window's own: Settings when it is open, else the current tab.
        case tab
        case window(NSWindow)
        case nothing
    }

    /// The windows that show the workspace.
    static let workspaceWindows = NSHashTable<NSWindow>.weakObjects()

    /// A sheet or an alert is answered with its buttons, and nothing behind it closes.
    static func target(front: NSWindow?, modal: NSWindow?) -> Target {
        guard let front, modal == nil, !front.isSheet, front.attachedSheet == nil else { return .nothing }
        return workspaceWindows.contains(front) ? .tab : .window(front)
    }

    static func perform(front: NSWindow?, modal: NSWindow?, closeTab: () -> Void) {
        switch target(front: front, modal: modal) {
        case .tab: closeTab()
        case .window(let window): window.performClose(nil)
        case .nothing: break
        }
    }
}
#endif
