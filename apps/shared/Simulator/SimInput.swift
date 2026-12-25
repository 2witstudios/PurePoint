import CoreGraphics
import Foundation

/// Where the simulator's screen is in a pane, and what a point there means to it.
nonisolated enum SimGeometry {
    /// The largest rectangle with `content`'s proportions in `bounds`, centered.
    static func fit(_ content: CGSize, in bounds: CGRect) -> CGRect {
        guard content.width > 0, content.height > 0, bounds.width > 0, bounds.height > 0 else { return .zero }
        let scale = min(bounds.width / content.width, bounds.height / content.height)
        let size = CGSize(width: content.width * scale, height: content.height * scale)
        return CGRect(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2, width: size.width, height: size.height)
    }

    /// `point` as fractions of the picture in `rect`; nil beside it.
    static func fraction(_ point: CGPoint, in rect: CGRect) -> CGPoint? {
        rect.contains(point) ? clamped(point, in: rect) : nil
    }

    /// The same, for a finger already down: past the edge it stays at the edge.
    static func clamped(_ point: CGPoint, in rect: CGRect) -> CGPoint? {
        guard rect.width > 0, rect.height > 0 else { return nil }
        return CGPoint(
            x: min(1, max(0, (point.x - rect.minX) / rect.width)),
            y: min(1, max(0, (point.y - rect.minY) / rect.height)))
    }

    /// The other finger of a pinch made with one pointer: mirrored through the screen's middle.
    static func mirrored(_ point: CGPoint) -> CGPoint { CGPoint(x: 1 - point.x, y: 1 - point.y) }

    /// The size to ask the daemon for: how large the screen is drawn, in physical pixels.
    static func pixels(_ screen: CGSize, in bounds: CGRect, scale: CGFloat) -> (width: Int, height: Int)? {
        let drawn = fit(screen, in: bounds)
        guard drawn.width >= 1, drawn.height >= 1 else { return nil }
        return (Int((drawn.width * scale).rounded()), Int((drawn.height * scale).rounded()))
    }
}

/// Turns fingers on glass into the simulator's one- or two-finger gestures. Two fingers rarely
/// land together, and a gesture keeps the number it began with, so the first one waits a moment
/// (`isWaiting`, then `flush`) for the second; otherwise every pinch would start with a tap.
nonisolated struct SimTouchTracker {
    /// How far a waiting finger may move, in fractions of the screen, before it is a drag.
    static let slop = 0.01
    static let wait: TimeInterval = 0.05

    private var fingers: [(id: Int, point: CGPoint)] = []
    /// Fingers of the gesture the simulator has begun; 0 while the first one waits.
    private var begun = 0
    /// A two-finger gesture ended with a finger still down, which starts nothing by itself.
    private var spent = false

    var isWaiting: Bool { begun == 0 && fingers.count == 1 && !spent }

    mutating func began(_ id: Int, at point: CGPoint) -> [SimInputEvent] {
        guard !spent, fingers.count < 2 else { return [] }
        fingers.append((id, point))
        guard fingers.count == 2 else { return [] }
        var events: [SimInputEvent] = []
        if begun == 1 { events.append(.touch(.end, fingers[0].point)) }
        begun = 2
        events.append(.touch(.begin, fingers[0].point, second: fingers[1].point))
        return events
    }

    /// The moment is over: a finger still alone begins its own gesture.
    mutating func flush() -> [SimInputEvent] {
        guard isWaiting else { return [] }
        begun = 1
        return [.touch(.begin, fingers[0].point)]
    }

    mutating func moved(_ points: [Int: CGPoint]) -> [SimInputEvent] {
        guard fingers.contains(where: { points[$0.id] != nil }), !spent else { return [] }
        let start = fingers[0].point
        if isWaiting, let now = points[fingers[0].id], hypot(now.x - start.x, now.y - start.y) < Self.slop { return [] }
        let events = flush()
        for index in fingers.indices { fingers[index].point = points[fingers[index].id] ?? fingers[index].point }
        return events + [.touch(.move, fingers[0].point, second: begun == 2 ? fingers[1].point : nil)]
    }

    mutating func ended(_ id: Int, at point: CGPoint) -> [SimInputEvent] {
        guard let index = fingers.firstIndex(where: { $0.id == id }) else { return [] }
        var events: [SimInputEvent] = []
        if !spent {
            events = flush()
            fingers[index].point = point
            events.append(.touch(.end, fingers[0].point, second: begun == 2 ? fingers[1].point : nil))
            spent = begun == 2
            begun = 0
        }
        fingers.remove(at: index)
        if fingers.isEmpty { spent = false }
        return events
    }

    /// The system took the touches away: lift what is down.
    mutating func cancelled() -> [SimInputEvent] {
        defer { self = SimTouchTracker() }
        guard begun > 0, !spent else { return [] }
        return [.touch(.end, fingers[0].point, second: begun == 2 ? fingers[1].point : nil)]
    }
}

