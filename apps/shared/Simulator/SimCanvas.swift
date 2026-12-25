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
    /// The simulator is to type into; ignored here, where the keyboard is always at hand.
    var showsKeyboard = false
    let onFocus: () -> Void

    func makeNSView(context: Context) -> SimCanvasNSView { SimCanvasNSView() }

    func updateNSView(_ view: SimCanvasNSView, context: Context) {
        view.onInput = { [session] in session.input($0) }
        view.onPaste = { [session] in session.paste($0) }
        view.onResize = { [session] in session.resize(width: $0, height: $1) }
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
    var drives = true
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
        guard drives, let point = SimGeometry.fraction(location(event), in: picture) else {
            return super.scrollWheel(with: event)
        }
        let factor: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 40
        let dx = -event.scrollingDeltaX * factor / picture.width
        let dy = -event.scrollingDeltaY * factor / picture.height
        guard dx != 0 || dy != 0 else { return }
        onInput?(.scroll(point, dx: dx, dy: dy))
    }

    // MARK: - Keyboard

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard drives, window?.firstResponder === self,
            event.modifierFlags.intersection([.command, .control, .option]) == .command
        else { return super.performKeyEquivalent(with: event) }
        if event.charactersIgnoringModifiers?.lowercased() == "v" {
            if let text = NSPasteboard.general.string(forType: .string) { onPaste?(text) }
            return true
        }
        let press = Self.press(event)
        guard let code = press.code, SimKeyPress.editing.contains(code) else {
            return super.performKeyEquivalent(with: event)
        }
        press.events(on: platform).forEach { onInput?($0) }
        return true
    }

    override func keyDown(with event: NSEvent) {
        guard drives else { return super.keyDown(with: event) }
        Self.press(event).events(on: platform).forEach { onInput?($0) }
    }

    private static func press(_ event: NSEvent) -> SimKeyPress {
        let flags = event.modifierFlags
        return SimKeyPress(
            code: SimKeyPress.code(macKey: event.keyCode), characters: event.characters ?? "",
            shift: flags.contains(.shift), control: flags.contains(.control), option: flags.contains(.option),
            command: flags.contains(.command))
    }
}
#endif
