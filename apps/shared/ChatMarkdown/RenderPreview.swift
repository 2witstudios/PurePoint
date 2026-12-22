import AppKit
import SwiftUI

// Standalone visual fixture; excluded from both application targets.
@main struct Preview {
    @MainActor static func main() {
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)
        let source = """
        ## A clearer view of the work
        Here's the **release plan**, with `pu status` ready to run.
        This line stays on its own line.

        ### Next steps
        1. Review the desktop changes
           - [x] Preserve line breaks
           - [ ] Check the phone layout
        2. Ship the polished chat

        > **Keep the conversation readable.**
        > Long replies should have a clear rhythm, even in narrow panes.

        ### Current behavior

        | Action | Details |
        | :--- | :--- |
        | Launch another chat pane | The pane reads the saved transcript and sends new messages through the selected driver. Run `pu status --json` to check the active session, or open the [project notes](https://example.com) for **more context** about how the program keeps workspace state together. End of launch details. |
        | Reopen the same chat | The agent can reopen the last saved conversation and recover its session ID. Run `pu play` to resume a paused agent. End of reopen details. |
        | Next table row | Ready |

        The paragraph after the comparison table stays visible.

        | Platform | Rendering | Agent | Workspace | Terminal | Status |
        | :--- | :--- | :---: | :--- | :--- | ---: |
        | Desktop | Native Markdown | Codex | Worktree | Available | Final column visible |

        ```swift
        let conversation = Conversation()
        conversation.send("Hello, Markdown")
        ```

        Read the [project notes](https://example.com) for details.
        """
        var windows: [NSWindow] = []
        var previews: [(name: String, host: NSView)] = []
        for (name, width, dark) in [("desktop-light", 760.0, false), ("desktop-dark", 760.0, true), ("phone-width", 390.0, false)] {
            let content = ScrollView {
                ChatMarkdownView(text: source).padding(24)
            }.frame(width: width, height: 1200).background(dark ? Color.black : Color.white)
                .environment(\.colorScheme, dark ? .dark : .light)
            let host = NSHostingView(rootView: content)
            let window = NSWindow(contentRect: NSRect(x: -10000, y: -10000, width: width, height: 1200), styleMask: [.borderless], backing: .buffered, defer: false)
            window.contentView = host; window.orderBack(nil); windows.append(window)
            previews.append((name, host))
        }
        let renderedPreviews = previews
        Timer.scheduledTimer(withTimeInterval: 1.0, repeats: false) { _ in
            MainActor.assumeIsolated {
                var passed = true
                for (name, host) in renderedPreviews {
                    host.layoutSubtreeIfNeeded()
                    capture(host, name: name)
                    let passedTables = checkTables(host, name: name)
                    passed = passed && passedTables
                }
                exit(passed ? 0 : 1)
            }
        }
        withExtendedLifetime(windows) { app.run() }
    }

    @MainActor private static func capture(_ host: NSView, name: String) {
        guard let bitmap = host.bitmapImageRepForCachingDisplay(in: host.bounds) else { fatalError("No bitmap") }
        host.cacheDisplay(in: host.bounds, to: bitmap)
        try! bitmap.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: "/tmp/chat-markdown-\(name).png"))
    }

    @MainActor private static func checkTables(_ host: NSView, name: String) -> Bool {
        let scrollViews = horizontalScrollViews(in: host)
        guard scrollViews.count == 3,
              let comparison = scrollViews[0].documentView,
              let wide = scrollViews[1].documentView else {
            print("\(name): expected horizontal scroll views for two tables and one code block")
            return false
        }
        // The wide table has two single-line rows. The comparison's two long rows wrap
        // enough to need more than three times that height at either fixture width.
        let growsForWrappedRows = comparison.bounds.height > 3 * wide.bounds.height
        for (scroll, document) in [(scrollViews[0], comparison), (scrollViews[1], wide)] {
            let clip = scroll.contentView
            let trailingOffset = max(0, document.bounds.width - clip.bounds.width)
            clip.scroll(to: CGPoint(x: trailingOffset, y: clip.bounds.minY))
            scroll.reflectScrolledClipView(clip)
        }
        let visible = scrollViews[1].documentVisibleRect
        let reachesLastColumn = visible.minX > 0 && abs(visible.maxX - wide.bounds.maxX) < 1
        capture(host, name: "\(name)-scrolled")
        print("\(name): wrapped rows \(growsForWrappedRows ? "pass" : "fail"), final column \(reachesLastColumn ? "pass" : "fail")")
        return growsForWrappedRows && reachesLastColumn
    }

    @MainActor private static func horizontalScrollViews(in view: NSView) -> [NSScrollView] {
        if let scroll = view as? NSScrollView, scroll.hasHorizontalScroller { return [scroll] }
        return view.subviews.flatMap { horizontalScrollViews(in: $0) }
    }
}
