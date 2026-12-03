import SwiftUI
import XCTest
#if os(macOS)
import AppKit
#else
import UIKit
#endif

@testable import PurePoint

final class PointGuardPresentationTests: XCTestCase {
    @MainActor func testGivenBundledPiHistoryShouldCaptureOrdinaryChatBesidePointGuard() throws {
        let suite = "point-guard-presentation-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }

        let model = PiChatModel(defaults: defaults)
        let prompt = "Read the fixture"
        let reply = "The **fixture** is ready.\n\n```swift\nlet ready = true\n```"
        model.snapshot = PiSnapshot(
            version: 1, epoch: "fixture", revision: 1, busy: false, sessionId: "pi-fixture",
            title: "Fixture", messages: [
                PiChatMessage(id: "user", role: "user", text: prompt),
                PiChatMessage(id: "tool", role: "toolResult", text: "Fixture notes", activity: "read"),
                PiChatMessage(id: "assistant", role: "assistant", text: reply),
            ], tools: [], queue: [], dialogs: [], notices: [])
        let reference: [ConversationItem] = [
            ConversationItem(id: "user", turnId: "one", status: .completed, body: .userMessage(text: prompt)),
            ConversationItem(id: "tool", turnId: "one", status: .completed,
                             body: .tool(name: "read", category: "read", title: "read", input: "", output: "Fixture notes")),
            ConversationItem(id: "assistant", turnId: "one", status: .completed, body: .assistantMessage(text: reply)),
        ]
        let state = AppState(followsLocalDaemon: false)
        let comparison = HStack(spacing: 1) {
            PiPointGuardChatView(model: model, showSidebar: .constant(false), isFocused: false)
                .environment(state)
            AgentChatView(isEmpty: false, codeHighlighter: .treeSitter) {
                AgentChatHeaderBar(title: "Fixture", subtitle: "Agent chat", snapshot: nil)
            } transcript: {
                AgentChatTranscript(followKey: 0) {
                    AgentChatTranscriptItems(items: reference, context: AgentChatTranscriptContext(agentName: "Agent"))
                }
            } composer: {
                AgentChatComposerBox(
                    snapshot: nil, draft: .constant(""), agentName: "Agent",
                    actions: AgentChatActions(send: { _, _, _ in false }, interrupt: {}, respond: { _, _ in }),
                    composerDraft: AgentChatComposerDraft())
            }
        }
        .frame(width: 1_040, height: 560)
        .preferredColorScheme(.dark)

        #if os(macOS)
        let host = NSHostingView(rootView: comparison)
        let window = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 1_040, height: 560),
                              styleMask: [.borderless], backing: .buffered, defer: false)
        window.contentView = host
        window.orderFront(nil)
        defer { window.orderOut(nil) }
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))
        let bitmap = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: bitmap)
        let data = try XCTUnwrap(bitmap.representation(using: .png, properties: [:]))
        let capture = XCTAttachment(data: data, uniformTypeIdentifier: "public.png")
        #else
        let host = UIHostingController(rootView: comparison)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 1_040, height: 560))
        window.rootViewController = host
        window.isHidden = false
        defer { window.isHidden = true }
        host.view.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.3))
        let image = UIGraphicsImageRenderer(bounds: window.bounds).image { context in
            window.layer.render(in: context.cgContext)
        }
        let capture = XCTAttachment(image: image)
        #endif
        capture.name = "Bundled Pi Point Guard (left) and ordinary chat (right)"
        capture.lifetime = .keepAlways
        add(capture)
    }
}
