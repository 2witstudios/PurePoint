import SwiftUI

struct SidebarResizeHandle: View {
    var width: CGFloat
    var capacity: CGFloat
    var onResize: (CGFloat) -> Void
    var onCommit: (CGFloat) -> Void
    var onCancel: () -> Void
    var onToggleRail: () -> Void

    @GestureState private var dragging = false
    @FocusState private var focused: Bool
    @State private var hovered = false

    static var hitWidth: CGFloat {
        #if os(macOS)
        12
        #else
        30
        #endif
    }

    var body: some View {
        Color.clear
            .background {
                #if os(iOS)
                SplitDividerPointerArea()
                #endif
            }
            .overlay {
                Capsule()
                    .fill(dragging || hovered || focused ? Color.accentColor : Color(nsColor: Theme.sidebarIcon))
                    .frame(width: 3, height: 30)
                    .allowsHitTesting(false)
            }
            .frame(width: Self.hitWidth)
            .frame(maxHeight: .infinity)
            .contentShape(Rectangle())
            .onHover { inside in hovered = inside }
            #if os(macOS)
            .background { SidebarResizeCursor() }
            #endif
            .gesture(
                DragGesture(minimumDistance: 2, coordinateSpace: .global)
                    .updating($dragging) { _, state, _ in state = true }
                    .onChanged { onResize($0.translation.width) }
                    .onEnded { onCommit($0.translation.width) }
            )
            .onChange(of: dragging) { _, active in
                guard !active else { return }
                // SwiftUI can focus the divider on mouse-down. Release it when the drag stops.
                focused = false
                onCancel()
            }
            .onTapGesture(count: 2, perform: onToggleRail)
            .focusable()
            .focused($focused)
            .onKeyPress(.leftArrow) {
                adjust(increasing: false)
                return .handled
            }
            .onKeyPress(.rightArrow) {
                adjust(increasing: true)
                return .handled
            }
            .onKeyPress(.home) {
                onCommit(SidebarWidth.rail - width)
                return .handled
            }
            .onKeyPress(.end) {
                onCommit(capacity - width)
                return .handled
            }
            .onKeyPress(.return) {
                onToggleRail()
                return .handled
            }
            .accessibilityElement()
            .accessibilityIdentifier("sidebar-resize-handle")
            .accessibilityLabel("Resize sidebar")
            .accessibilityValue(width == SidebarWidth.rail ? "Rail" : "\(Int(width)) points")
            .accessibilityAdjustableAction { direction in
                switch direction {
                case .increment: adjust(increasing: true)
                case .decrement: adjust(increasing: false)
                @unknown default: break
                }
            }
            .accessibilityAction(named: width == SidebarWidth.rail ? "Expand sidebar" : "Collapse to rail") {
                onToggleRail()
            }
    }

    private func adjust(increasing: Bool) {
        let next = increasing
            ? max(SidebarWidth.minimumExpanded, width + 10)
            : width <= SidebarWidth.minimumExpanded
                ? SidebarWidth.rail : max(SidebarWidth.minimumExpanded, width - 10)
        onCommit(next - width)
    }
}

#if os(macOS)
private struct SidebarResizeCursor: NSViewRepresentable {
    final class CursorView: NSView {
        override func resetCursorRects() { addCursorRect(bounds, cursor: .resizeLeftRight) }
        override func hitTest(_ point: NSPoint) -> NSView? { nil }
    }

    func makeNSView(context: Context) -> NSView { CursorView() }
    func updateNSView(_ view: NSView, context: Context) {}
}
#endif
