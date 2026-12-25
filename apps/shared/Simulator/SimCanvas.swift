#if os(macOS)
import AppKit
import SwiftUI

/// Draws a simulator's screen, whole and in proportion, and turns the mouse, trackpad and
/// keyboard into its input. Holding Option while dragging pinches, as in Apple's Simulator.
struct SimCanvas: NSViewRepresentable {
    let session: SimSession
    let image: CGImage?
    let screen: CGSize?
    /// False for a person who may only watch.
    let drives: Bool
    /// Clicks pick an element instead of touching.
    var selects = false
    /// The simulator is to type into; ignored here, where the keyboard is always at hand.
    var showsKeyboard = false
    let onFocus: () -> Void

    func makeNSView(context: Context) -> SimCanvasNSView { SimCanvasNSView() }

    func updateNSView(_ view: SimCanvasNSView, context: Context) {
        view.onInput = { [session] in session.input($0) }
        view.onPaste = { [session] in session.paste($0) }
        view.onResize = { [session] in session.resize(width: $0, height: $1) }
        view.onShortcut = { [session] in session.perform($0) }
        view.onSelect = { [session] point in Task { await session.select(at: point) } }
        view.onCancel = { [session] in session.stopSelecting() }
        view.selects = selects
        view.onFocus = onFocus
        view.drives = drives
        view.platform = session.sim?.platform ?? .ios
        view.image = image
        view.screen = screen
        view.setAccessibilityLabel(session.name)
    }
}

final class SimCanvasNSView: NSView, ChatComposerTypeAheadExempt {
    var onInput: ((SimInputEvent) -> Void)?
    var onPaste: ((String) -> Void)?
    var onResize: ((Int, Int) -> Void)?
    var onFocus: (() -> Void)?
    var onShortcut: ((SimShortcut) -> Void)?
    var onSelect: ((CGPoint) -> Void)?
    var onCancel: (() -> Void)?
    var drives = true
    var selects = false {
        didSet {
            guard selects != oldValue else { return }
            window?.invalidateCursorRects(for: self)
            // Escape leaves it, wherever the keyboard was.
            if selects { window?.makeFirstResponder(self) }
        }
    }
    var platform = SimPlatform.ios
    var image: CGImage? {
        didSet {
            guard image !== oldValue else { return }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            layer?.contents = image
            CATransaction.commit()
        }
    }
    var screen: CGSize? {
        didSet { if screen != oldValue { reportSize() } }
    }

    /// What an accent or an input method has composed so far; sent once it is final.
    private var composing = ""
    /// The key being typed, while the text system looks at it.
    private var typing: SimKeyPress?

