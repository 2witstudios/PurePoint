#if os(macOS)
import AppKit
import SwiftUI

/// Draws a browser tab's frames and turns mouse, scroll and keyboard input into page input.
struct BrowserCanvas: NSViewRepresentable {
    let image: CGImage?
    let cssSize: CGSize
    let onInput: (BrowserInputEvent) -> Void
    let onResize: (Int, Int, Double) -> Void
    let onCopy: () -> Void
    let onFocus: () -> Void

    func makeNSView(context: Context) -> BrowserCanvasNSView {
        BrowserCanvasNSView()
    }

    func updateNSView(_ view: BrowserCanvasNSView, context: Context) {
        view.onInput = onInput
        view.onResize = onResize
        view.onCopy = onCopy
        view.onFocus = onFocus
        view.cssSize = cssSize
        view.image = image
    }
}

final class BrowserCanvasNSView: NSView, ChatComposerTypeAheadExempt {
    var onInput: ((BrowserInputEvent) -> Void)?
    var onResize: ((Int, Int, Double) -> Void)?
    var onCopy: (() -> Void)?
    var onFocus: (() -> Void)?
    var cssSize = CGSize(width: 1280, height: 800)
    var image: CGImage? {
        didSet {
            guard image !== oldValue else { return }
            layer?.contents = image
        }
    }
    private var lastMove = Date.distantPast
    private var trackingArea: NSTrackingArea?

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.contentsGravity = .resize
        layer?.backgroundColor = NSColor.white.cgColor
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    // MARK: - Size

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        reportSize()
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        reportSize()
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        reportSize()
    }

    private func reportSize() {
        guard bounds.width >= 1, bounds.height >= 1 else { return }
        let scale = Double(window?.backingScaleFactor ?? 2)
        onResize?(Int(bounds.width.rounded()), Int(bounds.height.rounded()), scale)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea { removeTrackingArea(trackingArea) }
        let area = NSTrackingArea(
            rect: bounds, options: [.mouseMoved, .activeInKeyWindow, .inVisibleRect], owner: self, userInfo: nil)
        addTrackingArea(area)
        trackingArea = area
    }

    // MARK: - Mouse

    /// A point in this view as CSS pixels in the page.
    private func pagePoint(_ event: NSEvent) -> CGPoint {
        let p = convert(event.locationInWindow, from: nil)
        let sx = bounds.width > 0 ? cssSize.width / bounds.width : 1
        let sy = bounds.height > 0 ? cssSize.height / bounds.height : 1
        return CGPoint(x: p.x * sx, y: p.y * sy)
    }

    private func mouse(_ action: BrowserInputEvent.MouseAction, _ button: BrowserInputEvent.MouseButton, _ event: NSEvent) {
        let p = pagePoint(event)
        onInput?(
            .mouse(
                action: action, x: p.x, y: p.y, button: button, clickCount: event.clickCount,
                modifiers: Self.modifiers(event.modifierFlags)))
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        onFocus?()
        mouse(.down, .left, event)
    }
    override func mouseUp(with event: NSEvent) { mouse(.up, .left, event) }
    override func mouseDragged(with event: NSEvent) { mouse(.move, .left, event) }
    override func rightMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        mouse(.down, .right, event)
    }
    override func rightMouseUp(with event: NSEvent) { mouse(.up, .right, event) }
    override func otherMouseDown(with event: NSEvent) { mouse(.down, .middle, event) }
    override func otherMouseUp(with event: NSEvent) { mouse(.up, .middle, event) }

    override func mouseMoved(with event: NSEvent) {
        // Hover only needs to keep up with the eye; over the mesh every line costs.
        let now = Date()
        guard now.timeIntervalSince(lastMove) > 1.0 / 30 else { return }
        lastMove = now
        mouse(.move, .none, event)
    }

    override func scrollWheel(with event: NSEvent) {
        let p = pagePoint(event)
        let factor: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 40
        onInput?(
            .wheel(
                x: p.x, y: p.y, dx: -event.scrollingDeltaX * factor, dy: -event.scrollingDeltaY * factor,
                modifiers: Self.modifiers(event.modifierFlags)))
    }

    // MARK: - Keyboard

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self, event.modifierFlags.contains(.command) else {
            return super.performKeyEquivalent(with: event)
        }
        switch event.charactersIgnoringModifiers?.lowercased() {
        case "v":
            if let text = NSPasteboard.general.string(forType: .string), !text.isEmpty { onInput?(.text(text)) }
            return true
        case "c":
            onCopy?()
            return true
        default:
            return super.performKeyEquivalent(with: event)
        }
    }

    override func keyDown(with event: NSEvent) { key(event, down: true) }
    override func keyUp(with event: NSEvent) { key(event, down: false) }

    private func key(_ event: NSEvent, down: Bool) {
        let modifiers = Self.modifiers(event.modifierFlags)
        let named = Self.namedKey(event.keyCode)
        let characters = event.characters ?? ""
        let key = named ?? (characters.isEmpty ? (event.charactersIgnoringModifiers ?? "") : characters)
        guard !key.isEmpty else { return }
        // Text is typed only by a plain (or shifted/option) press; chords are shortcuts.
        let typing = !event.modifierFlags.contains(.command) && !event.modifierFlags.contains(.control)
        let text: String? =
            if named == "Enter" { "\r" } else if named == nil, typing, Self.isPrintable(characters) { characters } else { nil }
        onInput?(.key(down: down, key: key, code: nil, text: down ? text : nil, modifiers: modifiers))
    }

    static func modifiers(_ flags: NSEvent.ModifierFlags) -> Int {
        var m = BrowserModifiers()
        if flags.contains(.option) { m.insert(.alt) }
        if flags.contains(.control) { m.insert(.control) }
        if flags.contains(.command) { m.insert(.meta) }
        if flags.contains(.shift) { m.insert(.shift) }
        return m.rawValue
    }

    static func isPrintable(_ text: String) -> Bool {
        guard let scalar = text.unicodeScalars.first else { return false }
        // AppKit reports arrows and function keys in the private-use area.
        return !text.isEmpty && scalar.value >= 0x20 && scalar.value != 0x7F && !(0xF700...0xF8FF).contains(scalar.value)
    }

    /// DOM key names for keys that type nothing, by macOS virtual key code.
    static func namedKey(_ keyCode: UInt16) -> String? {
        switch keyCode {
        case 36, 76: "Enter"
        case 48: "Tab"
        case 51: "Backspace"
        case 53: "Escape"
        case 117: "Delete"
        case 123: "ArrowLeft"
        case 124: "ArrowRight"
        case 125: "ArrowDown"
        case 126: "ArrowUp"
        case 115: "Home"
        case 119: "End"
        case 116: "PageUp"
        case 121: "PageDown"
        case 122: "F1"
        case 120: "F2"
        case 99: "F3"
        case 118: "F4"
        case 96: "F5"
        case 97: "F6"
        case 98: "F7"
        case 100: "F8"
        case 101: "F9"
        case 109: "F10"
        case 103: "F11"
        case 111: "F12"
        default: nil
        }
    }
}
#endif
