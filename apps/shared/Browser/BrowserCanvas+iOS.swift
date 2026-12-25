#if os(iOS)
import SwiftUI
import UIKit

/// iPad and iPhone twin of the Mac browser canvas. Driving: tap to click, drag to scroll, and
/// the on-screen or hardware keyboard types into the page. Watching (`drives: false`, the
/// iPhone while an agent drives): pinch and drag zoom and pan the picture on this device only;
/// nothing reaches the page, and the page is never resized.
struct BrowserCanvas: UIViewRepresentable {
    let image: CGImage?
    let cssSize: CGSize
    var drives = true
    let onInput: (BrowserInputEvent) -> Void
    let onResize: (Int, Int, Double) -> Void
    let onCopy: () -> Void
    let onFocus: () -> Void

    func makeUIView(context: Context) -> BrowserCanvasUIView {
        BrowserCanvasUIView()
    }

    func updateUIView(_ view: BrowserCanvasUIView, context: Context) {
        view.onInput = onInput
        view.onResize = onResize
        view.onCopy = onCopy
        view.onFocus = onFocus
        view.cssSize = cssSize
        view.image = image
        view.drives = drives
    }
}

final class BrowserCanvasUIView: UIView, UIKeyInput {
    var onInput: ((BrowserInputEvent) -> Void)?
    var onResize: ((Int, Int, Double) -> Void)?
    var onCopy: (() -> Void)?
    var onFocus: (() -> Void)?
    var cssSize = CGSize(width: 1280, height: 800)
    var image: CGImage? {
        didSet {
            guard image !== oldValue else { return }
            picture.contents = image
        }
    }
    /// Whether gestures and keys act on the page. Taking control reports this view's size, so
    /// the page lays out for it; watching never does.
    var drives = true {
        didSet {
            guard drives != oldValue else { return }
            zoom = 1; offset = .zero; applyZoom()
            for gesture in driveGestures { gesture.isEnabled = drives }
            for gesture in watchGestures { gesture.isEnabled = !drives }
            // Pinching needs two touches; driving keeps the iPad's single-touch input.
            isMultipleTouchEnabled = !drives
            if drives {
                lastSize = .zero
                setNeedsLayout()
            } else {
                // After the SwiftUI update this is called from: dropping the keyboard lays the
                // window out again, and within the update that can hang the app.
                Task { [weak self] in
                    guard let self, !drives, isFirstResponder else { return }
                    resignFirstResponder()
                }
            }
        }
    }
    /// The frame, in its own layer so watching can zoom it without touching the page.
    private let picture = CALayer()
    private var driveGestures: [UIGestureRecognizer] = []
    private var watchGestures: [UIGestureRecognizer] = []
    private var zoom: CGFloat = 1
    private var offset = CGPoint.zero
    private var pinchStart: CGFloat = 1
    private var lastPan = CGPoint.zero
    private var lastSize = CGSize.zero

    // UITextInputTraits: page text is not prose to autocorrect.
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no

