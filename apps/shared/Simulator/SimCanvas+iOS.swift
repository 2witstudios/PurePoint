#if os(iOS)
import SwiftUI
import UIKit

/// iPad and iPhone twin of the Mac simulator canvas. Fingers are the simulator's fingers, one or
/// two; a trackpad scrolls; a hardware keyboard types. The on-screen keyboard appears only when
/// asked for, since the simulator shows its own.
struct SimCanvas: UIViewRepresentable {
    let session: SimSession
    let image: CGImage?
    let screen: CGSize?
    /// False for a person who may only watch.
    let drives: Bool
    /// Taps pick an element instead of touching.
    var selects = false
    var showsKeyboard = false
    let onFocus: () -> Void

    func makeUIView(context: Context) -> SimCanvasUIView { SimCanvasUIView() }

    func updateUIView(_ view: SimCanvasUIView, context: Context) {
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
        view.showsKeyboard = showsKeyboard
        view.accessibilityLabel = session.name
    }
}

/// Repeats a held key until it is let go: UIKit reports a press only once.
@MainActor final class SimKeyRepeat {
    private let wait: Duration
    private let rate: Duration
    private var key: Int?
    private var task: Task<Void, Never>?

    /// iPadOS's own defaults.
    init(wait: Duration = .milliseconds(400), rate: Duration = .milliseconds(100)) {
        (self.wait, self.rate) = (wait, rate)
    }

    /// Only the last key pressed repeats, as on any keyboard.
    func hold(_ key: Int, _ press: @escaping @MainActor () -> Void) {
        stop()
        self.key = key
        task = Task { [wait, rate] in
            try? await Task.sleep(for: wait)
            while !Task.isCancelled {
                press()
                try? await Task.sleep(for: rate)
            }
        }
    }

    func release(_ key: Int) { if key == self.key { stop() } }

    func stop() {
        task?.cancel()
        (key, task) = (nil, nil)
    }
}

/// Not final only so a test can count its keyboard reloads.
class SimCanvasUIView: UIView, UIKeyInput {
    var onInput: ((SimInputEvent) -> Void)?
    var onPaste: ((String) -> Void)?
    var onResize: ((Int, Int) -> Void)?
    var onFocus: (() -> Void)?
    var onShortcut: ((SimShortcut) -> Void)?
    var onSelect: ((CGPoint) -> Void)?
    var onCancel: (() -> Void)?
    /// A finger already down when this changes is lifted there, and picks nothing.
    var selects = false {
        didSet {
            guard selects != oldValue else { return }
            waiting?.cancel()
            held.stop()
            send(tracker.cancelled())
        }
    }
    var platform = SimPlatform.ios
    var drives = true {
        didSet { if drives != oldValue { updateKeyboard() } }
    }
    var image: CGImage? {
        didSet {
            guard image !== oldValue else { return }
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            layer.contents = image
            CATransaction.commit()
        }
    }
    var screen: CGSize? {
        didSet { if screen != oldValue { reportSize() } }
    }
    var showsKeyboard = false {
        didSet { if showsKeyboard != oldValue { updateKeyboard() } }
    }

    /// Runs after the SwiftUI update that asked for it: moving the keyboard lays the window out
    /// again, and doing that inside the update sends SwiftUI round in circles for good.
    private func updateKeyboard() {
        Task { [weak self] in
            guard let self else { return }
            guard drives else {
                held.stop()
                send(tracker.cancelled())
                if isFirstResponder { resignFirstResponder() }
                return
            }
            if showsKeyboard, !isFirstResponder { becomeFirstResponder() }
            reloadInputViews()
        }
    }

    private var tracker = SimTouchTracker()
    private var waiting: Task<Void, Never>?
    private let held = SimKeyRepeat()
    /// An accent was typed: the next letter goes through the text system, which joins them.
    private var awaitsLetter = false
    /// Stands in for the on-screen keyboard while that is not wanted.
    private let noKeyboard = UIView()

    // UITextInputTraits: what is typed goes to the simulator as it is.
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.contentsGravity = .resizeAspect
        clipsToBounds = true
        isMultipleTouchEnabled = true
        isAccessibilityElement = true
        accessibilityTraits = [.image, .allowsDirectInteraction]
        let pointerScroll = UIPanGestureRecognizer(target: self, action: #selector(scrolled(_:)))
        pointerScroll.allowedScrollTypesMask = .all
        pointerScroll.allowedTouchTypes = []
        addGestureRecognizer(pointerScroll)
    }

    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var canBecomeFirstResponder: Bool { drives }
    override var inputView: UIView? { showsKeyboard ? nil : noKeyboard }
    /// No shortcut bar over the simulator either.
    override var inputAssistantItem: UITextInputAssistantItem {
        let item = super.inputAssistantItem
        item.leadingBarButtonGroups = []
        item.trailingBarButtonGroups = []
        return item
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        reportSize()
    }

    private func reportSize() {
        guard let screen, let size = SimGeometry.pixels(screen, in: bounds, scale: traitCollection.displayScale)
        else { return }
        onResize?(size.width, size.height)
    }

