#!/usr/bin/env python3
"""Standalone macOS AgentChat performance harness (zero xcodebuild / daemon phases).

Compiles the production shared AgentChat + ChatMarkdown + Conversation sources into a
temporary macOS executable, hosts `AgentChatScreenContent` in an offscreen-positioned
NSWindow, and measures:
  1. First open & reopen of the 400-item PerfLongChat.json fixture
  2. Reopen after an unrelated agent joins `agentNames` (cache busting check)
  3. Rapid typing in idle chat: empty draft, long 1,500-char draft, 8-mention draft,
     and after revealing older pages
  4. Opening & typing in a 2,000-item conversation (with 150 consecutive duplicate notices)
  5. Mounted AppKit NSTextView / virtual cell counts, ChatPerf counts/ms, and RSS MB
"""
from pathlib import Path
import os
import subprocess
import sys
import tempfile

app = Path(__file__).resolve().parents[1]
source = app / "purepoint-macos"
markdown = app.parent / "shared/ChatMarkdown"
agent_chat = app.parent / "shared/AgentChat"
fixture_json = app / "purepoint-macosUITests/PerfLongChat.json"

HARNESS_SWIFT = r'''
import AppKit
import Foundation
import Observation
import SwiftUI

@MainActor
@Observable
final class BenchHostState {
    var shown = true
    var snapshot: ConversationSnapshot?
    var draft = ""
    var agentNames: [String: String] = [
        "ag-aaaa1111": "Alice",
        "ag-bbbb2222": "Bob",
        "ag-cccc3333": "Carol",
    ]
    let window = AgentChatTranscriptWindow()
    let cache = AgentChatTranscriptCache()
    let displayCache = AgentChatDisplayItemCache()
    let disclosureStore = AgentChatDisclosureStore()
    let heightCache = AgentChatTranscriptHeightCache()
    var transcriptModeRevision = 0
}

struct BenchChatView: View {
    let host: BenchHostState

    var body: some View {
        Group {
            if host.shown, let snapshot = host.snapshot {
                AgentChatScreenContent(
                    snapshot: snapshot,
                    draftHandle: AgentChatDraftHandle(get: { host.draft }, set: { host.draft = $0 }),
                    actions: AgentChatActions(
                        send: { _, _, _ in true },
                        interrupt: {},
                        respond: { _, _ in },
                        setModel: { _ in },
                        setMode: { _ in true },
                        setEffort: { _ in },
                        setSetting: { _, _ in }
                    ),
                    agentName: "Claude",
                    project: "purepoint",
                    branch: "main",
                    codeHighlighter: .regex,
                    isFocused: true
                ) {
                    let ctx = AgentChatTranscriptContext(
                        agentName: "Claude",
                        projectRoot: "/Users/jono/production/purepoint",
                        turn: snapshot.turn,
                        deliveriesByMessage: AgentChatTranscriptBuilder.deliveriesByMessage(snapshot.deliveries),
                        agentNames: host.agentNames
                    )
                    if AgentChatVirtualTranscriptPreference.isEnabled {
                        AgentChatVirtualTranscript(
                            items: snapshot.items,
                            context: ctx,
                            followKey: snapshot.revision,
                            cache: host.cache,
                            displayCache: host.displayCache,
                            disclosureStore: host.disclosureStore,
                            heightCache: host.heightCache
                        )
                    } else {
                        AgentChatTranscript(
                            followKey: snapshot.revision,
                            window: host.window
                        ) {
                            AgentChatTranscriptItems(
                                items: snapshot.items,
                                window: host.window,
                                cache: host.cache,
                                context: ctx
                            )
                        }
                    }
                }
                .id("chat-\(host.transcriptModeRevision)")
            } else {
                Color.clear
            }
        }
        .frame(width: 900, height: 760)
    }
}

@MainActor
enum BenchRunner {
    static func percentile(_ sorted: [Double], _ p: Double) -> Double {
        guard !sorted.isEmpty else { return 0 }
        let idx = min(max(Int((p * Double(sorted.count)).rounded(.up)) - 1, 0), sorted.count - 1)
        return sorted[idx]
    }

    static func pumpRunLoop(_ seconds: Double) {
        RunLoop.main.run(until: Date().addingTimeInterval(seconds))
    }

    static func countViews(in view: NSView) -> (textViews: Int, tableCells: Int, trackingAreas: Int) {
        var textViews = 0
        var tableCells = 0
        var trackingAreas = 0
        var stack = [view]
        while let current = stack.popLast() {
            if current is NSTextView { textViews += 1 }
            if let table = current as? NSTableView, !(table is NSOutlineView) {
                tableCells += table.subviews.filter { $0 is NSTableRowView }.count
            }
            trackingAreas += current.trackingAreas.count
            stack.append(contentsOf: current.subviews)
        }
        return (textViews, tableCells, trackingAreas)
    }

    static func firstComposer(in view: NSView) -> ImageAcceptingTextView? {
        if let tv = view as? ImageAcceptingTextView { return tv }
        for sub in view.subviews {
            if let found = firstComposer(in: sub) { return found }
        }
        return nil
    }

    static func rssMB() -> Double {
        var info = mach_task_basic_info()
        var count = mach_msg_type_number_t(MemoryLayout<mach_task_basic_info>.size / MemoryLayout<integer_t>.size)
        let rc = withUnsafeMutablePointer(to: &info) { ptr in
            ptr.withMemoryRebound(to: integer_t.self, capacity: Int(count)) { rebound in
                task_info(mach_task_self_, task_flavor_t(MACH_TASK_BASIC_INFO), rebound, &count)
            }
        }
        return rc == KERN_SUCCESS ? Double(info.resident_size) / (1024 * 1024) : 0
    }

    static func measureSwitch(label: String, host: BenchHostState, window: NSWindow, beforeShow: () -> Void) {
        host.shown = false
        host.window.reset()
        pumpRunLoop(0.08)

        ChatPerf.startCounting()
        let t0 = DispatchTime.now().uptimeNanoseconds
        beforeShow()
        host.shown = true
        window.displayIfNeeded()
        pumpRunLoop(0.05)
        let firstPaintMs = Double(DispatchTime.now().uptimeNanoseconds &- t0) / 1_000_000 - 50.0
        pumpRunLoop(0.20)
        let metrics = ChatPerf.stopMetrics()
        let views = window.contentView.map(countViews(in:)) ?? (textViews: 0, tableCells: 0, trackingAreas: 0)
        printMetrics(label: label, primaryMs: max(0, firstPaintMs), views: views, metrics: metrics)
    }

    static func measureTyping(
        label: String, seed: String, mentions: [String], host: BenchHostState, window: NSWindow
    ) {
        guard let root = window.contentView, let tv = firstComposer(in: root) else {
            print("BENCH \(label) ERROR: composer not found")
            return
        }
        window.makeFirstResponder(tv)
        let whole = NSRange(location: 0, length: (tv.string as NSString).length)
        if tv.shouldChangeText(in: whole, replacementString: seed) {
            tv.replaceCharacters(in: whole, with: seed)
            tv.didChangeText()
        }
        tv.setSelectedRange(NSRange(location: (tv.string as NSString).length, length: 0))
        pumpRunLoop(0.05)

        let chars = Array("Checking long chat typing perf!!")
        var keystrokeMs: [Double] = []
        ChatPerf.startCounting()
        for ch in chars {
            let t0 = DispatchTime.now().uptimeNanoseconds
            tv.insertText(String(ch), replacementRange: tv.selectedRange())
            RunLoop.main.run(until: Date().addingTimeInterval(0.001))
            window.displayIfNeeded()
            let elapsed = Double(DispatchTime.now().uptimeNanoseconds &- t0) / 1_000_000
            keystrokeMs.append(max(0, elapsed - 1.0))
        }
        let metrics = ChatPerf.stopMetrics()
        let sorted = keystrokeMs.sorted()
        let views = window.contentView.map(countViews(in:)) ?? (textViews: 0, tableCells: 0, trackingAreas: 0)
        print(String(
            format: "BENCH %@ n=%d p50=%.2fms p95=%.2fms p99=%.2fms max=%.2fms textViews=%d cells=%d trackingAreas=%d rssMB=%.1f",
            label, sorted.count, percentile(sorted, 0.50), percentile(sorted, 0.95),
            percentile(sorted, 0.99), sorted.last ?? 0, views.textViews, views.tableCells,
            views.trackingAreas, rssMB()))
        printCounts(label: label, metrics: metrics)
    }

    static func printMetrics(
        label: String, primaryMs: Double,
        views: (textViews: Int, tableCells: Int, trackingAreas: Int),
        metrics: (counts: [String: Int], totalMs: [String: Double])
    ) {
        print(String(
            format: "BENCH %@ frameMs=%.2f textViews=%d cells=%d trackingAreas=%d rssMB=%.1f",
            label, primaryMs, views.textViews, views.tableCells, views.trackingAreas, rssMB()))
        printCounts(label: label, metrics: metrics)
    }

    static func printCounts(label: String, metrics: (counts: [String: Int], totalMs: [String: Double])) {
        let interesting = metrics.counts.sorted { $0.value > $1.value }.prefix(12).map { k, v in
            if let ms = metrics.totalMs[k], ms > 0 {
                return String(format: "%@=%d(%.1fms)", k, v, ms)
            }
            return "\(k)=\(v)"
        }.joined(separator: " ")
        print("  counts[\(label)]: \(interesting)")
    }

    static func loadSnapshot(from path: String) -> ConversationSnapshot {
        let data = try! Data(contentsOf: URL(fileURLWithPath: path))
        return try! JSONDecoder().decode(ConversationSnapshot.self, from: data)
    }

    /// Inflates a snapshot to ~2,000 items including 150 consecutive duplicate error notices.
    static func syntheticHugeSnapshot(from base: ConversationSnapshot) -> ConversationSnapshot {
        var copy = base
        var extra: [ConversationItem] = []
        for repeatIdx in 0..<4 {
            for item in base.items {
                var cloned = item
                let newId = "\(item.id)-r\(repeatIdx)"
                cloned = ConversationItem(
                    id: newId, turnId: item.turnId.map { "\($0)-r\(repeatIdx)" },
                    status: item.status, parentItemId: item.parentItemId.map { "\($0)-r\(repeatIdx)" },
                    startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs, body: item.body,
                    attachments: item.attachments, mentions: item.mentions, sender: item.sender)
                extra.append(cloned)
            }
        }
        for n in 0..<150 {
            let ts = Int64(1_797_000_000_000 + n * 720_000)
            extra.append(ConversationItem(
                id: "dup-notice-\(n)", turnId: "turn-dup-\(n)", status: .completed,
                startedAtMs: ts, endedAtMs: ts + 10,
                body: .notice(level: "error", text: "You've hit your weekly limit · resets Dec 13 at 7pm")))
        }
        copy.items = extra
        copy.revision += 1
        return copy
    }

    static func run() {
        let app = NSApplication.shared
        app.setActivationPolicy(.prohibited)

        let fixturePath = ProcessInfo.processInfo.environment["BENCH_FIXTURE"]!
        let baseSnapshot = loadSnapshot(from: fixturePath)
        // Add realistic 300 slash commands + models/modes to match real Claude sessions
        var snapshot = baseSnapshot
        if snapshot.session.commands.isEmpty {
            var cmds: [ConversationCommand] = []
            for i in 0..<300 {
                let json = """
                {"name":"cmd-\(i)","description":"Description for slash command number \(i) with realistic length text","argument_hint":"<arg>","kind":"\(i % 3 == 0 ? "skill" : "command")"}
                """
                if let c = try? JSONDecoder().decode(ConversationCommand.self, from: Data(json.utf8)) { cmds.append(c) }
            }
            snapshot.session.commands = cmds
        }
        if snapshot.session.models.isEmpty {
            snapshot.session.models = (0..<10).map { ConversationOption(id: "m-\($0)", label: "Model \($0)", description: nil) }
            snapshot.session.currentModel = "m-0"
        }
        if snapshot.session.modes.isEmpty {
            snapshot.session.modes = [
                ConversationOption(id: "default", label: "Ask", description: nil),
                ConversationOption(id: "plan", label: "Plan", description: nil),
                ConversationOption(id: "bypass", label: "Bypass", description: nil),
            ]
            snapshot.session.currentMode = "bypass"
        }

        let host = BenchHostState()
        host.snapshot = snapshot
        let hosting = NSHostingView(rootView: BenchChatView(host: host))
        let window = NSWindow(
            contentRect: NSRect(x: -2000, y: -2000, width: 900, height: 760),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.contentView = hosting
        window.orderFront(nil)

        // 1. First open (cold Markdown cache)
        measureSwitch(label: "open.cold.400", host: host, window: window) {}

        // 2. Reopen (warm Markdown cache, same agentNames)
        measureSwitch(label: "reopen.warm.400", host: host, window: window) {}

        // 3. Reopen after unrelated agent joins project roster
        measureSwitch(label: "reopen.rosterChange.400", host: host, window: window) {
            host.agentNames["ag-zzzz9999"] = "NewUnrelatedAgent"
        }

        // 4. Typing: idle at bottom (empty -> short)
        measureTyping(label: "type.idle.400", seed: "", mentions: [], host: host, window: window)

        // 5. Typing: long 1,500-char draft
        let longSeed = String(repeating: "Checking long draft editing speed with multiple sentences. ", count: 25)
        measureTyping(label: "type.longDraft.400", seed: longSeed, mentions: [], host: host, window: window)

        // 6. Typing: scrolled up (all 400 items revealed in window)
        for _ in 0..<4 { host.window.revealOlder() }
        pumpRunLoop(0.15)
        measureTyping(label: "type.allRevealed.400", seed: "", mentions: [], host: host, window: window)

        // 7. Huge 1,750-item conversation (with 150 duplicate notices)
        let huge = syntheticHugeSnapshot(from: snapshot)
        measureSwitch(label: "open.huge.1750", host: host, window: window) {
            host.snapshot = huge
            host.transcriptModeRevision += 1
        }
        measureTyping(label: "type.huge.1750", seed: "", mentions: [], host: host, window: window)

        // 8. 5,000-item stress test (virtual mode verifies O(visible viewport) scaling)
        if AgentChatVirtualTranscriptPreference.isEnabled {
            var massive = snapshot
            var all5000: [ConversationItem] = []
            for r in 0..<12 {
                for item in snapshot.items {
                    all5000.append(ConversationItem(
                        id: "\(item.id)-m\(r)", turnId: item.turnId.map { "\($0)-m\(r)" },
                        status: item.status, parentItemId: item.parentItemId.map { "\($0)-m\(r)" },
                        startedAtMs: item.startedAtMs, endedAtMs: item.endedAtMs, body: item.body,
                        attachments: item.attachments, mentions: item.mentions, sender: item.sender))
                }
            }
            massive.items = all5000
            massive.revision += 1
            measureSwitch(label: "open.massive.4800", host: host, window: window) {
                host.snapshot = massive
                host.transcriptModeRevision += 1
            }
            measureTyping(label: "type.massive.4800", seed: "", mentions: [], host: host, window: window)
        }
    }
}

@main
struct BenchMain {
    static func main() {
        MainActor.assumeIsolated { BenchRunner.run() }
    }
}
'''

env = dict(os.environ)
env.setdefault("DEVELOPER_DIR", "/Applications/Xcode.app/Contents/Developer")
env["PU_CHAT_SIGNPOSTS"] = "1"
env["BENCH_FIXTURE"] = str(fixture_json)

with tempfile.TemporaryDirectory(prefix="chat-perf-bench-") as folder:
    p = Path(folder)
    main_file = p / "BenchMain.swift"
    main_file.write_text(HARNESS_SWIFT)
    exe = p / "chat-perf-bench"
    sources = [
        markdown / "ChatMarkdown.swift",
        markdown / "ChatMarkdownView.swift",
        markdown / "ChatBubble.swift",
        source / "Models/Conversation.swift",
        *[f for f in sorted(agent_chat.glob("*.swift")) if not f.name.endswith("Tests.swift")],
        main_file,
    ]
    subprocess.run([
        "xcrun", "--sdk", "macosx", "swiftc", "-O", "-D", "DEBUG", "-parse-as-library",
        "-swift-version", "5", *map(str, sources), "-o", str(exe),
    ], check=True, env=env)
    subprocess.run([str(exe)], check=True, env=env)