    override init(frame: CGRect) {
        super.init(frame: frame)
        picture.contentsGravity = .resize
        layer.addSublayer(picture)
        backgroundColor = .white
        clipsToBounds = true
        isMultipleTouchEnabled = false
        let tap = UITapGestureRecognizer(target: self, action: #selector(tapped(_:)))
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pan.maximumNumberOfTouches = 2
        let pointerScroll = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pointerScroll.allowedScrollTypesMask = .continuous
        pointerScroll.allowedTouchTypes = []
        driveGestures = [tap, pan, pointerScroll]
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(pinched(_:)))
        let look = UIPanGestureRecognizer(target: self, action: #selector(looked(_:)))
        let reset = UITapGestureRecognizer(target: self, action: #selector(resetZoom))
        reset.numberOfTapsRequired = 2
        watchGestures = [pinch, look, reset]
        for gesture in watchGestures { gesture.isEnabled = false }
        for gesture in driveGestures + watchGestures { addGestureRecognizer(gesture) }
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var canBecomeFirstResponder: Bool { drives }

    override func layoutSubviews() {
        super.layoutSubviews()
        applyZoom()
        guard drives, bounds.size != lastSize, bounds.width >= 1, bounds.height >= 1 else { return }
        lastSize = bounds.size
        onResize?(Int(bounds.width.rounded()), Int(bounds.height.rounded()), Double(traitCollection.displayScale))
    }

    private func pagePoint(_ p: CGPoint) -> CGPoint {
        let sx = bounds.width > 0 ? cssSize.width / bounds.width : 1
        let sy = bounds.height > 0 ? cssSize.height / bounds.height : 1
        return CGPoint(x: p.x * sx, y: p.y * sy)
    }

    // MARK: - Watching

    private func applyZoom() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        picture.frame = CGRect(
            x: offset.x, y: offset.y, width: bounds.width * zoom, height: bounds.height * zoom)
        CATransaction.commit()
    }

    /// Keeps the zoomed picture covering the view.
    private func clampOffset() {
        offset.x = min(0, max(bounds.width - bounds.width * zoom, offset.x))
        offset.y = min(0, max(bounds.height - bounds.height * zoom, offset.y))
    }

    @objc private func pinched(_ gesture: UIPinchGestureRecognizer) {
        if gesture.state == .began { pinchStart = zoom }
        let anchor = gesture.location(in: self)
        let next = min(4, max(1, pinchStart * gesture.scale))
        // Zoom about the fingers: the picture point under them stays put.
        offset.x = anchor.x - (anchor.x - offset.x) * next / zoom
        offset.y = anchor.y - (anchor.y - offset.y) * next / zoom
        zoom = next
        clampOffset()
        applyZoom()
    }

    @objc private func looked(_ gesture: UIPanGestureRecognizer) {
        let translation = gesture.translation(in: self)
        gesture.setTranslation(.zero, in: self)
        offset.x += translation.x
        offset.y += translation.y
        clampOffset()
        applyZoom()
    }

    @objc private func resetZoom() {
        zoom = 1; offset = .zero; applyZoom()
    }

    // MARK: - Driving

    @objc private func tapped(_ gesture: UITapGestureRecognizer) {
        becomeFirstResponder()
        onFocus?()
        let p = pagePoint(gesture.location(in: self))
        onInput?(.mouse(action: .move, x: p.x, y: p.y, button: .none, clickCount: 0, modifiers: 0))
        onInput?(.mouse(action: .down, x: p.x, y: p.y, button: .left, clickCount: 1, modifiers: 0))
        onInput?(.mouse(action: .up, x: p.x, y: p.y, button: .left, clickCount: 1, modifiers: 0))
    }

    @objc private func panned(_ gesture: UIPanGestureRecognizer) {
        let translation = gesture.translation(in: self)
        if gesture.state == .began { lastPan = .zero }
        let dx = translation.x - lastPan.x
        let dy = translation.y - lastPan.y
        lastPan = translation
        guard dx != 0 || dy != 0 else { return }
        let p = pagePoint(gesture.location(in: self))
        let s = pagePoint(CGPoint(x: dx, y: dy))
        // Content follows the finger: dragging up scrolls the page down.
        onInput?(.wheel(x: p.x, y: p.y, dx: -s.x, dy: -s.y, modifiers: 0))
    }

    // MARK: - UIKeyInput

    var hasText: Bool { true }

    func insertText(_ text: String) {
        guard drives else { return }
        if text == "\n" {
            press("Enter")
        } else {
            onInput?(.text(text))
        }
    }

    func deleteBackward() {
        guard drives else { return }
        press("Backspace")
    }

    private func press(_ key: String, modifiers: Int = 0) {
        let text: String? = key == "Enter" ? "\r" : nil
        onInput?(.key(down: true, key: key, code: nil, text: text, modifiers: modifiers))
        onInput?(.key(down: false, key: key, code: nil, text: nil, modifiers: modifiers))
    }

    // MARK: - Hardware keyboard

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard drives else { return super.pressesBegan(presses, with: event) }
        var unhandled = Set<UIPress>()
        for press in presses {
            guard let key = press.key else {
                unhandled.insert(press)
                continue
            }
            let modifiers = Self.modifiers(key.modifierFlags)
            if key.modifierFlags.contains(.command) {
                switch key.charactersIgnoringModifiers.lowercased() {
                case "v":
                    if let text = UIPasteboard.general.string, !text.isEmpty { onInput?(.text(text)) }
                    continue
                case "c":
                    onCopy?()
                    continue
                default:
                    break
                }
            }
            if let named = Self.namedKey(key.keyCode) {
                self.press(named, modifiers: modifiers)
            } else {
                unhandled.insert(press)  // characters arrive through insertText
            }
        }
        if !unhandled.isEmpty { super.pressesBegan(unhandled, with: event) }
    }

    static func modifiers(_ flags: UIKeyModifierFlags) -> Int {
        var m = BrowserModifiers()
        if flags.contains(.alternate) { m.insert(.alt) }
        if flags.contains(.control) { m.insert(.control) }
        if flags.contains(.command) { m.insert(.meta) }
        if flags.contains(.shift) { m.insert(.shift) }
        return m.rawValue
    }

    static func namedKey(_ code: UIKeyboardHIDUsage) -> String? {
        switch code {
        case .keyboardTab: "Tab"
        case .keyboardEscape: "Escape"
        case .keyboardDeleteForward: "Delete"
        case .keyboardLeftArrow: "ArrowLeft"
        case .keyboardRightArrow: "ArrowRight"
        case .keyboardUpArrow: "ArrowUp"
        case .keyboardDownArrow: "ArrowDown"
        case .keyboardHome: "Home"
        case .keyboardEnd: "End"
        case .keyboardPageUp: "PageUp"
        case .keyboardPageDown: "PageDown"
        default: nil
        }
    }
}
#endif