    /// Where the picture is, which may be narrower or shorter than this view.
    private var picture: CGRect {
        guard let image else { return .zero }
        return SimGeometry.fit(CGSize(width: image.width, height: image.height), in: bounds)
    }

    private func send(_ events: [SimInputEvent]) { events.forEach { onInput?($0) } }

    // MARK: - Fingers

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        onFocus?()
        guard drives else { return }
        if !isFirstResponder { becomeFirstResponder() }
        guard !selects else { return }
        for touch in touches {
            guard let point = SimGeometry.fraction(touch.location(in: self), in: picture) else { continue }
            send(tracker.began(touch.hash, at: point))
        }
        waiting?.cancel()
        guard tracker.isWaiting else { return }
        waiting = Task { [weak self] in
            try? await Task.sleep(for: .seconds(SimTouchTracker.wait))
            guard !Task.isCancelled, let self else { return }
            send(tracker.flush())
        }
    }

    override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        var points: [Int: CGPoint] = [:]
        for touch in touches { points[touch.hash] = SimGeometry.clamped(touch.location(in: self), in: picture) }
        send(tracker.moved(points))
    }

    override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        guard !selects else {
            if drives, touches.count == 1, let touch = touches.first,
                let point = SimGeometry.fraction(touch.location(in: self), in: picture)
            {
                onSelect?(point)
            }
            return
        }
        for touch in touches {
            // Without a picture (it was turned off mid-touch) there is nowhere to lift it.
            guard let point = SimGeometry.clamped(touch.location(in: self), in: picture) else {
                _ = tracker.cancelled()
                return
            }
            send(tracker.ended(touch.hash, at: point))
        }
    }

    override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) { send(tracker.cancelled()) }

    @objc private func scrolled(_ gesture: UIPanGestureRecognizer) {
        let picture = picture
        let moved = gesture.translation(in: self)
        gesture.setTranslation(.zero, in: self)
        guard drives, !selects, moved != .zero, let point = SimGeometry.fraction(gesture.location(in: self), in: picture)
        else { return }
        // Content follows the fingers: moving up shows what is further down.
        send([.scroll(point, dx: -moved.x / picture.width, dy: -moved.y / picture.height)])
    }

    // MARK: - Keyboard

    var hasText: Bool { true }

    func insertText(_ text: String) {
        guard drives, !selects else { return }
        switch text {
        case "\n": press(SimKeyPress(code: "Enter"))
        case "\t": press(SimKeyPress(code: "Tab"))
        default: send([.text(text)])
        }
    }

    func deleteBackward() {
        guard drives, !selects else { return }
        press(SimKeyPress(code: "Backspace"))
    }

    private func press(_ key: SimKeyPress) { send(key.events(on: platform)) }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        guard drives else { return super.pressesBegan(presses, with: event) }
        var unhandled = Set<UIPress>()
        for press in presses {
            guard let key = press.key else {
                unhandled.insert(press)
                continue
            }
            let flags = key.modifierFlags
            let pressed = SimKeyPress(
                code: SimKeyPress.code(hidUsage: key.keyCode.rawValue), characters: Self.typed(key),
                shift: flags.contains(.shift), control: flags.contains(.control),
                option: flags.contains(.alternate), command: flags.contains(.command))
            if let shortcut = pressed.simShortcut {
                onShortcut?(shortcut)
                continue
            }
            if selects {
                if pressed.code == "Escape" { onCancel?() } else { unhandled.insert(press) }
                continue
            }
            if pressed.isAppShortcut {
                if pressed.isPaste {
                    if let text = UIPasteboard.general.string { onPaste?(text) }
                    continue
                }
                unhandled.insert(press)
                continue
            }
            if pressed.isTyping, pressed.isDead || awaitsLetter {
                awaitsLetter = pressed.isDead
                unhandled.insert(press)
                continue
            }
            let events = pressed.events(on: platform)
            guard !events.isEmpty else {
                unhandled.insert(press)
                continue
            }
            send(events)
            if !pressed.command { held.hold(key.keyCode.rawValue) { [weak self] in self?.send(events) } }
        }
        if !unhandled.isEmpty { super.pressesBegan(unhandled, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        presses.compactMap(\.key).forEach { held.release($0.keyCode.rawValue) }
        super.pressesEnded(presses, with: event)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        held.stop()
        super.pressesCancelled(presses, with: event)
    }

    @discardableResult
    override func resignFirstResponder() -> Bool {
        held.stop()
        awaitsLetter = false
        return super.resignFirstResponder()
    }

    override func willMove(toWindow window: UIWindow?) {
        super.willMove(toWindow: window)
        if window == nil { held.stop() }
    }

    /// UIKit names arrows and Escape in words ("UIKeyInputUpArrow"), which are not typed text.
    private static func typed(_ key: UIKey) -> String {
        let typed = key.modifierFlags.contains(.command) ? key.charactersIgnoringModifiers : key.characters
        return typed.hasPrefix("UIKeyInput") ? "" : typed
    }
}
#endif
