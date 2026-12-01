#if os(iOS)
import SwiftUI
import UIKit

/// iPad twin of the Mac browser canvas: tap to click, drag to scroll, and the on-screen or
/// hardware keyboard types into the page.
struct BrowserCanvas: UIViewRepresentable {
    let image: CGImage?
    let cssSize: CGSize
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
            layer.contents = image
        }
    }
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
        layer.contentsGravity = .resize
        backgroundColor = .white
        isMultipleTouchEnabled = false
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped(_:))))
        let pan = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pan.maximumNumberOfTouches = 2
        addGestureRecognizer(pan)
        let pointerScroll = UIPanGestureRecognizer(target: self, action: #selector(panned(_:)))
        pointerScroll.allowedScrollTypesMask = .continuous
        pointerScroll.allowedTouchTypes = []
        addGestureRecognizer(pointerScroll)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var canBecomeFirstResponder: Bool { true }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard bounds.size != lastSize, bounds.width >= 1, bounds.height >= 1 else { return }
        lastSize = bounds.size
        onResize?(Int(bounds.width.rounded()), Int(bounds.height.rounded()), Double(traitCollection.displayScale))
    }

    private func pagePoint(_ p: CGPoint) -> CGPoint {
        let sx = bounds.width > 0 ? cssSize.width / bounds.width : 1
        let sy = bounds.height > 0 ? cssSize.height / bounds.height : 1
        return CGPoint(x: p.x * sx, y: p.y * sy)
    }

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
        if text == "\n" {
            press("Enter")
        } else {
            onInput?(.text(text))
        }
    }

    func deleteBackward() { press("Backspace") }

    private func press(_ key: String, modifiers: Int = 0) {
        let text: String? = key == "Enter" ? "\r" : nil
        onInput?(.key(down: true, key: key, code: nil, text: text, modifiers: modifiers))
        onInput?(.key(down: false, key: key, code: nil, text: nil, modifiers: modifiers))
    }

    // MARK: - Hardware keyboard

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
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