    private enum Pointer { case up, finger, pinch }
    private var pointer = Pointer.up

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        layer?.contentsGravity = .resizeAspect
        setAccessibilityElement(true)
        setAccessibilityRole(.image)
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
        guard let screen,
            let size = SimGeometry.pixels(screen, in: bounds, scale: window?.backingScaleFactor ?? 2)
        else { return }
        onResize?(size.width, size.height)
    }

    /// Where the picture is, which may be narrower or shorter than this view.
    private var picture: CGRect {
        guard let image else { return .zero }
        return SimGeometry.fit(CGSize(width: image.width, height: image.height), in: bounds)
    }

    private func location(_ event: NSEvent) -> CGPoint { convert(event.locationInWindow, from: nil) }

    // MARK: - Mouse

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        onFocus?()
        guard drives, let point = SimGeometry.fraction(location(event), in: picture) else { return }
        guard !selects else {
            onSelect?(point)
            return
        }
        pointer = event.modifierFlags.contains(.option) ? .pinch : .finger
        touch(.begin, point)
    }

    override func mouseDragged(with event: NSEvent) { follow(.move, event) }

    override func mouseUp(with event: NSEvent) {
        follow(.end, event)
        pointer = .up
    }

    private func follow(_ phase: SimInputEvent.Phase, _ event: NSEvent) {
        guard pointer != .up, let point = SimGeometry.clamped(location(event), in: picture) else { return }
        touch(phase, point)
    }

    private func touch(_ phase: SimInputEvent.Phase, _ point: CGPoint) {
        onInput?(.touch(phase, point, second: pointer == .pinch ? SimGeometry.mirrored(point) : nil))
    }

    override func scrollWheel(with event: NSEvent) {
        let picture = picture
        guard drives, !selects, let point = SimGeometry.fraction(location(event), in: picture) else {
            return super.scrollWheel(with: event)
        }
        let factor: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 40
        let dx = -event.scrollingDeltaX * factor / picture.width
        let dy = -event.scrollingDeltaY * factor / picture.height
        guard dx != 0 || dy != 0 else { return }
        onInput?(.scroll(point, dx: dx, dy: dy))
    }

    override func resetCursorRects() {
        if selects { addCursorRect(picture, cursor: .crosshair) }
    }

    // MARK: - Keyboard

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard drives, window?.firstResponder === self,
            event.modifierFlags.intersection([.command, .control, .option]) == .command
        else { return super.performKeyEquivalent(with: event) }
        let press = Self.press(event)
        if let shortcut = press.simShortcut {
            if !event.isARepeat { onShortcut?(shortcut) }
            return true
        }
        // The simulator is only looked at.
        guard !selects else { return super.performKeyEquivalent(with: event) }
        if press.isPaste {
            if let text = NSPasteboard.general.string(forType: .string) { onPaste?(text) }
            return true
        }
        guard !press.isAppShortcut else { return super.performKeyEquivalent(with: event) }
        send(press)
        return true
    }

    override func keyDown(with event: NSEvent) {
        let press = Self.press(event)
        guard !selects else {
            if press.code == "Escape" { onCancel?() }
            return
        }
        guard drives, !press.isAppShortcut else { return super.keyDown(with: event) }
        guard composes(press) else { return send(press) }
        typing = press
        defer { typing = nil }
        inputContext?.handleEvent(event)
    }

    private func send(_ press: SimKeyPress) { press.events(on: platform).forEach { onInput?($0) } }

    /// Whether the text system must see the key first. Others go straight to the simulator, so a
    /// held letter repeats there instead of offering accents here.
    private func composes(_ press: SimKeyPress) -> Bool {
        guard !press.command, !press.control else { return false }
        if hasMarkedText() || press.isDead { return true }
        let source = inputContext?.selectedKeyboardInputSource ?? ""
        return !source.isEmpty && !source.hasPrefix("com.apple.keylayout.")
    }

    override func resignFirstResponder() -> Bool {
        composing = ""
        inputContext?.discardMarkedText()
        return super.resignFirstResponder()
    }

    private static func press(_ event: NSEvent) -> SimKeyPress {
        let flags = event.modifierFlags
        return SimKeyPress(
            code: SimKeyPress.code(macKey: event.keyCode), characters: event.characters ?? "",
            shift: flags.contains(.shift), control: flags.contains(.control), option: flags.contains(.option),
            command: flags.contains(.command))
    }
}

/// Accents (a dead key, then a letter) and input methods: only finished text is sent.
extension SimCanvasNSView: NSTextInputClient {
    func insertText(_ string: Any, replacementRange: NSRange) {
        composing = ""
        let text = Self.plain(string)
        guard drives, !selects, !text.isEmpty else { return }
        // A key that typed just itself goes as that key.
        if let typing, typing.characters == text { send(typing) } else { onInput?(.text(text)) }
    }

    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        composing = Self.plain(string)
    }

    func unmarkText() {
        guard !composing.isEmpty else { return }
        insertText(composing, replacementRange: NSRange(location: NSNotFound, length: 0))
    }

    /// The text system has no use for the key (an arrow, Return): the simulator may.
    override func doCommand(by selector: Selector) {
        if drives, let typing { send(typing) }
    }

    func hasMarkedText() -> Bool { !composing.isEmpty }
    func markedRange() -> NSRange {
        NSRange(location: composing.isEmpty ? NSNotFound : 0, length: composing.utf16.count)
    }
    func selectedRange() -> NSRange { NSRange(location: composing.utf16.count, length: 0) }
    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [] }
    func attributedSubstring(forProposedRange range: NSRange, actualRange: NSRangePointer?) -> NSAttributedString? { nil }
    func characterIndex(for point: NSPoint) -> Int { NSNotFound }

    /// Where an input method puts its choices: under the picture, since the field is not known.
    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        let under = CGRect(x: bounds.midX, y: bounds.maxY - 1, width: 1, height: 1)
        return window?.convertToScreen(convert(under, to: nil)) ?? .zero
    }

    private static func plain(_ string: Any) -> String {
        (string as? NSAttributedString)?.string ?? string as? String ?? ""
    }
}
#endif