/// What Apple's Simulator does from the keyboard, with the same shortcuts.
nonisolated enum SimShortcut: CaseIterable, Sendable {
    case home, lock, rotateLeft, rotateRight, screenshot, record

    fileprivate var letter: String? {
        switch self {
        case .home: "KeyH"
        case .lock: "KeyL"
        case .screenshot: "KeyS"
        case .record: "KeyR"
        case .rotateLeft, .rotateRight: nil
        }
    }

    /// As menus write it.
    var keys: String {
        switch self {
        case .home: "\u{21E7}\u{2318}H"
        case .lock: "\u{2318}L"
        case .rotateLeft: "\u{2318}\u{2190}"
        case .rotateRight: "\u{2318}\u{2192}"
        case .screenshot: "\u{2318}S"
        case .record: "\u{2318}R"
        }
    }
}

/// A key pressed on this Mac's or iPad's keyboard, as the simulator's own.
///
/// Every press is sent whole (modifiers and key down, then up), and a held key as the repeats
/// this keyboard makes, so losing focus or the connection never leaves a key down. The simulator
/// reads a key by its place on a US keyboard: a character this layout types elsewhere goes as text.
nonisolated struct SimKeyPress: Equatable, Sendable {
    /// The key's DOM `KeyboardEvent.code`; nil for one the simulator has no use for.
    var code: String?
    /// What it types here, with its modifiers.
    var characters = ""
    var shift = false
    var control = false
    var option = false
    var command = false

    /// Shortcuts that edit text, which go to the simulator rather than this app.
    private static let editing: Set<String> = ["KeyA", "KeyC", "KeyX", "KeyZ"]

    /// The letter pressed with Command alone (or with Shift), as its key on a US keyboard.
    /// Shortcuts go by the letter this layout types: Q on a French keyboard is where A is on a US
    /// one. A layout without Latin letters, such as Russian, keeps them by place.
    var shortcut: String? {
        guard command, !control, !option else { return nil }
        guard characters.unicodeScalars.count == 1, characters.first?.isASCII == true, Self.isPrintable(characters)
        else { return code }
        let letter = characters.uppercased()
        return ("A"..."Z").contains(letter) ? "Key" + letter : nil
    }

    var isPaste: Bool { shortcut == "KeyV" }

    /// Apple's Simulator's own shortcut for something its buttons do.
    var simShortcut: SimShortcut? {
        guard command, !control, !option else { return nil }
        if !shift, code == "ArrowLeft" { return .rotateLeft }
        if !shift, code == "ArrowRight" { return .rotateRight }
        return SimShortcut.allCases.first { shift == ($0 == .home) && shortcut != nil && shortcut == $0.letter }
    }

    /// A shortcut this app (or the system) may have; the simulator gets only the editing ones.
    var isAppShortcut: Bool { command && !(shortcut.map(Self.editing.contains) ?? false) }

    /// An accent waiting for its letter: it types nothing yet, and where it sits on a US keyboard
    /// is another character.
    var isDead: Bool { characters.isEmpty && isTyping }

    /// A key that types a character, whichever that is here.
    var isTyping: Bool { !command && !control && code.flatMap { Self.typed($0, shift: false) } != nil }

    func events(on platform: SimPlatform) -> [SimInputEvent] {
        guard !isDead else { return [] }
        if !command, !control, Self.isPrintable(characters) {
            if let code, Self.typed(code, shift: shift) == characters { return chord(shift ? ["ShiftLeft"] : [], code) }
            return [.text(characters)]
        }
        guard let code = shortcut ?? code else { return [] }
        var modifiers: [String] = []
        // Android's shortcuts use Control.
        if command { modifiers.append(platform == .ios ? "MetaLeft" : "ControlLeft") }
        if control, !modifiers.contains("ControlLeft") { modifiers.append("ControlLeft") }
        if option { modifiers.append("AltLeft") }
        if shift { modifiers.append("ShiftLeft") }
        return chord(modifiers, code)
    }

    private func chord(_ modifiers: [String], _ code: String) -> [SimInputEvent] {
        (modifiers + [code]).map { .key(down: true, code: $0) }
            + ([code] + modifiers.reversed()).map { .key(down: false, code: $0) }
    }

    static func isPrintable(_ text: String) -> Bool {
        guard let scalar = text.unicodeScalars.first else { return false }
        // AppKit reports arrows and function keys in the private-use area.
        return scalar.value >= 0x20 && scalar.value != 0x7F && !(0xF700...0xF8FF).contains(scalar.value)
    }

    /// What a US keyboard types with the key at `code`.
    static func typed(_ code: String, shift: Bool) -> String? {
        if code.hasPrefix("Key"), let letter = code.last { return shift ? String(letter) : letter.lowercased() }
        guard let pair = symbols[code] else { return nil }
        return String(shift ? pair.last! : pair.first!)
    }

    private static let symbols: [String: String] = [
        "Digit1": "1!", "Digit2": "2@", "Digit3": "3#", "Digit4": "4$", "Digit5": "5%", "Digit6": "6^",
        "Digit7": "7&", "Digit8": "8*", "Digit9": "9(", "Digit0": "0)", "Minus": "-_", "Equal": "=+",
        "BracketLeft": "[{", "BracketRight": "]}", "Backslash": "\\|", "Semicolon": ";:", "Quote": "'\"",
        "Backquote": "`~", "Comma": ",<", "Period": ".>", "Slash": "/?", "Space": "  ",
    ]

    /// The key at `macKey`, a macOS virtual key code.
    static func code(macKey: UInt16) -> String? { macKeys[macKey] }

    private static let macKeys: [UInt16: String] = [
        0: "KeyA", 1: "KeyS", 2: "KeyD", 3: "KeyF", 4: "KeyH", 5: "KeyG", 6: "KeyZ", 7: "KeyX", 8: "KeyC", 9: "KeyV",
        11: "KeyB", 12: "KeyQ", 13: "KeyW", 14: "KeyE", 15: "KeyR", 16: "KeyY", 17: "KeyT", 18: "Digit1",
        19: "Digit2", 20: "Digit3", 21: "Digit4", 22: "Digit6", 23: "Digit5", 24: "Equal", 25: "Digit9",
        26: "Digit7", 27: "Minus", 28: "Digit8", 29: "Digit0", 30: "BracketRight", 31: "KeyO", 32: "KeyU",
        33: "BracketLeft", 34: "KeyI", 35: "KeyP", 36: "Enter", 37: "KeyL", 38: "KeyJ", 39: "Quote", 40: "KeyK",
        41: "Semicolon", 42: "Backslash", 43: "Comma", 44: "Slash", 45: "KeyN", 46: "KeyM", 47: "Period",
        48: "Tab", 49: "Space", 50: "Backquote", 51: "Backspace", 53: "Escape", 76: "Enter", 115: "Home",
        116: "PageUp", 117: "Delete", 119: "End", 121: "PageDown", 123: "ArrowLeft", 124: "ArrowRight",
        125: "ArrowDown", 126: "ArrowUp",
    ]

    /// The key at `usage`, a USB HID keyboard usage (UIKit's `UIKeyboardHIDUsage`).
    static func code(hidUsage usage: Int) -> String? {
        switch usage {
        case 0x04...0x1D: "Key" + String(UnicodeScalar(UInt8(0x41 + usage - 0x04)))
        case 0x1E...0x26: "Digit\(usage - 0x1D)"
        default: hidKeys[usage]
        }
    }

    private static let hidKeys: [Int: String] = [
        0x27: "Digit0", 0x28: "Enter", 0x29: "Escape", 0x2A: "Backspace", 0x2B: "Tab", 0x2C: "Space", 0x2D: "Minus",
        0x2E: "Equal", 0x2F: "BracketLeft", 0x30: "BracketRight", 0x31: "Backslash", 0x33: "Semicolon", 0x34: "Quote",
        0x35: "Backquote", 0x36: "Comma", 0x37: "Period", 0x38: "Slash", 0x4A: "Home", 0x4B: "PageUp", 0x4C: "Delete",
        0x4D: "End", 0x4E: "PageDown", 0x4F: "ArrowRight", 0x50: "ArrowLeft", 0x51: "ArrowDown", 0x52: "ArrowUp",
        0x58: "Enter",
    ]
}
