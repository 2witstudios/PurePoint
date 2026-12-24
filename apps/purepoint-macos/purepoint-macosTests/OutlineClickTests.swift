#if os(macOS)
import AppKit
import SwiftUI
import Testing
@testable import PurePoint

/// On macOS 26 a border drawn over a card takes the clicks meant for the buttons in it. The button is
/// at the right end of a row, as in the cards that were dead: one that fills its card heard its clicks.
@MainActor
struct OutlineClickTests {
    @Test func aButtonInASettingsCardShouldTakeItsClick() async throws {
        #expect(try await clicksHeard { row in SettingsCard(title: "Card") { row } } == 1)
    }

    @Test func aButtonInAnOutlineShouldTakeItsClick() async throws {
        #expect(try await clicksHeard { row in row.outline(Color.primary, in: RoundedRectangle(cornerRadius: 10)) } == 1)
    }

    /// Clicks the button at the end of the row in `card`, and counts what it heard.
    private func clicksHeard(@ViewBuilder _ card: (AnyView) -> some View) async throws -> Int {
        var count = 0
        var button = CGRect.zero
        let row = HStack {
            Text("Name")
            Spacer(minLength: 0)
            Button("Open") { count += 1 }
                .buttonStyle(SettingsButtonStyle())
                .onGeometryChange(for: CGRect.self) { $0.frame(in: .global) } action: { button = $0 }
        }
        .padding(6)
        let window = NSWindow(
            contentRect: CGRect(x: 0, y: 0, width: 300, height: 120), styleMask: .borderless, backing: .buffered,
            defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: card(AnyView(row)).frame(width: 300, height: 120))
        window.orderFrontRegardless()
        defer { window.close() }
        try await Task.sleep(for: .milliseconds(300))
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            let event = try #require(NSEvent.mouseEvent(
                with: type, location: CGPoint(x: button.midX, y: 120 - button.midY), modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber, context: nil,
                eventNumber: 0, clickCount: 1, pressure: 1))
            window.sendEvent(event)
            try await Task.sleep(for: .milliseconds(50))
        }
        try await Task.sleep(for: .milliseconds(300))
        return count
    }
}
#endif
