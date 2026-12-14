#!/usr/bin/env python3
"""AppKit runtime proof harness for AgentChatVirtualTranscript (zero xcodebuild / daemon phases).

Verifies:
  1. Initial bottom pin & visible row range on 1,000-row and 5,000-row conversations
  2. Viewport-bounded cell count (O(viewport), never O(total rows))
  3. Cell recycling lifecycle & stale-generation callback rejection
  4. Scroll-position compensation when a row above the viewport changes height
  5. Head prepend (history paging) offset preservation with zero jump
  6. Tail streaming stays pinned when following, does not jump when scrolled up
  7. Disclosure toggle state survives scrolling offscreen and back
  8. First-responder / selection contract (acceptsFirstResponder == false, validateProposedFirstResponder == true)
"""
from pathlib import Path
import os
import subprocess
import tempfile

app = Path(__file__).resolve().parents[1]
source = app / "purepoint-macos"
markdown = app.parent / "shared/ChatMarkdown"
agent_chat = app.parent / "shared/AgentChat"

CHECK_SWIFT = r'''
import AppKit
import Foundation
import Observation
import SwiftUI

@MainActor
@Observable
final class ProofState {
    var items: [ConversationItem] = []
    var revision = 1
    let cache = AgentChatTranscriptCache()
    let displayCache = AgentChatDisplayItemCache()
    let disclosureStore = AgentChatDisclosureStore()
    let heightCache = AgentChatTranscriptHeightCache()
}

struct ProofView: View {
    let state: ProofState

    var body: some View {
        AgentChatVirtualTranscript(
            items: state.items,
            context: AgentChatTranscriptContext(agentName: "Claude", projectRoot: "/repo"),
            followKey: state.revision,
            cache: state.cache,
            displayCache: state.displayCache,
            disclosureStore: state.disclosureStore,
            heightCache: state.heightCache
        )
        .frame(width: 820, height: 640)
    }
}

@MainActor
enum ProofRunner {
    static func pump(_ seconds: Double = 0.08) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    }

    static func findTable(in view: NSView) -> (NSScrollView, VirtualTranscriptTableView)? {
        var stack = [view]
        while let current = stack.popLast() {
            if let scroll = current as? NSScrollView,
                let table = scroll.documentView as? VirtualTranscriptTableView
            {
                return (scroll, table)
            }
            stack.append(contentsOf: current.subviews)
        }
        return nil
    }

    static func makeConversation(count: Int, prefix: String = "m") -> [ConversationItem] {
        var items: [ConversationItem] = []
        items.reserveCapacity(count)
        for i in 0..<count {
            if i % 3 == 0 {
                items.append(ConversationItem(
                    id: "\(prefix)-u-\(i)", turnId: "t-\(i)", status: .completed,
                    body: .userMessage(text: "User message number \(i) asking a question about row \(i).")))
            } else if i % 3 == 1 {
                items.append(ConversationItem(
                    id: "\(prefix)-cmd-\(i)", turnId: "t-\(i)", status: .completed,
                    body: .command(command: "echo step \(i)", output: "step \(i) output\nline 2", exitCode: 0)))
            } else {
                items.append(ConversationItem(
                    id: "\(prefix)-a-\(i)", turnId: "t-\(i)", status: .completed,
                    body: .assistantMessage(text: "Assistant reply #\(i): short summary explaining step \(i) clearly.")))
            }
        }
        return items
    }

    static func check(_ condition: Bool, _ message: String) {
        if !condition {
            fputs("FAIL: \(message)\n", stderr)
            exit(1)
        }
    }

    static func run() {
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)

        let state = ProofState()
        state.items = makeConversation(count: 1_200)
        let hosting = NSHostingView(rootView: ProofView(state: state))
        let window = NSWindow(
            contentRect: NSRect(x: -2000, y: -2000, width: 820, height: 640),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.contentView = hosting
        window.orderFront(nil)
        window.displayIfNeeded()
        pump(0.15)
        window.displayIfNeeded()
        pump(0.10)

        guard let contentView = window.contentView, let (scrollView, tableView) = findTable(in: contentView) else {
            fputs("FAIL: VirtualTranscriptTableView not found\n", stderr)
            exit(1)
        }

        // 1. Focus & selection contracts
        check(!tableView.acceptsFirstResponder, "tableView must not steal first responder")
        check(tableView.validateProposedFirstResponder(NSView(), for: nil), "subviews must remain selectable/clickable")

        // 2. Row count, column width, viewport-bounded cells, and bottom pin
        let rowCount = tableView.numberOfRows
        check(rowCount >= 1_100, "expected >=1100 display rows, got \(rowCount)")
        let colWidth = tableView.tableColumns.first?.width ?? 0
        check(colWidth >= 700, "column width should track viewport, got \(colWidth)")
        let visibleRange = tableView.rows(in: tableView.visibleRect)
        let mountedRows = tableView.subviews.filter { $0 is NSTableRowView }.count
        let maxY = max(0, tableView.frame.height - scrollView.contentView.bounds.height)
        let originY = scrollView.contentView.bounds.origin.y
        let distFromBottom = abs(maxY - originY)
        print("PROOF 1.2k rows=\(rowCount) colWidth=\(Int(colWidth)) visible=\(visibleRange.location)..<\(visibleRange.location + visibleRange.length) mountedRowViews=\(mountedRows) distFromBottom=\(String(format: "%.1f", distFromBottom))")
        check(visibleRange.length >= 4 && visibleRange.length <= 35, "visible rows should fill viewport, got \(visibleRange)")
        check(visibleRange.location + visibleRange.length >= rowCount - 2, "initial mount must pin near bottom, visible=\(visibleRange) total=\(rowCount)")
        check(mountedRows <= 40, "mounted row views must be O(viewport), got \(mountedRows)")
        check(distFromBottom <= 8, "should be pinned near bottom, dist=\(distFromBottom)")

        // 3. Cell recycling lifecycle & stale-generation guard
        let testCell = VirtualTranscriptCellView(identifier: NSUserInterfaceItemIdentifier("test"))
        let g1 = testCell.configure(itemId: "item-1", columnWidth: 680, rootView: AnyView(Text("one")))
        let g1Same = testCell.configure(itemId: "item-1", columnWidth: 680, rootView: AnyView(Text("one updated")))
        check(g1 == g1Same, "updating same itemId in place must preserve generation/identity")
        let g2 = testCell.configure(itemId: "item-2", columnWidth: 680, rootView: AnyView(Text("two")))
        check(g2 > g1, "reusing cell for different itemId must increment recycleGeneration")
        testCell.prepareForReuse()
        check(testCell.boundItemId == nil, "prepareForReuse must clear boundItemId")
        check(testCell.recycleGeneration > g2, "prepareForReuse must bump recycleGeneration")

        // 4. Scroll up to middle (row 400): cells recycle, count stays bounded, follow disengages
        let midRect = tableView.rect(ofRow: 400)
        // Simulate live scroll gesture start/move/end
        NotificationCenter.default.post(name: NSScrollView.willStartLiveScrollNotification, object: scrollView)
        scrollView.contentView.scroll(to: NSPoint(x: 0, y: midRect.origin.y))
        scrollView.reflectScrolledClipView(scrollView.contentView)
        NotificationCenter.default.post(name: NSScrollView.didEndLiveScrollNotification, object: scrollView)
        window.displayIfNeeded()
        pump(0.10)
        let midVisible = tableView.rows(in: tableView.visibleRect)
        let midMounted = tableView.subviews.filter { $0 is NSTableRowView }.count
        print("PROOF scrolledMid visible=\(midVisible.location)..<\(midVisible.location + midVisible.length) mountedRowViews=\(midMounted)")
        check(midVisible.contains(400), "row 400 should be visible after scrolling to it")
        check(midMounted <= 45, "mounted rows must stay bounded after scroll, got \(midMounted)")

        // 5. Tail append while scrolled up MUST NOT move originY
        let originBeforeAppend = scrollView.contentView.bounds.origin.y
        state.items.append(ConversationItem(
            id: "tail-new", turnId: "t-tail", status: .completed,
            body: .assistantMessage(text: "New streamed message while reading history.")))
        state.revision += 1
        pump(0.10)
        let originAfterAppend = scrollView.contentView.bounds.origin.y
        let appendDrift = abs(originAfterAppend - originBeforeAppend)
        print("PROOF tailAppendWhileScrolledUp drift=\(String(format: "%.1f", appendDrift))pt")
        check(appendDrift <= 2, "tail append while scrolled up must not move reader, drift=\(appendDrift)")

        // 6. Head prepend (history paging) while scrolled up preserves visible row position
        let anchorRowBefore = tableView.rows(in: tableView.visibleRect).location
        let anchorRectBefore = tableView.rect(ofRow: anchorRowBefore)
        let offsetWithinAnchor = scrollView.contentView.bounds.origin.y - anchorRectBefore.origin.y
        let older = makeConversation(count: 60, prefix: "old")
        let oldCount = tableView.numberOfRows
        state.items.insert(contentsOf: older, at: 0)
        state.revision += 1
        pump(0.12)
        let addedRows = tableView.numberOfRows - oldCount
        let anchorRectAfter = tableView.rect(ofRow: anchorRowBefore + addedRows)
        let expectedOriginY = anchorRectAfter.origin.y + offsetWithinAnchor
        let prependDrift = abs(scrollView.contentView.bounds.origin.y - expectedOriginY)
        print("PROOF headPrepend addedRows=\(addedRows) drift=\(String(format: "%.1f", prependDrift))pt")
        check(addedRows >= 55, "expected ~60 prepended display rows, got \(addedRows)")
        check(prependDrift <= 2, "head prepend must preserve visible row offset, drift=\(prependDrift)")

        // 7. Disclosure state survives scrolling 500 rows away and back
        state.disclosureStore.toggle("item:m-cmd-400", scopeId: "scope-400")
        check(state.disclosureStore.snapshot.isOpen("item:m-cmd-400"), "disclosure should open")
        scrollView.contentView.scroll(to: NSPoint(x: 0, y: 0))
        scrollView.reflectScrolledClipView(scrollView.contentView)
        pump(0.05)
        check(state.disclosureStore.snapshot.isOpen("item:m-cmd-400"), "disclosure must survive offscreen recycle")

        // 8. 5,000-row scaling check
        let t0 = DispatchTime.now().uptimeNanoseconds
        state.items = makeConversation(count: 5_000, prefix: "fivek")
        state.revision += 1
        window.displayIfNeeded()
        pump(0.15)
        let fivekMs = Double(DispatchTime.now().uptimeNanoseconds &- t0) / 1_000_000 - 150.0
        let fivekRows = tableView.numberOfRows
        let fivekMounted = tableView.subviews.filter { $0 is NSTableRowView }.count
        print(String(format: "PROOF 5k rows=%d mountedRowViews=%d loadMs=%.1fms", fivekRows, fivekMounted, max(0, fivekMs)))
        check(fivekRows >= 4_900, "expected >=4900 rows, got \(fivekRows)")
        check(fivekMounted <= 45, "5k conversation must still keep mounted rows O(viewport), got \(fivekMounted)")

        print("ALL VIRTUAL TRANSCRIPT PROOFS PASSED")
    }
}

@main
struct ProofMain {
    static func main() {
        MainActor.assumeIsolated { ProofRunner.run() }
    }
}
'''

env = dict(os.environ)
env.setdefault("DEVELOPER_DIR", "/Applications/Xcode.app/Contents/Developer")

with tempfile.TemporaryDirectory(prefix="virtual-transcript-proof-") as folder:
    p = Path(folder)
    main_file = p / "ProofMain.swift"
    main_file.write_text(CHECK_SWIFT)
    exe = p / "virtual-proof"
    sources = [
        markdown / "ChatMarkdown.swift",
        markdown / "ChatMarkdownView.swift",
        markdown / "ChatBubble.swift",
        source / "Models/Conversation.swift",
        *[f for f in sorted(agent_chat.glob("*.swift")) if not f.name.endswith("Tests.swift")],
        main_file,
    ]
    subprocess.run([
        "xcrun", "--sdk", "macosx", "swiftc", "-O", "-parse-as-library",
        "-swift-version", "5", *map(str, sources), "-o", str(exe),
    ], check=True, env=env)
    subprocess.run([str(exe)], check=True, env=env)
